//! Thin Win32 layer. Every callback (hooks, WinEvents, window procedures) only queues an `Event`;
//! the main loop hands them to modules one at a time, so module code is never re-entered.
use crate::settings::Hotkey;
use std::{cell::{Cell, RefCell}, collections::VecDeque, ffi::c_void, rc::Rc, sync::{Mutex, Once}};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*, SystemInformation::GetTickCount64, Threading::*},
        UI::{Accessibility::*, Controls::WM_MOUSELEAVE, HiDpi::*, Input::{KeyboardAndMouse::*, *}, Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

pub const WM_TRAY: u32 = WM_APP + 1;
/// The same for ZoomIt's own icon.
pub const WM_ZOOMIT_TRAY: u32 = WM_APP + 2;
/// The same for Awake's.
pub const WM_AWAKE_TRAY: u32 = WM_APP + 4;
/// A window of the settings asks the host to show a notification.
pub const WM_TEST_NOTIFICATION: u32 = WM_APP + 3;
pub const CLASS_HOST: PCWSTR = w!("ToysRust.Host");
pub const CLASS_OVERLAY: PCWSTR = w!("ToysRust.Overlay");
pub const CLASS_PANEL: PCWSTR = w!("ToysRust.Panel");
/// Marks input we inject, so our own hook ignores it (same value PowerToys uses).
pub const INJECTED_TAG: usize = 0x110;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Hotkey { module: usize, id: u8 },
    /// An OS hotkey (RegisterHotKey) of the host window: its id.
    OsHotkey(i32),
    Key { vk: u32, down: bool },
    Mouse { msg: u32, pt: POINT, time: u32, wheel: i16 },
    /// `buttons` has RI_MOUSE_* flags; zero for plain movement.
    RawMouse { dx: i32, dy: i32, buttons: u32 },
    Win { event: u32, hwnd: HWND, object: i32, child: i32 },
    Timer(usize),
    Repaint(HWND),
    /// Mouse, keyboard, focus and close messages of a window made with `create_panel`.
    Panel { hwnd: HWND, msg: u32, wp: usize, lp: isize },
    SessionLock(bool),
    PowerResume,
    /// The light or dark theme changed.
    ThemeChange,
    /// The time or the time zone changed.
    ClockChange,
    /// Resolution, monitors or taskbar changed.
    DisplayChange,
    Tray(u32),
    TaskbarCreated,
    TestNotification,
    ZoomItTray(u32),
    AwakeTray(u32),
    Quit,
}

#[derive(Clone, Copy)]
pub struct Bind {
    pub key: Hotkey,
    pub module: usize,
    pub id: u8,
    /// Whether holding the keys fires repeatedly.
    pub repeat: bool,
}

/// A key as the hook sees it. Never one marked with `INJECTED_TAG`.
#[derive(Clone, Copy, Debug)]
pub struct HookKey {
    pub vk: u32,
    pub down: bool,
    /// Alt is held.
    pub sys: bool,
    pub extended: bool,
    /// `dwExtraInfo`: not 0 if some program sent it.
    pub tag: usize,
}

/// For the modules that decide what each key does. This runs inside the hook, the one exception to queueing
/// everything: it must be fast. If it sends keys, the hook runs again for them before `SendInput` returns.
pub trait KeyRemap {
    /// Whether to hide the key from everything after it: the next filters, the hotkeys and the other programs.
    fn key(&self, k: &HookKey) -> bool;
    /// A mouse button was pressed or the wheel moved. Only while the module uses the mouse hook.
    fn click(&self) {}
}

thread_local! {
    /// In module order, before any hotkey: those react to the resulting keys, as with PowerToys' separate hooks.
    static REMAPS: RefCell<Vec<(usize, Rc<dyn KeyRemap>)>> = const { RefCell::new(Vec::new()) };
    static QUEUE: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
    static BINDS: RefCell<Vec<Bind>> = const { RefCell::new(Vec::new()) };
    /// Where shortcuts do not work: with a full-screen program in front, and in these programs (upper case).
    static OFF: RefCell<(bool, Vec<String>)> = const { RefCell::new((false, Vec::new())) };
    static WATCH_KEYS: Cell<bool> = const { Cell::new(false) };
    /// Modules (one bit each) that see every key for a while, besides those that always do.
    static KEY_WATCHERS: Cell<u64> = const { Cell::new(0) };
    /// Module that currently owns clicks and Esc/Enter/Space (the color picker), if any.
    static CAPTURE: Cell<bool> = const { Cell::new(false) };
    /// A window is being dragged: Shift and Ctrl are reported, and Shift is kept from the window.
    static DRAG_KEYS: Cell<bool> = const { Cell::new(false) };
    /// The wheel is being used by a module, so it must not scroll anything.
    static TAKE_WHEEL: Cell<bool> = const { Cell::new(false) };
    /// A key that a module needs while something of its own is on screen, such as Esc.
    static TAKE_KEY: Cell<Option<VIRTUAL_KEY>> = const { Cell::new(None) };
    static HELD: Cell<u32> = const { Cell::new(0) };
    static HOST: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static KEYBOARD: Cell<Option<HHOOK>> = const { Cell::new(None) };
    static MOUSE: RefCell<(u64, Option<HHOOK>)> = const { RefCell::new((0, None)) };
    static FILTERS: RefCell<Vec<(usize, MouseFilter)>> = const { RefCell::new(Vec::new()) };
    static KEY_FILTERS: RefCell<Vec<(usize, KeyFilter)>> = const { RefCell::new(Vec::new()) };
    /// Pointer over the overlays that can be clicked.
    static CURSOR: Cell<HCURSOR> = const { Cell::new(HCURSOR(std::ptr::null_mut())) };
    static RAW: Cell<u64> = const { Cell::new(0) };
    static TOUCHPADS: RefCell<Option<RawFilter>> = const { RefCell::new(None) };
    static WATCHED: RefCell<Vec<(HANDLE, usize)>> = const { RefCell::new(Vec::new()) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

pub fn push(ev: Event) {
    QUEUE.with_borrow_mut(|q| {
        // Only the latest position matters, so a slow frame never builds a backlog.
        if let (Event::Mouse { msg: WM_MOUSEMOVE, .. }, Some(last @ Event::Mouse { msg: WM_MOUSEMOVE, .. })) = (ev, q.back_mut()) {
            *last = ev;
        } else {
            q.push_back(ev);
        }
    })
}
pub fn pop() -> Option<Event> {
    QUEUE.with_borrow_mut(|q| q.pop_front())
}
pub fn set_binds(b: Vec<Bind>) {
    BINDS.set(b);
}
pub fn set_shortcuts_off(full_screen: bool, apps: Vec<String>) {
    OFF.set((full_screen, apps));
}
/// Whether some program may be left the keys of our shortcuts.
pub fn may_leave_shortcuts() -> bool {
    OFF.with_borrow(|(off_full_screen, apps)| *off_full_screen || !apps.is_empty())
}
/// Whether the program in front keeps the keys of our shortcuts. Asked inside the hook, only once keys have matched.
pub fn shortcuts_off() -> bool {
    OFF.with_borrow(|(off_full_screen, apps)| {
        if !*off_full_screen && apps.is_empty() {
            return false;
        }
        let front = unsafe { GetForegroundWindow() };
        crate::logic::shortcuts_off(*off_full_screen, apps, full_screen, || process_path(front).to_uppercase())
            // Neither the desktop nor a window or overlay of ours.
            && !matches!(crate::win::class(front).as_str(), "Progman" | "WorkerW")
            && !std::env::current_exe().is_ok_and(|exe| process_path(front).eq_ignore_ascii_case(&exe.to_string_lossy()))
    })
}
pub fn set_remap(module: usize, filter: Option<Rc<dyn KeyRemap>>) {
    REMAPS.with_borrow_mut(|f| {
        f.retain(|(m, _)| *m != module);
        f.extend(filter.map(|filter| (module, filter)));
        f.sort_by_key(|(m, _)| *m);
    })
}
/// Not borrowed while they run, so they can send keys.
fn any_remap(mut hides: impl FnMut(&dyn KeyRemap) -> bool) -> bool {
    (0..).map_while(|i| REMAPS.with_borrow(|f| f.get(i).map(|(_, f)| f.clone()))).any(|f| hides(&*f))
}
pub fn watch_keys(on: bool) {
    WATCH_KEYS.set(on);
}
pub fn watch_keys_for(module: usize, on: bool) {
    let bits = KEY_WATCHERS.get();
    KEY_WATCHERS.set(if on { bits | 1 << module } else { bits & !(1 << module) });
}
pub fn capture_input(on: bool) {
    CAPTURE.set(on);
}
pub fn drag_keys(on: bool) {
    DRAG_KEYS.set(on);
}
pub fn take_wheel(on: bool) {
    TAKE_WHEEL.set(on);
}
pub fn take_key(key: Option<VIRTUAL_KEY>) {
    TAKE_KEY.set(key);
}
pub fn host() -> HWND {
    HOST.get()
}
/// Windows of other processes of ours own the clipboard and timers themselves.
pub fn set_host(hwnd: HWND) {
    HOST.set(hwnd);
}
pub fn now() -> u64 {
    unsafe { GetTickCount64() }
}
pub fn cursor() -> POINT {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    p
}
/// The side from which a message box is read in the language of the interface.
pub fn reading() -> MESSAGEBOX_STYLE {
    if crate::lang::rtl() { MB_RTLREADING | MB_RIGHT } else { Default::default() }
}
/// Shows a menu at a point of the screen, destroys it, and tells what was chosen (0: nothing).
pub fn show_menu(menu: HMENU, at: POINT, owner: HWND, dark: bool) -> usize {
    use crate::ui::gfx::import;
    // Windows paints menus light unless the program asks for this, and uxtheme has it only by number: `SetPreferredAppMode`
    // (2: dark, 3: light) and `FlushMenuThemes`. Without them the menu is as it always was.
    let by_number = |n: usize| PCSTR(n as *const u8);
    unsafe {
        if let (Ok(mode), Ok(flush)) = (import::<unsafe extern "system" fn(i32) -> i32>(w!("uxtheme.dll"), by_number(135)), import::<unsafe extern "system" fn()>(w!("uxtheme.dll"), by_number(136))) {
            mode(if dark { 2 } else { 3 });
            flush();
        }
        // Required for the menu to close when clicking elsewhere.
        let _ = SetForegroundWindow(owner);
        let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | if crate::lang::rtl() { TPM_LAYOUTRTL } else { Default::default() }, at.x, at.y, None, owner, None);
        let _ = DestroyMenu(menu);
        id.0 as usize
    }
}
pub fn set_timer(id: usize, ms: u32) {
    unsafe { SetTimer(Some(host()), id, ms, None) };
}
pub fn kill_timer(id: usize) {
    let _ = unsafe { KillTimer(Some(host()), id) };
}
/// The main loop also waits for this handle, which fires `Event::Timer(id)`. It must reset itself.
pub fn watch_handle(h: HANDLE, id: usize) {
    WATCHED.with_borrow_mut(|w| w.push((h, id)));
}
pub fn unwatch_handle(h: HANDLE) {
    WATCHED.with_borrow_mut(|w| w.retain(|(x, _)| *x != h));
}
pub fn watched() -> Vec<(HANDLE, usize)> {
    WATCHED.with_borrow(Vec::clone)
}
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn instance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None) }.unwrap_or_default().into()
}

type Undo = fn();
static UNDO: Mutex<Vec<(usize, Undo)>> = Mutex::new(Vec::new());
/// `undo` runs if the program crashes, when nothing gets dropped. Only for changes that would leave
/// the user without mouse or keyboard.
pub fn on_crash(module: usize, undo: Option<Undo>) {
    static HANDLER: Once = Once::new();
    HANDLER.call_once(|| {
        let next = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Ok(all) = UNDO.try_lock() {
                all.iter().for_each(|(_, undo)| undo());
            }
            next(info);
        }));
    });
    let mut all = UNDO.lock().unwrap();
    all.retain(|(m, _)| *m != module);
    all.extend(undo.map(|undo| (module, undo)));
}

// ---- keyboard hook -------------------------------------------------------

pub fn is_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(vk.0 as i32) < 0 }
}
pub fn win_down() -> bool {
    is_down(VK_LWIN) || is_down(VK_RWIN)
}

/// Whether this is a key that was already down. One released counts again, also with the others of its shortcut still held.
fn repeats(vk: u32, down: bool) -> bool {
    let held = HELD.get() == vk;
    if down || held {
        HELD.set(if down { vk } else { 0 });
    }
    down && held
}

unsafe extern "system" fn keyboard_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pass = || unsafe { CallNextHookEx(None, code, wp, lp) };
    if code < 0 {
        return pass();
    }
    let info = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
    if info.dwExtraInfo == INJECTED_TAG {
        return pass();
    }
    let (vk, down) = (info.vkCode, matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN));
    let key = HookKey { vk, down, sys: matches!(wp.0 as u32, WM_SYSKEYDOWN | WM_SYSKEYUP), extended: info.flags.contains(LLKHF_EXTENDED), tag: info.dwExtraInfo };
    if any_remap(|f| f.key(&key)) {
        return LRESULT(1);
    }
    let repeated = repeats(vk, down);
    if KEY_FILTERS.with(|f| f.try_borrow_mut().is_ok_and(|mut f| f.iter_mut().fold(false, |taken, (_, f)| f(info, down) | taken))) {
        return LRESULT(1);
    }

    if (CAPTURE.get() && [VK_ESCAPE, VK_RETURN, VK_SPACE].iter().any(|k| k.0 as u32 == vk)) || TAKE_KEY.get().is_some_and(|k| k.0 as u32 == vk) {
        push(Event::Key { vk, down });
        return LRESULT(1);
    }
    if down {
        let key = Hotkey { win: win_down(), ctrl: is_down(VK_CONTROL), shift: is_down(VK_SHIFT), alt: is_down(VK_MENU), key: vk as u8 };
        if let Some(b) = BINDS.with_borrow(|b| b.iter().find(|b| b.key == key).copied()).filter(|_| !shortcuts_off()) {
            if !repeated || b.repeat {
                push(Event::Hotkey { module: b.module, id: b.id });
            }
            if WATCH_KEYS.get() || KEY_WATCHERS.get() != 0 {
                // A shortcut was typed: whoever waits for a lone key must know.
                push(Event::Key { vk, down });
            }
            mask_win_key();
            return LRESULT(1);
        }
    }
    let is = |k: &[VIRTUAL_KEY]| k.iter().any(|k| k.0 as u32 == vk);
    let shift = is(&[VK_SHIFT, VK_LSHIFT, VK_RSHIFT]);
    let dragging = DRAG_KEYS.get() && (shift || is(&[VK_CONTROL, VK_LCONTROL, VK_RCONTROL]));
    if WATCH_KEYS.get() || KEY_WATCHERS.get() != 0 || dragging {
        push(Event::Key { vk, down });
    }
    if dragging && shift && down { LRESULT(1) } else { pass() }
}

/// Types on behalf of a module; our own hook will not see it.
pub fn send_tagged(keys: &[KEYBDINPUT]) {
    let inputs: Vec<_> = keys.iter().map(|&ki| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { dwExtraInfo: INJECTED_TAG, ..ki } } }).collect();
    if !inputs.is_empty() {
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    }
}
/// Without another key between Win down and Win up, Windows would open Start.
pub fn mask_win_key() {
    let ki = KEYBDINPUT { wVk: VIRTUAL_KEY(0xFF), dwFlags: KEYEVENTF_KEYUP, dwExtraInfo: INJECTED_TAG, ..Default::default() };
    unsafe { SendInput(&[INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }], size_of::<INPUT>() as i32) };
}

/// Hands a swallowed arrow or digit back to Windows. The modifiers are still held by the user.
pub fn replay_key(vk: u8) {
    let extended = (VK_LEFT.0..=VK_DOWN.0).contains(&(vk as u16));
    let ki = KEYBDINPUT { wVk: VIRTUAL_KEY(vk as u16), dwFlags: if extended { KEYEVENTF_EXTENDEDKEY } else { Default::default() }, dwExtraInfo: INJECTED_TAG, ..Default::default() };
    unsafe { SendInput(&[INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }], size_of::<INPUT>() as i32) };
}

pub enum Input {
    /// Key, scan code and flags.
    Key(VIRTUAL_KEY, u16, KEYBD_EVENT_FLAGS),
    Mouse(MOUSE_EVENT_FLAGS),
}
/// Injects input that nothing can get in the middle of. Our own hooks ignore it.
pub fn send_all(input: &[Input]) -> bool {
    let input: Vec<_> = input.iter().map(|i| match *i {
        Input::Key(vk, scan, flags) => INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, dwExtraInfo: INJECTED_TAG, ..Default::default() } } },
        Input::Mouse(flags) => INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, dwExtraInfo: INJECTED_TAG, ..Default::default() } } },
    }).collect();
    !input.is_empty() && unsafe { SendInput(&input, size_of::<INPUT>() as i32) as usize == input.len() }
}
/// Presses and releases a key.
pub fn tap_key(vk: VIRTUAL_KEY) {
    send_all(&[Input::Key(vk, 0, Default::default()), Input::Key(vk, 0, KEYEVENTF_KEYUP)]);
}

/// Does nothing, but counts as input: that allows us to change the foreground window.
pub fn empty_input() {
    unsafe { SendInput(&[INPUT { r#type: INPUT_MOUSE, ..Default::default() }], size_of::<INPUT>() as i32) };
}

/// Sees each key before anyone else and can keep it. Like `MouseFilter`, it must return at once.
pub type KeyFilter = Box<dyn FnMut(&KBDLLHOOKSTRUCT, bool) -> bool>;

pub fn filter_keys(module: usize, filter: Option<KeyFilter>) {
    KEY_FILTERS.with_borrow_mut(|f| {
        f.retain(|(m, _)| *m != module);
        f.extend(filter.map(|filter| (module, filter)));
    });
}

/// An OS hotkey on the host window, as PowerToys' "Use low-level keyboard hook" off: it is matched
/// by Windows itself, so it still fires when another program swallows the modifier key first (a
/// bare-Alt dictation tool, for instance). Returns whether Windows accepted it.
pub fn register_os_hotkey(id: i32, h: Hotkey) -> bool {
    // MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, MOD_NOREPEAT.
    let mut mods = 0x4000u32;
    if h.alt { mods |= 0x1; }
    if h.ctrl { mods |= 0x2; }
    if h.shift { mods |= 0x4; }
    if h.win { mods |= 0x8; }
    unsafe { RegisterHotKey(Some(host()), id, HOT_KEY_MODIFIERS(mods), h.key as u32) }.is_ok()
}
pub fn unregister_os_hotkey(id: i32) {
    let _ = unsafe { UnregisterHotKey(Some(host()), id) };
}

pub fn install_keyboard_hook() -> Result<()> {
    KEYBOARD.set(Some(unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(instance()), 0) }?));
    Ok(())
}
pub fn remove_keyboard_hook() {
    if let Some(h) = KEYBOARD.take() {
        let _ = unsafe { UnhookWindowsHookEx(h) };
    }
}
/// Windows drops a hook that answers late and says nothing: after a stall, or a sleep, they are installed again.
pub fn renew_hooks() {
    if KEYBOARD.get().is_some() {
        remove_keyboard_hook();
        crate::app::log_err("install the keyboard hook again", install_keyboard_hook());
    }
    MOUSE.with_borrow_mut(|(_, hook)| {
        if let Some(h) = hook.take() {
            let _ = unsafe { UnhookWindowsHookEx(h) };
            *hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(instance()), 0) }.ok();
        }
    });
}

// ---- mouse ---------------------------------------------------------------

/// Decides inside the hook whether an event is kept from every program. It must return at once, and
/// leave changing hooks to the event that gets queued anyway.
pub type MouseFilter = Box<dyn FnMut(u32, &MSLLHOOKSTRUCT) -> bool>;

unsafe extern "system" fn mouse_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
    if code >= 0 && info.dwExtraInfo != INJECTED_TAG {
        let msg = wp.0 as u32;
        // Every filter runs, so each of them sees complete pairs of press and release.
        let taken = FILTERS.with(|f| f.try_borrow_mut().is_ok_and(|mut f| f.iter_mut().fold(false, |taken, (_, f)| f(msg, info) | taken)));
        if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
            any_remap(|f| {
                f.click();
                false
            });
        }
        push(Event::Mouse { msg, pt: info.pt, time: info.time, wheel: (info.mouseData >> 16) as i16 });
        if taken || (CAPTURE.get() && msg != WM_MOUSEMOVE) || (TAKE_WHEEL.get() && msg == WM_MOUSEWHEEL) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// The low-level mouse hook exists only while some module (one bit each) needs it.
pub fn use_mouse_hook(module: usize, on: bool) {
    MOUSE.with_borrow_mut(|(users, hook)| {
        *users = if on { *users | 1 << module } else { *users & !(1 << module) };
        if *users != 0 && hook.is_none() {
            *hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(instance()), 0) }.ok();
        } else if *users == 0
            && let Some(h) = hook.take()
        {
            let _ = unsafe { UnhookWindowsHookEx(h) };
        }
    })
}

/// Installs the mouse hook with a filter, or removes both.
pub fn filter_mouse(module: usize, filter: Option<MouseFilter>) {
    let on = filter.is_some();
    FILTERS.with_borrow_mut(|f| {
        f.retain(|(m, _)| *m != module);
        f.extend(filter.map(|filter| (module, filter)));
    });
    use_mouse_hook(module, on);
}

/// Raw input is cheaper than a hook when we only need to observe: nobody waits for us.
pub fn use_raw_mouse(module: usize, on: bool) {
    let old = RAW.get();
    RAW.set(if on { old | 1 << module } else { old & !(1 << module) });
    let on = RAW.get() != 0;
    if (old != 0) != on {
        raw_mouse_to(host(), on);
    }
}

/// Sends WM_INPUT to a window of ours for whatever the mouse does, wherever it is.
pub fn raw_mouse_to(hwnd: HWND, on: bool) {
    let dev = RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 2,
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
        hwndTarget: if on { hwnd } else { HWND::default() },
    };
    let _ = unsafe { RegisterRawInputDevices(&[dev], size_of::<RAWINPUTDEVICE>() as u32) };
}

pub type RawFilter = Box<dyn FnMut(HRAWINPUT)>;

/// Gives the raw reports of the precision touchpads to `f`, whatever program is in front, or stops.
pub fn watch_touchpads(f: Option<RawFilter>) {
    let on = f.is_some();
    TOUCHPADS.set(f);
    let dev = RAWINPUTDEVICE {
        usUsagePage: 0x0D,
        usUsage: 5,
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
        hwndTarget: if on { host() } else { HWND::default() },
    };
    let _ = unsafe { RegisterRawInputDevices(&[dev], size_of::<RAWINPUTDEVICE>() as u32) };
}

/// What the mouse did, from a WM_INPUT.
fn raw_mouse(lp: LPARAM) -> Option<RAWMOUSE> {
    let mut raw = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    let got = unsafe {
        GetRawInputData(HRAWINPUT(lp.0 as *mut c_void), RID_INPUT, Some(&mut raw as *mut _ as *mut c_void), &mut size, size_of::<RAWINPUTHEADER>() as u32)
    };
    (got != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE.0).then_some(unsafe { raw.data.mouse })
}

fn buttons_of(m: &RAWMOUSE) -> u32 {
    unsafe { m.Anonymous.Anonymous.usButtonFlags as u32 }
}

/// Whether a WM_INPUT is a button of the mouse going down.
pub fn raw_press(lp: LPARAM) -> bool {
    raw_mouse(lp).is_some_and(|m| buttons_of(&m) & (RI_MOUSE_LEFT_BUTTON_DOWN | RI_MOUSE_RIGHT_BUTTON_DOWN | RI_MOUSE_MIDDLE_BUTTON_DOWN) != 0)
}

fn on_raw_input(lp: LPARAM) {
    thread_local!(static LAST_ABS: Cell<Option<(i32, i32)>> = const { Cell::new(None) });
    let Some(m) = raw_mouse(lp) else {
        return TOUCHPADS.with_borrow_mut(|f| f.iter_mut().for_each(|f| f(HRAWINPUT(lp.0 as *mut c_void))));
    };
    let (mut dx, mut dy) = (m.lLastX, m.lLastY);
    // VMs and remote sessions report absolute positions.
    if m.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0 != 0 {
        let last = LAST_ABS.replace(Some((dx, dy))).unwrap_or((dx, dy));
        (dx, dy) = (dx - last.0, dy - last.1);
    }
    push(Event::RawMouse { dx, dy, buttons: buttons_of(&m) });
}

// ---- WinEvents -----------------------------------------------------------

pub struct WinEventHook(HWINEVENTHOOK);
impl WinEventHook {
    /// `thread` 0 means every thread in the session; scope it whenever possible.
    pub fn new(event: u32, thread: u32) -> Option<Self> {
        let h = unsafe { SetWinEventHook(event, event, None, Some(win_event_proc), 0, thread, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) };
        (!h.is_invalid()).then_some(Self(h))
    }
}
impl Drop for WinEventHook {
    fn drop(&mut self) {
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}
unsafe extern "system" fn win_event_proc(_: HWINEVENTHOOK, event: u32, hwnd: HWND, object: i32, child: i32, _: u32, _: u32) {
    push(Event::Win { event, hwnd, object, child });
}

// ---- windows -------------------------------------------------------------

/// Whether a WM_SETTINGCHANGE is about `what`.
pub fn names(lp: LPARAM, what: &str) -> bool {
    lp.0 != 0 && unsafe { PCWSTR(lp.0 as _).to_string() }.is_ok_and(|s| s == what)
}

/// Takes the environment variables as they are now, so that what is started from here gets them, as from Explorer.
// shortcut: a deleted variable stays until ToysRust starts again, since one of the environment we were started
// with looks the same; remember which came from the registry if someone misses it.
pub fn renew_environment() {
    use windows::Win32::System::{Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock}, Threading::{GetCurrentProcess, OpenProcessToken}};
    let (mut token, mut block) = (HANDLE::default(), std::ptr::null_mut());
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), windows::Win32::Security::TOKEN_QUERY | windows::Win32::Security::TOKEN_DUPLICATE, &mut token).is_err() {
            return;
        }
        if CreateEnvironmentBlock(&mut block, Some(token), false).is_ok() {
            for (name, value) in variables(block as *const u16) {
                std::env::set_var(name, value);
            }
            let _ = DestroyEnvironmentBlock(block);
        }
        let _ = CloseHandle(token);
    }
}

/// The `name=value` texts of an environment block, each ended by a zero and the last by two.
unsafe fn variables(mut at: *const u16) -> Vec<(String, String)> {
    let mut out = vec![];
    unsafe {
        while *at != 0 {
            let text = PCWSTR(at);
            at = at.add(text.len() + 1);
            // `=C:` and its like are the current folders of the drives.
            if let Some((name, value)) = String::from_utf16_lossy(text.as_wide()).split_once('=').filter(|v| !v.0.is_empty()) {
                out.push((name.to_string(), value.to_string()));
            }
        }
    }
    out
}

#[test]
fn an_environment_block_is_read() {
    let block: Vec<u16> = "=C:=C:\\x\0PATH=a;b\0Empty=\0E=mc=2\0\0".encode_utf16().collect();
    let read: Vec<String> = unsafe { variables(block.as_ptr()) }.into_iter().map(|(name, value)| format!("{name} is {value}")).collect();
    assert_eq!(read, ["PATH is a;b", "Empty is ", "E is mc=2"]);
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => push(Event::Timer(wp.0)),
        WM_HOTKEY => push(Event::OsHotkey(wp.0 as i32)),
        WM_INPUT => {
            on_raw_input(lp);
            // DefWindowProc must still run to release the input buffer.
            return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
        }
        WM_TRAY => push(Event::Tray(lp.0 as u32)),
        WM_ZOOMIT_TRAY => push(Event::ZoomItTray(lp.0 as u32)),
        WM_AWAKE_TRAY => push(Event::AwakeTray(lp.0 as u32)),
        WM_TEST_NOTIFICATION => push(Event::TestNotification),
        WM_WTSSESSION_CHANGE => match wp.0 as u32 {
            WTS_SESSION_LOCK => push(Event::SessionLock(true)),
            WTS_SESSION_UNLOCK => push(Event::SessionLock(false)),
            _ => {}
        },
        WM_POWERBROADCAST => {
            // Also sent for going to sleep, and for every change of the battery.
            if wp.0 == PBT_APMRESUMEAUTOMATIC as usize {
                push(Event::PowerResume);
            }
            return LRESULT(1);
        }
        WM_DISPLAYCHANGE => push(Event::DisplayChange),
        WM_SETTINGCHANGE if wp.0 == SPI_SETWORKAREA.0 as usize => push(Event::DisplayChange),
        WM_SETTINGCHANGE if names(lp, "ImmersiveColorSet") => push(Event::ThemeChange),
        WM_SETTINGCHANGE if names(lp, "Environment") => renew_environment(),
        WM_TIMECHANGE => push(Event::ClockChange),
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_ENDSESSION if wp.0 != 0 => push(Event::Quit),
        WM_CLOSE => push(Event::Quit),
        m if m != 0 && m == TASKBAR_CREATED.get() => push(Event::TaskbarCreated),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST if crate::win::ex_style(hwnd).contains(WS_EX_TRANSPARENT) => LRESULT(HTTRANSPARENT as isize),
        WM_SETCURSOR if !CURSOR.get().is_invalid() => {
            unsafe { SetCursor(Some(CURSOR.get())) };
            LRESULT(1)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let _ = unsafe { ValidateRect(Some(hwnd), None) };
            push(Event::Repaint(hwnd));
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let _ = unsafe { ValidateRect(Some(hwnd), None) };
            push(Event::Repaint(hwnd));
        }
        WM_SETCURSOR if lp.0 as u32 & 0xFFFF == HTCLIENT => {
            unsafe { SetCursor(Some(HCURSOR(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut c_void))) };
            return LRESULT(1);
        }
        WM_MOUSEFIRST..=WM_MOUSELAST | WM_MOUSELEAVE | WM_KEYDOWN | WM_CHAR | WM_ACTIVATE | WM_CAPTURECHANGED | WM_CLOSE => {
            if msg == WM_MOUSEMOVE {
                let mut ask = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = unsafe { TrackMouseEvent(&mut ask) };
            }
            push(Event::Panel { hwnd, msg, wp: wp.0, lp: lp.0 });
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

/// Registers the classes and creates the hidden host window. It is a normal top-level window, not a
/// message-only one, because those do not get the taskbar and power broadcasts.
pub fn create_host() -> Result<HWND> {
    unsafe {
        for (name, proc) in [(CLASS_HOST, host_proc as unsafe extern "system" fn(_, _, _, _) -> _), (CLASS_OVERLAY, overlay_proc), (CLASS_PANEL, panel_proc)] {
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: instance(), lpszClassName: name, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() };
            if RegisterClassW(&wc) == 0 {
                return Err(Error::from_thread());
            }
        }
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, CLASS_HOST, w!("ToysRust"), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance()), None)?;
        HOST.set(hwnd);
        Ok(hwnd)
    }
}

/// Makes an overlay catch the pointer, with this shape.
pub fn catch_pointer(hwnd: HWND, shape: PCWSTR) {
    let ex = crate::win::ex_style(hwnd) & !WS_EX_TRANSPARENT;
    unsafe {
        SetWindowLongW(hwnd, GWL_EXSTYLE, ex.0 as i32);
        CURSOR.set(LoadCursorW(None, shape).unwrap_or_default());
        SetCursor(Some(CURSOR.get()));
    }
}

/// Click-through, never-activated popup used for all on-screen visuals.
pub fn create_overlay(ex: WINDOW_EX_STYLE, r: RECT) -> Result<HWND> {
    let ex = ex | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    unsafe { CreateWindowExW(ex, CLASS_OVERLAY, w!(""), WS_POPUP, r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(instance()), None) }
}

/// Popup that takes mouse and keyboard and reports them as `Event::Panel`. The pointer is hidden over it
/// until `panel_cursor` chooses one.
pub fn create_panel(ex: WINDOW_EX_STYLE, r: RECT) -> Result<HWND> {
    unsafe { CreateWindowExW(ex | WS_EX_TOOLWINDOW, CLASS_PANEL, w!(""), WS_POPUP, r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(instance()), None) }
}
/// Such as `IDC_ARROW`, or None to hide the pointer.
pub fn panel_cursor(hwnd: HWND, name: Option<PCWSTR>) {
    unsafe {
        let cursor = name.and_then(|n| LoadCursorW(None, n).ok());
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cursor.map_or(0, |c| c.0 as isize));
        SetCursor(cursor);
    }
}

/// A balloon from the tray icon of `host`.
pub fn notify(host: HWND, title: &str, text: &str) {
    if crate::prefs::quiet() || crate::prefs::quiet_full_screen() && full_screen() {
        return;
    }
    let mut data = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: host, uID: 1, uFlags: NIF_INFO, dwInfoFlags: NIIF_WARNING, ..Default::default() };
    if crate::prefs::mute() {
        data.dwInfoFlags |= NIIF_NOSOUND;
    }
    // One less, for the final zero.
    let copy = |to: &mut [u16], from: &str| to.iter_mut().rev().skip(1).rev().zip(from.encode_utf16()).for_each(|(to, from)| *to = from);
    copy(&mut data.szInfoTitle, title);
    copy(&mut data.szInfo, text);
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
}

pub fn window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 255];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn path_of_pid(pid: u32) -> String {
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(process);
        if ok { String::from_utf16_lossy(&buf[..len as usize]) } else { String::new() }
    }
}

pub fn process_path(hwnd: HWND) -> String {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let path = path_of_pid(pid);
    if !path.to_ascii_uppercase().ends_with("\\APPLICATIONFRAMEHOST.EXE") {
        return path;
    }
    // Store apps: the real process owns a child of the frame window.
    unsafe extern "system" fn find(child: HWND, lp: LPARAM) -> BOOL {
        let pids = unsafe { &mut *(lp.0 as *mut (u32, u32)) };
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(child, Some(&mut pid)) };
        if pid != pids.0 {
            pids.1 = pid;
        }
        BOOL::from(pid == pids.0)
    }
    let mut pids = (pid, 0u32);
    let _ = unsafe { EnumChildWindows(Some(hwnd), Some(find), LPARAM(&mut pids as *mut _ as isize)) };
    if pids.1 != 0 { path_of_pid(pids.1) } else { path }
}

pub fn is_excluded(hwnd: HWND, apps: &[String]) -> bool {
    !apps.is_empty() && crate::logic::is_app_excluded(&process_path(hwnd).to_uppercase(), &window_text(hwnd).to_uppercase(), apps)
}

pub fn game_mode() -> bool {
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN)
}

/// A game, a film or a presentation has the screen.
pub fn full_screen() -> bool {
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE || s == QUNS_BUSY)
}

/// Virtual screen, one pixel smaller on each side: a full-size overlay makes the taskbar opaque.
pub fn overlay_rect() -> RECT {
    let m = |i| unsafe { GetSystemMetrics(i) };
    let (x, y) = (m(SM_XVIRTUALSCREEN) + 1, m(SM_YVIRTUALSCREEN) + 1);
    RECT { left: x, top: y, right: x + m(SM_CXVIRTUALSCREEN) - 2, bottom: y + m(SM_CYVIRTUALSCREEN) - 2 }
}

pub fn monitors() -> Vec<(HMONITOR, MONITORINFO)> {
    unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool() {
            unsafe { &mut *(lp.0 as *mut Vec<(HMONITOR, MONITORINFO)>) }.push((m, mi));
        }
        BOOL(1)
    }
    let mut found: Vec<(HMONITOR, MONITORINFO)> = vec![];
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut found as *mut _ as isize)) };
    found
}
#[derive(Clone, Copy)]
pub struct Monitor {
    pub handle: HMONITOR,
    pub area: RECT,
    /// Without the taskbar.
    pub work: RECT,
    pub primary: bool,
    /// 1.0 at 96 dpi.
    pub scale: f32,
    pub device: [u16; 32],
}
impl Monitor {
    pub fn new(handle: HMONITOR) -> Self {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let (mut dpi, mut same) = (96, 96);
        unsafe {
            let _ = GetMonitorInfoW(handle, &mut mi as *mut _ as *mut MONITORINFO);
            let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
        }
        let i = mi.monitorInfo;
        Self { handle, area: i.rcMonitor, work: i.rcWork, primary: i.dwFlags & MONITORINFOF_PRIMARY != 0, scale: dpi as f32 / 96., device: mi.szDevice }
    }
    pub fn at(pt: POINT) -> Self {
        Self::new(unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) })
    }
    pub fn all() -> Vec<Self> {
        unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
            unsafe { &mut *(lp.0 as *mut Vec<Monitor>) }.push(Monitor::new(m));
            BOOL(1)
        }
        let mut found: Vec<Self> = vec![];
        let _ = unsafe { EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut found as *mut _ as isize)) };
        found
    }
}
pub fn inside(r: &RECT, p: POINT) -> bool {
    (r.left..r.right).contains(&p.x) && (r.top..r.bottom).contains(&p.y)
}

pub fn monitor_rect(pt: POINT) -> RECT {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi) };
    mi.rcMonitor
}

/// Another program may hold the clipboard for a moment.
pub fn open_clipboard(owner: HWND) -> bool {
    (0..10).any(|i| unsafe {
        if i > 0 {
            Sleep(10);
        }
        OpenClipboard(Some(owner)).is_ok()
    })
}

pub fn set_clipboard(text: &str) -> bool {
    set_clipboard_from(host(), text)
}
/// For other threads, which have no host window.
pub fn set_clipboard_from(owner: HWND, text: &str) -> bool {
    let data = wide(text);
    unsafe {
        // Another program may hold the clipboard for a moment.
        if !(0..10).any(|i| {
            if i > 0 {
                Sleep(10);
            }
            OpenClipboard(Some(owner)).is_ok()
        }) {
            return false;
        }
        let ok = EmptyClipboard().is_ok()
            && GlobalAlloc(GMEM_MOVEABLE, data.len() * 2).is_ok_and(|mem| {
                std::ptr::copy_nonoverlapping(data.as_ptr(), GlobalLock(mem) as *mut u16, data.len());
                let _ = GlobalUnlock(mem);
                const CF_UNICODETEXT: u32 = 13;
                SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).is_ok()
            });
        let _ = CloseClipboard();
        ok
    }
}

/// Whether this process runs as administrator.
pub fn elevated() -> bool {
    use windows::Win32::{Security::*, System::Threading::{GetCurrentProcess, OpenProcessToken}};
    let mut token = HANDLE::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let asked = GetTokenInformation(token, TokenElevation, Some(&mut elevation as *mut _ as *mut _), size_of::<TOKEN_ELEVATION>() as u32, &mut size);
        let _ = CloseHandle(token);
        asked.is_ok() && elevation.TokenIsElevated != 0
    }
}

/// One argument of a command line: a backslash before the closing quote has to be doubled.
pub fn quoted(arg: &str) -> String {
    let extra = arg.len() - arg.trim_end_matches('\\').len();
    format!("\"{arg}{}\"", "\\".repeat(extra))
}

/// Starts this program again as administrator. False if the user refused.
pub fn run_as_administrator(args: &[String]) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let args: Vec<String> = args.iter().map(|a| quoted(a)).collect();
    let (exe, args) = (wide(&exe.to_string_lossy()), wide(&args.join(" ")));
    let started = unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("runas"), PCWSTR(exe.as_ptr()), PCWSTR(args.as_ptr()), None, SW_SHOWNORMAL) };
    // Above 32 it started.
    started.0 as usize > 32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ctrl and Alt stay down while the last key of the shortcut is pressed again.
    #[test]
    fn a_shortcut_counts_again_once_its_key_is_released() {
        let (ctrl, alt, f11) = (0xA2, 0xA4, 0x7A);
        let keys = [(ctrl, true), (alt, true), (f11, true), (f11, true), (f11, false), (f11, true), (alt, false), (f11, true)];
        assert_eq!(keys.map(|(vk, down)| repeats(vk, down)), [false, false, false, true, false, false, false, true]);
    }
}
