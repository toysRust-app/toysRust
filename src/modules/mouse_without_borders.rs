//! Mouse Without Borders: the engine of `crate::mwb` on this PC's mouse, keyboard and clipboard.
use super::{Cx, Module, advanced_paste::clip as board, hide_cursor};
use crate::{
    app::log_err,
    mwb::{
        clip,
        engine::{Content, Desk, Engine, MouseInput, Persist, Setup},
        machines::{Area, Screens},
        net::Post,
        options::Options,
        service, status_path,
    },
    settings::{Hotkey, Props, Store},
    sys::{self, Event, WinEventHook},
};
use serde_json::{Value, json};
use std::{cell::RefCell, fs, net::{IpAddr, Ipv4Addr, Ipv6Addr}, path::{Path, PathBuf}, rc::Rc, sync::{Arc, Mutex}, time::{Duration, SystemTime}};
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::*, DataExchange::*, Ole::*, Shutdown::LockWorkStation, SystemInformation::*, SystemServices::MODIFIERKEYS_FLAGS, Threading::{CreateEventW, SetEvent}},
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

pub const KEY: &str = "MouseWithoutBorders";
const TITLE: &str = "Mouse Without Borders";
/// Marks what we inject for the other machine. Not `INJECTED_TAG`: its keys are a user's, and work
/// the shortcuts of this PC.
const TAG: usize = 0x4D57_4231;
const T_WAKE: usize = 0;
const T_TICK: usize = 1;
const T_CLIPBOARD: usize = 2;
const T_PROBE: usize = 3;
const T_UNLOCKED: usize = 4;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIB: u32 = 8;

type Found = Arc<Mutex<Option<PathBuf>>>;

/// This PC, as the engine sees it.
pub(crate) struct Pc {
    /// The probe window and what it saw.
    probe: Option<HWND>,
    found: Found,
    probe_timer: usize,
    wake_timer: usize,
    /// The clipboard we have seen, or wrote ourselves.
    sequence: u32,
}

/// What we are told is the button that was meant; what is injected is the physical one.
fn swapped(flags: u32) -> u32 {
    flags & !0x1E | (flags & 0x6) << 2 | (flags & 0x18) >> 2
}

fn send(input: INPUT) {
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
}

fn send_key(vk: u16, up: bool, extended: bool) {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let scan = unsafe { MapVirtualKeyW(vk.into(), MAPVK_VK_TO_VSC) } as u16;
    send(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, dwExtraInfo: TAG, time: 0 } } });
}

fn area(r: RECT) -> Area {
    Area { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
}

impl Desk for Pc {
    fn now(&self) -> u64 {
        sys::now()
    }
    fn screens(&self) -> Screens {
        let all = sys::monitors();
        let m = |i| unsafe { GetSystemMetrics(i) };
        let primary = Area { left: 0, top: 0, right: m(SM_CXSCREEN), bottom: m(SM_CYSCREEN) };
        let (x, y) = (m(SM_XVIRTUALSCREEN), m(SM_YVIRTUALSCREEN));
        let desktop = Area { left: x, top: y, right: x + m(SM_CXVIRTUALSCREEN), bottom: y + m(SM_CYVIRTUALSCREEN) };
        Screens { primary, desktop, monitors: all.iter().map(|(_, i)| area(i.rcMonitor)).collect() }
    }
    fn cursor(&self) -> (i32, i32) {
        let p = sys::cursor();
        (p.x, p.y)
    }
    fn set_cursor(&mut self, (x, y): (i32, i32)) {
        let _ = unsafe { SetCursorPos(x, y) };
    }
    fn mouse(&mut self, mut i: MouseInput) {
        if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 {
            i.flags = swapped(i.flags);
        }
        let mi = MOUSEINPUT { dx: i.x, dy: i.y, mouseData: i.data as u32, dwFlags: MOUSE_EVENT_FLAGS(i.flags), time: 0, dwExtraInfo: TAG };
        send(INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } });
    }
    fn key(&mut self, vk: u16, up: bool, extended: bool) {
        send_key(vk, up, extended);
    }
    fn release_modifiers(&mut self) {
        for vk in [VK_LWIN, VK_RWIN, VK_LSHIFT, VK_RSHIFT, VK_LCONTROL, VK_RCONTROL, VK_LMENU, VK_RMENU] {
            if sys::is_down(vk) {
                // Win alone, released, would open Start.
                if vk == VK_LWIN || vk == VK_RWIN {
                    sys::mask_win_key();
                }
                send_key(vk.0, true, matches!(vk, VK_RCONTROL | VK_RMENU | VK_LWIN | VK_RWIN));
            }
        }
    }
    fn hide_cursor(&mut self, hidden: bool) {
        if !hidden {
            return hide_cursor::restore();
        }
        if let Err(e) = hide_cursor::hide() {
            log_err("hide the pointer", Err(e));
            hide_cursor::restore();
        }
    }
    fn lock(&mut self) {
        log_err("lock", unsafe { LockWorkStation() });
    }
    fn fullscreen(&self, excluded: &[String]) -> bool {
        let front = unsafe { GetForegroundWindow() };
        if front == unsafe { GetShellWindow() } || front == unsafe { GetDesktopWindow() } {
            return false;
        }
        sys::full_screen() && !ignored(&sys::process_path(front), excluded)
    }
    fn notify(&mut self, text: &str) {
        sys::notify(sys::host(), TITLE, text);
    }
    fn set_clipboard(&mut self, content: Content) {
        if write(content) {
            self.sequence = unsafe { GetClipboardSequenceNumber() };
        }
    }
    fn open(&mut self, path: PathBuf, post: Post) {
        let what = if post == Post::Mspaint { std::process::Command::new("mspaint.exe").arg(&path).spawn() } else { std::process::Command::new("explorer.exe").arg(path.parent().unwrap_or(&path)).spawn() };
        log_err("open a received file", what.map(drop));
    }
    fn probe_drag(&mut self) {
        self.end_probe();
        match probe_window(self.found.clone(), self.wake_timer) {
            Ok(w) => {
                self.probe = Some(w);
                sys::set_timer(self.probe_timer, 500);
            }
            Err(e) => log_err("look for a dragged file", Err::<(), _>(e)),
        }
    }
}

impl Pc {
    /// For the service's agent, which only moves the pointer and types.
    pub(crate) fn headless() -> Self {
        Self { probe: None, found: Default::default(), probe_timer: 0, wake_timer: 0, sequence: 0 }
    }

    fn end_probe(&mut self) {
        sys::kill_timer(self.probe_timer);
        if let Some(w) = self.probe.take() {
            unsafe {
                let _ = RevokeDragDrop(w);
                let _ = DestroyWindow(w);
            }
        }
    }
}

/// `IsAppIgnoredByEasyMouseFullscreenCheck`: the excluded list has file names, with or without `.exe`.
fn ignored(path: &str, excluded: &[String]) -> bool {
    let name = |p: Option<&std::ffi::OsStr>| p.map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let (file, stem) = (name(Path::new(path).file_name()), name(Path::new(path).file_stem()));
    !file.is_empty() && excluded.iter().map(|e| e.trim().to_lowercase()).any(|e| e == file || e == stem)
}

// ---- dragged files --------------------------------------------------------

/// The first file of a `CF_HDROP`.
fn first_file(drop: HDROP) -> Option<PathBuf> {
    let mut name = [0u16; 1024];
    let n = unsafe { DragQueryFileW(drop, 0, Some(&mut name)) } as usize;
    (n > 0).then(|| PathBuf::from(String::from_utf16_lossy(&name[..n])))
}

fn dragged(data: &IDataObject) -> Option<PathBuf> {
    let format = FORMATETC { cfFormat: CF_HDROP as u16, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
    unsafe {
        let mut medium = data.GetData(&format).ok()?;
        let file = first_file(HDROP(medium.u.hGlobal.0));
        ReleaseStgMedium(&mut medium);
        file
    }
}

/// Asks what is being dragged and takes none of it.
#[implement(IDropTarget)]
struct Probe {
    found: Found,
    wake_timer: usize,
}

impl IDropTarget_Impl for Probe_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe { *effect = DROPEFFECT_NONE };
        if let Some(path) = data.as_ref().and_then(dragged) {
            *self.found.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
            sys::set_timer(self.wake_timer, 0);
        }
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe { *effect = DROPEFFECT_NONE };
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        Ok(())
    }
    fn Drop(&self, _: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe { *effect = DROPEFFECT_NONE };
        Ok(())
    }
}

/// An all but invisible window over every screen, for half a second, so that a drag in progress
/// enters it wherever the pointer goes.
fn probe_window(found: Found, wake_timer: usize) -> Result<HWND> {
    let m = |i| unsafe { GetSystemMetrics(i) };
    unsafe {
        // The thread is single threaded already; this adds what drag and drop needs.
        let _ = OleInitialize(None);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;
        let w = CreateWindowExW(ex, w!("STATIC"), w!(""), WS_POPUP, m(SM_XVIRTUALSCREEN), m(SM_YVIRTUALSCREEN), m(SM_CXVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN), None, None, Some(sys::instance()), None)?;
        let target: IDropTarget = Probe { found, wake_timer }.into();
        let ready = SetLayeredWindowAttributes(w, COLORREF(0), 1, LWA_ALPHA).and_then(|_| RegisterDragDrop(w, &target));
        if let Err(e) = ready {
            let _ = DestroyWindow(w);
            return Err(e);
        }
        let _ = ShowWindow(w, SW_SHOWNOACTIVATE);
        Ok(w)
    }
}

// ---- clipboard ------------------------------------------------------------

fn format(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}

/// What was just copied, in the order PowerToys looks at it: files, pictures, text.
fn read(temp: &Path) -> Option<Content> {
    if !sys::open_clipboard(sys::host()) {
        return None;
    }
    let file = unsafe { GetClipboardData(CF_HDROP) }.ok().and_then(|d| first_file(HDROP(d.0)));
    let png = board::bytes(format(w!("PNG")));
    let text = board::bytes(CF_UNICODETEXT).map(|b| {
        let wide: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0).collect();
        String::from_utf16_lossy(&wide)
    });
    let dib = (file.is_none() && png.is_none() && text.is_none()).then(|| board::bytes(CF_DIB)).flatten();
    let marked = |name| board::bytes(format(name)).map(|b| String::from_utf8_lossy(&b).trim_end_matches('\0').to_string());
    let rich = clip::Text { rtf: marked(w!("Rich Text Format")), html: marked(w!("HTML Format")), plain: text };
    let _ = unsafe { CloseClipboard() };
    if let Some(f) = file {
        return Some(Content::File(f));
    }
    // A picture that also has text is a piece of a document: the text is what was meant.
    if rich.plain.is_some() || rich.rtf.is_some() {
        return Some(Content::Text(rich));
    }
    if let Some(png) = png {
        return Some(Content::Image(png));
    }
    let pixels = board::decode(&board::bmp_file(&dib?)).ok()?;
    let path = temp.join("copy.png");
    board::encode(&pixels, &path, None).ok()?;
    let png = fs::read(&path).ok();
    let _ = fs::remove_file(path);
    png.map(Content::Image)
}

/// A bottom-up 32 bit `CF_DIB`.
fn dib((pixels, (w, h)): &board::Pixels) -> Vec<u8> {
    let mut out = vec![];
    for v in [40, *w, *h, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    for row in pixels.chunks_exact((*w).max(1) as usize).rev() {
        out.extend(row.iter().flat_map(|p| p.to_le_bytes()));
    }
    out
}

fn write(content: Content) -> bool {
    // Decoded before the clipboard is held.
    let picture = match &content {
        Content::Image(file) => match board::decode(file) {
            Ok(p) => Some(dib(&p)),
            Err(e) => return log_err_false(e),
        },
        _ => None,
    };
    if !sys::open_clipboard(sys::host()) {
        return false;
    }
    let done = (|| {
        unsafe { EmptyClipboard() }.ok()?;
        match content {
            Content::Text(t) => {
                if let Some(plain) = t.plain {
                    let wide: Vec<u8> = plain.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
                    board::put(CF_UNICODETEXT, &wide)?;
                }
                for (name, value) in [(w!("Rich Text Format"), t.rtf), (w!("HTML Format"), t.html)] {
                    if let Some(mut v) = value {
                        v.push('\0');
                        board::put(format(name), v.as_bytes())?;
                    }
                }
            }
            Content::Image(file) => {
                if file.starts_with(b"\x89PNG") {
                    board::put(format(w!("PNG")), &file)?;
                }
                board::put(CF_DIB, &picture?)?;
            }
            Content::File(path) => board::put(CF_HDROP, &board::drop_list(&path))?,
        }
        Some(())
    })();
    let _ = unsafe { CloseClipboard() };
    done.is_some()
}

fn log_err_false(e: Error) -> bool {
    log_err("read a received picture", Err::<(), _>(e));
    false
}

// ---- the module -----------------------------------------------------------

pub struct MouseWithoutBorders {
    cx: Cx,
    engine: Rc<RefCell<Option<Engine<Pc>>>>,
    /// Set by the network threads.
    wake: HANDLE,
    hooked: bool,
    /// The properties as last read or written: only what the engine changes is saved, so a change
    /// made meanwhile in the file is not undone.
    known: Value,
    status: Value,
    /// The service has the ports meanwhile.
    locked: bool,
    /// Toggle Easy Mouse and reconnect. The engine only sees keys while connected.
    keys: [Hotkey; 2],
    /// Ctrl+Alt+Del and the prompts of the administrator.
    _desktop: Option<WinEventHook>,
}

/// The computer's name, as PowerToys sends it.
pub fn machine_name() -> String {
    let mut buf = [0u16; 256];
    let mut n = buf.len() as u32;
    let _ = unsafe { GetComputerNameExW(ComputerNameDnsHostname, Some(PWSTR(buf.as_mut_ptr())), &mut n) };
    String::from_utf16_lossy(&buf[..(n as usize).min(32)])
}

fn folder() -> PathBuf {
    let desktop = unsafe { SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None) };
    let path = desktop.ok().and_then(|p| {
        let s = unsafe { p.to_string() };
        unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
        s.ok()
    });
    PathBuf::from(path.unwrap_or_default()).join("MouseWithoutBorders")
}

/// Captured screens are only kept for a day.
fn clean(dir: &Path) {
    for f in fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = f.metadata().and_then(|m| m.modified()).is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|d| d > Duration::from_secs(24 * 3600)));
        if old && f.path().is_file() {
            log_err("delete an old capture", fs::remove_file(f.path()));
        }
    }
}

impl MouseWithoutBorders {
    pub fn new(cx: Cx) -> Self {
        // Auto-reset, unsignalled.
        let wake = unsafe { CreateEventW(None, false, false, None) }.unwrap_or_default();
        sys::watch_handle(wake, cx.timer(T_WAKE));
        // The pointers come back even if we crash while they are hidden.
        sys::on_crash(cx.index, Some(hide_cursor::restore));
        sys::set_timer(cx.timer(T_TICK), 60_000);
        sys::set_timer(cx.timer(T_CLIPBOARD), 500);
        Self { cx, engine: Default::default(), wake, hooked: false, known: Value::Null, status: Value::Null, locked: false, keys: Default::default(), _desktop: WinEventHook::new(EVENT_SYSTEM_DESKTOPSWITCH, 0) }
    }

    fn start(&self, opts: Options) -> Engine<Pc> {
        let drops = folder();
        let inbox = drops.join("ScreenCaptures");
        clean(&inbox);
        let pc = Pc { probe: None, found: Default::default(), probe_timer: self.cx.timer(T_PROBE), wake_timer: self.cx.timer(T_WAKE), sequence: unsafe { GetClipboardSequenceNumber() } };
        let setup = Setup { name: machine_name(), bind: vec![IpAddr::V4(Ipv4Addr::UNSPECIFIED), IpAddr::V6(Ipv6Addr::UNSPECIFIED)], inbox, drops };
        let wake = self.wake.0 as usize;
        Engine::new(opts, setup, pc, move || log_err("wake", unsafe { SetEvent(HANDLE(wake as *mut _)) }))
    }

    /// Runs something on the engine, then saves and hooks as it left things.
    fn with(&mut self, f: impl FnOnce(&mut Engine<Pc>)) {
        let (persist, connected, status) = {
            let mut engine = self.engine.borrow_mut();
            let Some(e) = engine.as_mut() else { return };
            f(e);
            e.after_switch();
            let status: serde_json::Map<_, _> = e.status.iter().map(|(name, s)| (name.clone(), json!(format!("{s:?}")))).collect();
            (e.take_persist(), e.connected(), Value::Object(status))
        };
        if let Some(p) = persist {
            self.save(p);
        }
        self.hook(connected);
        if status != self.status {
            log_err("write the status", fs::write(status_path(self.cx.private), status.to_string()));
            self.status = status;
        }
    }

    fn save(&mut self, p: Persist) {
        let values = [
            ("SecurityKey", json!({ "value": p.key })),
            ("MachineID", json!({ "value": p.machine_id as i32 })),
            ("MachineMatrixString", json!(p.matrix)),
            ("MachinePool", json!({ "value": p.pool })),
            ("MatrixOneRow", json!({ "value": p.one_row })),
            ("WrapMouse", json!({ "value": p.wrap })),
            ("EasyMouse", json!({ "value": p.easy_mouse })),
        ];
        let known = &mut self.known;
        let changed: Vec<_> = values.into_iter().filter(|(k, v)| known[*k] != *v).collect();
        if changed.is_empty() {
            return;
        }
        let done = Store::update(&self.cx.store.module_path(KEY), |v| {
            v["name"] = json!(KEY);
            if v["version"].is_null() {
                v["version"] = json!("1.1");
            }
            for (k, value) in changed {
                v["properties"][k] = value.clone();
                known[k] = value;
            }
        });
        log_err("save Mouse Without Borders' settings", done);
    }

    /// Input is watched only while there is another machine to send it to.
    fn hook(&mut self, on: bool) {
        if std::mem::replace(&mut self.hooked, on) == on {
            return;
        }
        if !on {
            sys::filter_mouse(self.cx.index, None);
            sys::filter_keys(self.cx.index, None);
            return;
        }
        let engine = self.engine.clone();
        sys::filter_mouse(self.cx.index, Some(Box::new(move |msg, info| {
            info.dwExtraInfo != TAG && engine.try_borrow_mut().is_ok_and(|mut e| e.as_mut().is_some_and(|e| e.mouse(msg, (info.pt.x, info.pt.y), info.mouseData)))
        })));
        let engine = self.engine.clone();
        sys::filter_keys(self.cx.index, Some(Box::new(move |info, _| {
            info.dwExtraInfo != TAG && engine.try_borrow_mut().is_ok_and(|mut e| e.as_mut().is_some_and(|e| e.key(info.vkCode, info.flags.0)))
        })));
    }

    fn poll_clipboard(&mut self) {
        let sequence = unsafe { GetClipboardSequenceNumber() };
        self.with(|e| {
            if std::mem::replace(&mut e.desk.sequence, sequence) != sequence
                && e.connected()
                && let Some(content) = read(&std::env::temp_dir())
            {
                e.clipboard_changed(content);
            }
        });
    }
}

impl Module for MouseWithoutBorders {
    fn configure(&mut self, p: &Props) {
        let opts = Options::read(p);
        self.keys = [opts.toggle_easy_mouse, opts.reconnect];
        let read = &p.0["properties"];
        self.known = if read.is_object() { read.clone() } else { json!({}) };
        if self.engine.borrow().is_none() {
            let engine = self.start(opts);
            *self.engine.borrow_mut() = Some(engine);
            self.with(|_| {});
        } else {
            self.with(|e| e.configure(opts));
        }
    }

    /// Ids as in `signals`. While connected the engine's filter takes these keys before they get here.
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.keys[0], false), (1, self.keys[1], false)]
    }

    fn event(&mut self, ev: &Event) {
        if matches!(*ev, Event::SessionLock(_) | Event::Win { event: EVENT_SYSTEM_DESKTOPSWITCH, .. }) {
            self.with(Engine::forget_keys);
        }
        match *ev {
            // PowerToys' named events, in the order of `signals`.
            Event::Hotkey { id: 0, .. } => self.with(Engine::toggle_easy_mouse),
            Event::Hotkey { id: 1, .. } | Event::PowerResume if !self.locked => self.with(Engine::start),
            Event::SessionLock(true) if !self.cx.private && service::installed() => {
                self.locked = true;
                self.with(Engine::stop);
            }
            // A moment for the service's agent to let go of the ports.
            Event::SessionLock(false) if self.locked => sys::set_timer(self.cx.timer(T_UNLOCKED), 1500),
            Event::Timer(id) if id == self.cx.timer(T_UNLOCKED) => {
                sys::kill_timer(id);
                self.locked = false;
                self.with(Engine::start);
            }
            Event::Timer(id) if id == self.cx.timer(T_WAKE) => {
                // A one shot request from the drag probe comes by the same id.
                sys::kill_timer(id);
                self.with(|e| {
                    e.pump();
                    let found = e.desk.found.lock().unwrap_or_else(|e| e.into_inner()).take();
                    if let Some(path) = found {
                        e.drag_found(path);
                    }
                });
            }
            Event::Timer(id) if id == self.cx.timer(T_TICK) => self.with(Engine::tick),
            // shortcut: the clipboard is polled; a format listener would need the host window.
            Event::Timer(id) if id == self.cx.timer(T_CLIPBOARD) => self.poll_clipboard(),
            Event::Timer(id) if id == self.cx.timer(T_PROBE) => self.with(|e| e.desk.end_probe()),
            _ => {}
        }
    }
}

impl Drop for MouseWithoutBorders {
    fn drop(&mut self) {
        self.hook(false);
        [T_TICK, T_CLIPBOARD, T_UNLOCKED].iter().for_each(|&t| sys::kill_timer(self.cx.timer(t)));
        if let Some(mut e) = self.engine.borrow_mut().take() {
            e.desk.end_probe();
        }
        let _ = fs::remove_file(status_path(self.cx.private));
        sys::unwatch_handle(self.wake);
        sys::on_crash(self.cx.index, None);
        // The network threads are gone with the engine.
        let _ = unsafe { CloseHandle(self.wake) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swapped_buttons_are_the_other_ones_and_the_rest_the_same() {
        assert_eq!([0x2, 0x4, 0x8, 0x10, 0x8001, 0x800, 0x20].map(swapped), [0x8, 0x10, 0x2, 0x4, 0x8001, 0x800, 0x20]);
    }

    #[test]
    fn excluded_apps_match_with_or_without_extension() {
        let list = ["Game.EXE".to_string(), "other".into()];
        assert!(ignored(r"C:\x\game.exe", &list) && ignored(r"C:\Other.exe", &list));
        assert!(!ignored(r"C:\x\gam.exe", &list) && !ignored("", &list));
    }

    #[test]
    fn a_picture_becomes_a_bottom_up_dib() {
        let d = dib(&(vec![1, 2, 3, 4], (2, 2)));
        assert_eq!((d.len(), &d[40..44], &d[48..52]), (56, &[3, 0, 0, 0][..], &[1, 0, 0, 0][..]));
    }
}
