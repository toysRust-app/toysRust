//! The host: one thread, one message loop, one tray icon, one keyboard hook.
use crate::{backup, prefs, editors::{self, Editor}, file_explorer, file_windows::{self, Tool}, gpo, install, update, modules::{self, ALL, Cx, Module}, settings::{Props, Store, is_enabled}, settings_ui::{self, Window}, shell_menu::{self, Menu}, sys::{self, Bind, Event}};
use serde_json::Value;
use std::{fmt::Display, io::Write, path::PathBuf, rc::Rc, sync::{OnceLock, atomic::{AtomicBool, Ordering::Relaxed}}};
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{Com::*, Console::*, RemoteDesktop::*, Threading::*},
        UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

const T_RELOAD: usize = 0xFF00;
/// Every hour: looks whether a check for updates or an automatic backup is due.
const T_UPDATE: usize = 0xFF02;
/// The question about a new version came while something had the whole screen.
static ASK_LATER: AtomicBool = AtomicBool::new(false);
const MENU_EXIT: usize = 1;
const MENU_DOCS: usize = 2;
const MENU_DISPLAY: usize = 3;
const MENU_SETTINGS: usize = 4;
const MENU_BUG: usize = 5;
const MENU_AWAKE: usize = 100;
/// Awake's icon among those of the host window: ours is 1 and ZoomIt's 2.
const AWAKE_ICON: u32 = 3;

/// For a module whose shortcuts changed outside the settings folder.
pub fn reload_soon() {
    sys::set_timer(T_RELOAD, 150);
}

pub use crate::lang::tr;

/// The folder beside the program where everything is kept, in portable mode.
pub fn portable() -> Option<&'static std::path::Path> {
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOLDER.get_or_init(|| std::env::current_exe().ok().filter(|_| !install::installed()).and_then(|exe| crate::portable::of(&exe))).as_deref()
}

static LOG: OnceLock<PathBuf> = OnceLock::new();

/// The folder of the log.
pub fn log_folder() -> Option<&'static std::path::Path> {
    LOG.get().and_then(|p| p.parent())
}

/// Errors go to a small log file; nothing is ever sent anywhere.
pub fn log_err<E: Display>(what: &str, r: std::result::Result<(), E>) {
    if let (Err(e), Some(path)) = (r, LOG.get())
        && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(f, "{} {what}: {e}", crate::logic::format_iso(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)));
    }
}

fn message(text: &str) {
    let text = sys::wide(text);
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("ToysRust"), crate::sys::reading() | MB_ICONINFORMATION) };
}

/// We have no console of our own: the text goes where our output was sent, to the console we were
/// started from, or to a box.
pub fn say(text: &str) {
    let sent = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.is_ok_and(|h| matches!(unsafe { GetFileType(h) }, FILE_TYPE_DISK | FILE_TYPE_PIPE));
    if sent && writeln!(std::io::stdout(), "{text}").is_ok() {
        return;
    }
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok() {
        let line: Vec<u16> = format!("\r\n{text}\r\n").encode_utf16().collect();
        if unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.is_ok_and(|h| unsafe { WriteConsoleW(h, &line, None, None) }.is_ok()) {
            return;
        }
    }
    message(text);
}

/// Starts without showing a window, as Windows and the updates start it.
pub const BACKGROUND: &str = "--background";

const USAGE: &str = "\
toysrust                      Start ToysRust and open its window
toysrust --background         Start it with only its icon in the tray
toysrust --settings           Open the settings
toysrust --tour               Take the tour
toysrust --whats-new          Show what changed in each version
toysrust --awake --help       Keep the computer awake, with its own options
toysrust --install            Install it for this user
    --startup, --no-startup   Start it with Windows, or not
    --quiet                   Ask nothing
toysrust --uninstall          Uninstall it
toysrust --settings-dir DIR   Use the settings of another folder
toysrust --version            Show the version
toysrust --help               Show this text";

struct App {
    store: Rc<Store>,
    private: bool,
    modules: Vec<Option<Box<dyn Module>>>,
    /// Last settings given to each module, to skip files that did not really change.
    given: Vec<Value>,
    general: Value,
    /// What a click, a double click and a middle click on the icon do.
    presses: [Opens; 3],
    /// Whether the icon is next to the clock.
    shown: bool,
    /// Awake's icon as it was last shown: whether it is on, and its text.
    awake: Option<(bool, String)>,
    /// What group policies force on or off, by module.
    policies: Vec<Option<bool>>,
    icon: HICON,
    click: Click,
}

/// What the presses on the tray icon have meant so far.
#[derive(Default)]
struct Click {
    /// The flyout was up when the button went down: that press only closes it.
    closing: bool,
    double: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Opens {
    Nothing,
    Panel,
    Settings,
    Menu,
}

/// The words the choices of the presses are saved as, in the order the settings offer them.
pub(crate) const OPENS: [&str; 4] = ["panel", "settings", "menu", "nothing"];
/// (our option, its default among `OPENS`) for a click, a double click and a middle click.
pub(crate) const PRESSES: [(&str, usize); 3] = [("tray_click", 0), ("tray_double_click", 1), ("tray_middle_click", 3)];

/// Which of `OPENS` is chosen for the press `n` of `PRESSES`.
pub(crate) fn chosen(own: &Value, n: usize) -> usize {
    let (key, default) = PRESSES[n];
    OPENS.iter().position(|w| own[key].as_str() == Some(w)).unwrap_or(default)
}

/// What each press does; without the flyout, the settings take its place.
fn presses(own: &Value, quick_access: bool) -> [Opens; 3] {
    [0, 1, 2].map(|n| match [Opens::Panel, Opens::Settings, Opens::Menu, Opens::Nothing][chosen(own, n)] {
        Opens::Panel if !quick_access => Opens::Settings,
        o => o,
    })
}

impl Click {
    /// A click does its thing at once. PowerToys waits to know whether it is a double one, half a second in which nothing
    /// seems to happen: here the flyout goes by itself when the settings take its place.
    fn opens(&mut self, msg: u32, [click, double, middle]: [Opens; 3], panel_open: impl FnOnce() -> bool) -> Opens {
        // The press that closes the flyout does not open it again.
        let unless_closing = |o| if o == Opens::Panel && self.closing { Opens::Nothing } else { o };
        match msg {
            WM_LBUTTONDOWN => (self.closing, self.double) = (panel_open(), false),
            WM_MBUTTONDOWN => self.closing = panel_open(),
            WM_LBUTTONUP if !self.double => return unless_closing(click),
            WM_MBUTTONUP => return unless_closing(middle),
            WM_LBUTTONDBLCLK => {
                self.double = true;
                // The first click has done the same already.
                if double != click {
                    return double;
                }
            }
            _ => {}
        }
        Opens::Nothing
    }
}

/// Which entry of Awake's menu is in use.
fn awake_now(p: &Props, items: &[(i32, i32, String)]) -> Option<usize> {
    let (mode, minutes) = (p.int("mode", 0, 0..=3), p.int("intervalHours", 0, 0..=9999) * 60 + p.int("intervalMinutes", 1, 0..=9999));
    items.iter().position(|(m, mins, _)| *m == mode && (*mins == 0 || *mins == minutes))
}

/// Awake's icon by the clock, unless its settings hide it: whether it is on, and its text.
fn awake_icon(p: &Props) -> Option<(bool, String)> {
    let items = modules::awake_menu(p);
    // A date, or a time that is not in the menu, has no name.
    let text = awake_now(p, &items).map_or("Awake".into(), |i| format!("Awake: {}", items[i].2));
    p.bool("show_tray_icon", true).then(|| (p.int("mode", 0, 0..=3) != 0, text))
}

impl App {
    /// Brings modules in line with the settings on disk.
    fn reload(&mut self) {
        crate::lang::load(&self.store.root);
        crate::prefs::load(&self.store.root);
        match Store::read(&self.store.general_path()) {
            Ok(v) => self.general = v,
            // Being written right now: try again shortly.
            Err(_) => return sys::set_timer(T_RELOAD, 500),
        }
        let own = Store::read(&crate::prefs::path(&self.store.root)).unwrap_or_default();
        self.presses = presses(&own, self.quick_access());
        self.show_icon();
        for (index, info) in ALL.iter().enumerate() {
            if !self.policies[index].unwrap_or_else(|| is_enabled(&self.general, info.key, info.default_on)) {
                self.modules[index] = None;
                self.given[index] = Value::Null;
                continue;
            }
            let Ok(cfg) = Store::read(&self.store.module_path(info.key)) else {
                sys::set_timer(T_RELOAD, 500);
                continue;
            };
            let fresh = self.modules[index].is_none();
            let module = self.modules[index].get_or_insert_with(|| (info.create)(Cx { index, store: self.store.clone(), private: self.private }));
            if fresh || self.given[index] != cfg {
                module.configure(&Props(&cfg));
                self.given[index] = cfg;
            }
        }
        self.show_awake();
        self.modules.iter_mut().flatten().for_each(|m| m.files_changed());
        let mut binds = vec![];
        for (module, m) in self.modules.iter().enumerate() {
            let keys = m.iter().flat_map(|m| m.hotkeys()).filter(|(_, k, _)| k.key != 0);
            binds.extend(keys.map(|(id, key, repeat)| Bind { key, module, id, repeat }));
        }
        // The flyout's own shortcut, under an index of no module.
        if self.quick_access() {
            let keys = Props(&serde_json::json!({ "properties": { "keys": self.general["quick_access_shortcut"] } })).hotkey("keys", Default::default());
            binds.extend((keys.key != 0).then_some(Bind { key: keys, module: ALL.len(), id: 0, repeat: false }));
        }
        sys::set_binds(binds);
        sys::watch_keys(self.modules.iter().flatten().any(|m| m.watches_keys()));
    }

    fn tray(&self, action: NOTIFY_ICON_MESSAGE) {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: sys::host(),
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: sys::WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        for (d, s) in data.szTip.iter_mut().zip("ToysRust".encode_utf16()) {
            *d = s;
        }
        let _ = unsafe { Shell_NotifyIconW(action, &data) };
    }

    /// PowerToys' `show_tray_icon`: adds or takes away the icon when it changes.
    fn show_icon(&mut self) {
        let show = self.general["show_tray_icon"].as_bool().unwrap_or(true);
        if show != self.shown {
            self.tray(if show { NIM_ADD } else { NIM_DELETE });
            self.shown = show;
        }
    }

    /// Awake's own icon, as PowerToys has: it tells whether it is on, and changes it.
    fn show_awake(&mut self) {
        let index = modules::index_of("Awake");
        let want = self.modules[index].as_ref().and_then(|_| awake_icon(&Props(&self.given[index])));
        if want == self.awake {
            return;
        }
        let mut data = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: sys::host(), uID: AWAKE_ICON, ..Default::default() };
        if let Some((on, text)) = &want {
            let png: &[u8] = if *on { include_bytes!("../assets/icons/Awake.png") } else { include_bytes!("../assets/awake-off.png") };
            let size = icon_size();
            data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            data.uCallbackMessage = sys::WM_AWAKE_TRAY;
            data.hIcon = unsafe { CreateIconFromResourceEx(png, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR) }.unwrap_or_default();
            // The last place stays empty, as the text must end in zero.
            data.szTip[..127].iter_mut().zip(text.encode_utf16()).for_each(|(to, from)| *to = from);
        }
        let action = match (&self.awake, &want) {
            (_, None) => NIM_DELETE,
            (None, _) => NIM_ADD,
            _ => NIM_MODIFY,
        };
        unsafe {
            let _ = Shell_NotifyIconW(action, &data);
            // The shell keeps a copy.
            let _ = DestroyIcon(data.hIcon);
        }
        self.awake = want;
    }

    /// PowerToys' `enable_quick_access`: without it, a click on the icon opens the settings.
    fn quick_access(&self) -> bool {
        self.general["enable_quick_access"].as_bool().unwrap_or(true)
    }

    fn panel(&self) {
        let id = NOTIFYICONIDENTIFIER { cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32, hWnd: sys::host(), uID: 1, ..Default::default() };
        let at = unsafe { Shell_NotifyIconGetRect(&id) }.unwrap_or_else(|_| {
            let p = sys::cursor();
            RECT { left: p.x, top: p.y, right: p.x, bottom: p.y }
        });
        settings_ui::open_panel(&self.store.root, self.private, sys::host(), at);
    }

    /// Returns false if the user chose to exit. `own` is the menu of Awake's icon.
    fn menu(&mut self, own: bool) -> bool {
        let awake = Store::read(&self.store.module_path("Awake")).unwrap_or(Value::Null);
        let p = Props(&awake);
        let awake_items = modules::awake_menu(&p);
        let now = awake_now(&p, &awake_items);
        let chosen = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return true };
            let item = |m: HMENU, id: usize, text: &str, checked: bool| {
                let text = sys::wide(text);
                let _ = AppendMenuW(m, MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED }, id, PCWSTR(text.as_ptr()));
            };
            if self.modules[modules::index_of("Awake")].is_some() {
                let sub = if own { menu } else { CreatePopupMenu().unwrap_or(menu) };
                for (i, (_, _, text)) in awake_items.iter().enumerate() {
                    item(sub, MENU_AWAKE + i, text, now == Some(i));
                }
                let _ = AppendMenuW(sub, MF_SEPARATOR, 0, None);
                item(sub, MENU_DISPLAY, tr("Keep the screen on", "Mantener la pantalla encendida"), p.bool("keepDisplayOn", false));
                if sub != menu {
                    let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, w!("Awake"));
                }
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            }
            item(menu, MENU_SETTINGS, tr("Settings", "Ajustes"), false);
            // As PowerToys' menu, with our pages.
            if !own {
                item(menu, MENU_DOCS, tr("Documentation", "Documentación"), false);
                item(menu, MENU_BUG, tr("Report a bug", "Informar de un error"), false);
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                item(menu, MENU_EXIT, tr("Exit", "Salir"), false);
            }
            sys::show_menu(menu, sys::cursor(), sys::host(), crate::comp::dark())
        };
        match chosen {
            MENU_EXIT => return false,
            MENU_SETTINGS if own => settings_ui::open_page(&self.store.root, self.private, sys::host(), "Awake"),
            MENU_SETTINGS => settings_ui::open(&self.store.root, self.private, sys::host()),
            MENU_DOCS => settings_ui::cards::open_url("https://github.com/iagoesteevezz/toysRust/blob/main/docs/utilities.md"),
            MENU_BUG => settings_ui::cards::open_url("https://github.com/iagoesteevezz/toysRust/issues/new/choose"),
            MENU_DISPLAY => log_err("save settings", modules::awake_toggle_display(&self.store)),
            i if (MENU_AWAKE..MENU_AWAKE + awake_items.len()).contains(&i) => {
                let (mode, minutes, _) = awake_items[i - MENU_AWAKE];
                log_err("save settings", modules::awake_set_mode(&self.store, mode, minutes));
                // Made again by `reload`: the same time chosen twice counts from now, though its file did not change.
                if let Some(i) = ALL.iter().position(|m| m.key == "Awake") {
                    self.modules[i] = None;
                }
            }
            _ => return true,
        }
        self.reload();
        true
    }

    /// PowerToys' `PeriodicUpdateWorker`: once a day, or two hours after a failure. The work and the
    /// notification are on a thread that ends with them.
    fn periodic_update_check(&self) {
        let Some(dir) = log_folder().map(std::path::Path::to_path_buf) else { return };
        let before = update::read(&dir);
        let failed = matches!(before.status, update::Status::NetworkError | update::Status::DownloadFailed);
        let own = Store::read(&prefs::path(&self.store.root)).unwrap_or_default();
        if !update::due(own["update_check"].as_str().unwrap_or_default(), failed, update::now().saturating_sub(before.checked)) {
            return;
        }
        let skipped = own["update_skipped"].as_str().unwrap_or_default().to_string();
        let fetch = self.general["download_updates_automatically"].as_bool().unwrap_or(true) && !gpo::no_update_downloads();
        let toast = self.general["show_new_updates_toast_notification"].as_bool().unwrap_or(true) && !gpo::no_update_toast();
        let window = sys::host().0 as usize;
        let root = self.store.root.clone();
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let state = update::check(&dir, fetch, true);
            if toast && update::announce(&state.version, &before.version, &skipped) {
                ask(HWND(window as _), &dir, &root, &state);
            }
            unsafe { CoUninitialize() };
        });
    }

    /// `backup_every`: the copy is made, if due, on a thread that ends with it.
    fn automatic_backup(&self) {
        let own = Store::read(&prefs::path(&self.store.root)).unwrap_or_default();
        if !matches!(own["backup_every"].as_str(), Some("day" | "week")) {
            return;
        }
        let root = self.store.root.clone();
        std::thread::spawn(move || {
            let computer = std::env::var("COMPUTERNAME").unwrap_or_default();
            log_err("automatic backup", backup::automatic_run(&root, &backup::folder(), &own, update::now() as i64, &computer).map(drop));
        });
    }

    /// Returns false when it is time to exit.
    fn handle(&mut self, ev: Event) -> bool {
        if matches!(ev, Event::PowerResume | Event::SessionLock(false)) {
            sys::renew_hooks();
        }
        match ev {
            Event::Quit => return false,
            Event::Tray(msg @ (WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_MBUTTONDOWN | WM_MBUTTONUP)) => {
                let private = self.private;
                match self.click.opens(msg, self.presses, || settings_ui::panel_open(private)) {
                    Opens::Panel => self.panel(),
                    Opens::Settings => settings_ui::open(&self.store.root, private, sys::host()),
                    Opens::Menu => return self.menu(false),
                    Opens::Nothing => {}
                }
            }
            Event::Tray(WM_RBUTTONUP | WM_CONTEXTMENU) => return self.menu(false),
            // Both buttons open it, as in PowerToys.
            Event::AwakeTray(WM_LBUTTONUP | WM_RBUTTONUP | WM_CONTEXTMENU) => return self.menu(true),
            Event::Tray(_) | Event::AwakeTray(_) => {}
            Event::TaskbarCreated => {
                if self.shown {
                    self.tray(NIM_ADD);
                }
                self.awake = None;
                self.show_awake();
                self.modules.iter_mut().flatten().for_each(|m| m.event(&ev));
            }
            Event::TestNotification => sys::notify(sys::host(), "ToysRust", tr("This is how a notification looks.", "Así se ve una notificación.")),
            Event::Timer(T_UPDATE) => {
                sys::set_timer(T_UPDATE, 60 * 60 * 1000);
                if ASK_LATER.swap(false, Relaxed) && let Some(dir) = log_folder().map(std::path::Path::to_path_buf) {
                    let (window, root) = (sys::host().0 as usize, self.store.root.clone());
                    std::thread::spawn(move || {
                        // It may have been installed or skipped from the settings meanwhile.
                        let state = update::read(&dir);
                        let own = Store::read(&prefs::path(&root)).unwrap_or_default();
                        if update::announce(&state.version, "", own["update_skipped"].as_str().unwrap_or_default()) {
                            ask(HWND(window as _), &dir, &root, &state);
                        }
                    });
                }
                // Only the installed program looks for updates by itself.
                if install::installed() {
                    self.periodic_update_check();
                }
                self.automatic_backup();
            }
            Event::Timer(T_RELOAD) => {
                sys::kill_timer(T_RELOAD);
                self.reload();
            }
            Event::OsHotkey(_) => {
                // Registered by the Command Palette module: PowerToys' OS-hotkey path.
                let i = crate::modules::index_of(crate::cmdpal::KEY);
                let hot = Event::Hotkey { module: i, id: crate::modules::cmdpal::SHORTCUT };
                self.modules[i].iter_mut().for_each(|m| m.event(&hot));
            }
            Event::Hotkey { module, .. } if module == ALL.len() => self.panel(),
            // Addressed to one module.
            Event::Hotkey { module, .. } => self.modules[module].iter_mut().for_each(|m| m.event(&ev)),
            Event::Timer(id) => self.modules.get_mut(id >> 8).and_then(|m| m.as_mut()).into_iter().for_each(|m| m.event(&ev)),
            _ => self.modules.iter_mut().flatten().for_each(|m| m.event(&ev)),
        }
        true
    }
}

/// A balloon of the tray icon about a new version.
/// Asks whether to install the new version: a downloaded one installs and restarts ToysRust, one not yet
/// downloaded opens the page of updates, where it can be. Runs on the checking thread, so the host keeps going.
fn ask(host: HWND, dir: &std::path::Path, root: &std::path::Path, state: &update::State) {
    if crate::prefs::quiet_full_screen() && sys::full_screen() {
        // Asked again at the next hourly look.
        ASK_LATER.store(true, Relaxed);
        return;
    }
    let ready = state.status == update::Status::Ready;
    let question = if ready {
        tr("Do you want to install it now? ToysRust will restart.", "¿Quieres instalarla ahora? ToysRust se reiniciará.")
    } else {
        tr("Do you want to open the settings to download it?", "¿Quieres abrir los ajustes para descargarla?")
    };
    let text = format!("{} ToysRust {}\n\n{question}", tr("A new version is available:", "Hay una versión nueva:"), state.version);
    let wide = sys::wide(&text);
    let answer = unsafe { MessageBoxW(None, PCWSTR(wide.as_ptr()), w!("ToysRust"), crate::sys::reading() | MB_YESNO | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST) };
    if answer != IDYES {
        return;
    }
    if !ready {
        return settings_ui::open_page(root, false, host, "Updates");
    }
    // As the page of updates does: the new program closes this one and installs itself.
    let started = update::unpack(dir, state).map_err(std::io::Error::other).and_then(|exe| {
        std::process::Command::new(exe).args(["--install", "--quiet", "--replace", &(host.0 as usize).to_string()]).spawn().map(drop)
    });
    log_err("install the update", started);
}

/// The one in assets/, which build.rs puts in the program.
pub fn load_icon(size: i32) -> Result<HICON> {
    let icon = unsafe { LoadImageW(Some(sys::instance()), PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR) }?;
    Ok(HICON(icon.0))
}

fn prepare() -> Result<()> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()
    }
}

fn icon_size() -> i32 {
    unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16)
}

/// `open`: shows the settings, for whoever started it by hand.
fn start(root: PathBuf, private: bool, open: bool) -> Result<()> {
    prepare()?;
    std::fs::create_dir_all(&root)?;
    let host = sys::create_host()?;
    let mut app = App {
        store: Rc::new(Store { root }),
        private,
        modules: ALL.iter().map(|_| None).collect(),
        given: vec![Value::Null; ALL.len()],
        general: Value::Null,
        presses: presses(&Value::Null, true),
        shown: false,
        awake: None,
        policies: gpo::modules(),
        icon: load_icon(icon_size())?,
        click: Default::default(),
    };
    let _ = unsafe { WTSRegisterSessionNotification(host, NOTIFY_FOR_THIS_SESSION) };

    // PowerToys' named events let other programs trigger our modules.
    let mut handles = vec![unsafe {
        let dir = sys::wide(&app.store.root.to_string_lossy());
        FindFirstChangeNotificationW(PCWSTR(dir.as_ptr()), true, FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME)?
    }];
    let mut signals = vec![];
    for (module, info) in ALL.iter().enumerate() {
        for (id, name) in info.signals.iter().enumerate() {
            let name = sys::wide(&format!("Local\\{name}{}", if private { "-private" } else { "" }));
            handles.push(unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr())) }?);
            signals.push(Event::Hotkey { module, id: id as u8 });
        }
    }

    // Menus left by a run that did not end well; the enabled ones come back.
    if !private {
        Menu::ALL.into_iter().for_each(|m| log_err("context menu", shell_menu::remove(m)));
        // Its handlers stay registered between starts only while it is on: see to what was left.
        if !is_enabled(&Store::read(&app.store.general_path()).unwrap_or_default(), "File Explorer", true) {
            log_err("File Explorer add-ons", file_explorer::uninstall());
        }
    }
    if !private && let Some(on) = gpo::run_at_startup() && on != settings_ui::autostart::enabled() {
        log_err("start with Windows", settings_ui::autostart::set(on));
    }
    if !private {
        log_err("start with Windows", settings_ui::autostart::renew());
    }
    app.reload();
    if !private && install::installed() {
        std::env::current_exe().ok().and_then(|e| e.parent().map(install::clean_old));
    }
    if !private && portable().is_some() {
        install::clean_replaced();
    }
    if !private {
        sys::set_timer(T_UPDATE, 60 * 1000);
    }
    sys::install_keyboard_hook()?;
    // In case the settings could not be read yet.
    app.show_icon();
    // A private instance is one under test: nothing pops up by itself.
    if !private && let Some(which) = settings_ui::first_window(&app.store.root).or(open.then_some(Window::Settings)) {
        settings_ui::open_window(which, &app.store.root, private, host);
    }

    let mut msg = MSG::default();
    'run: loop {
        let began = std::time::Instant::now();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let event = sys::pop();
        let (more, stay) = (event.is_some(), event.is_none_or(|ev| app.handle(ev)));
        if !stay {
            break 'run;
        }
        // Windows waits 300 ms for a hook before giving up on it.
        if began.elapsed().as_millis() > 250 {
            sys::renew_hooks();
        }
        if more {
            continue;
        }
        let watched = sys::watched();
        let all: Vec<HANDLE> = handles.iter().copied().chain(watched.iter().map(|w| w.0)).collect();
        let woke = unsafe { MsgWaitForMultipleObjectsEx(Some(&all), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE) }.0 as usize;
        match woke {
            0 => {
                let _ = unsafe { FindNextChangeNotification(handles[0]) };
                // Editors write in several steps; wait for the dust to settle.
                sys::set_timer(T_RELOAD, 150);
            }
            n if n < handles.len() => {
                // Whoever signalled was in front, not us: the window this opens must be able to come up.
                sys::empty_input();
                sys::push(signals[n - 1]);
            }
            n if n < all.len() => sys::push(Event::Timer(watched[n - handles.len()].1)),
            _ => {}
        }
    }
    app.modules.iter_mut().for_each(|m| *m = None);
    app.tray(NIM_DELETE);
    app.show_awake();
    sys::remove_keyboard_hook();
    Ok(())
}

fn parse_rect(s: &str) -> Option<RECT> {
    let v: Vec<i32> = s.split(',').map(str::parse).collect::<std::result::Result<_, _>>().ok()?;
    let [left, top, right, bottom] = v[..] else { return None };
    Some(RECT { left, top, right, bottom })
}

/// Waits for the instance that owns that window to leave, asking it to.
pub(crate) fn replace(host: HWND) {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(host, Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return };
        log_err("close the previous instance", PostMessageW(Some(host), WM_CLOSE, WPARAM(0), LPARAM(0)));
        WaitForSingleObject(process, 10_000);
        let _ = CloseHandle(process);
    }
}

/// PowerToys' `run_elevated`: the resident process starts again as administrator. It stays as it is if the user
/// says no, and does not ask again after `--restartedElevated`.
fn elevates(root: &std::path::Path, open: bool) -> bool {
    let general = Store::read(&Store { root: root.into() }.general_path()).unwrap_or_default();
    let mut args = vec!["--restartedElevated".to_string()];
    if !open {
        args.push(BACKGROUND.into());
    }
    general["run_elevated"].as_bool() == Some(true) && !sys::elevated() && sys::run_as_administrator(&args)
}

/// `toysrust [--settings-dir DIR]`. With a private directory it also uses private event
/// names, so it can run next to PowerToys without the two reacting to each other's triggers.
/// The resident process starts itself again with `--settings` or `--panel RECT` to show a window, so
/// that all a window needs is gone when it is closed; `--host` then says which window is the resident one.
pub fn run() {
    // Mouse Without Borders' service mode: before anything of the user's is read.
    if let Some(done) = crate::mwb::service::dispatch(&std::env::args_os().skip(1).collect::<Vec<_>>()) {
        if let Err(e) = done {
            // Only installing and removing are run by someone who can read it.
            if std::env::args().any(|a| a == crate::mwb::service::INSTALL || a == crate::mwb::service::REMOVE) {
                message(&format!("ToysRust: {e}"));
            }
        }
        return;
    }
    let mut args = std::env::args_os().skip(1);
    let (mut private, mut window, mut host) = (None, None, HWND::default());
    let mut launcher = false;
    // Power Display's process: whether to show it at once.
    let mut display = None;
    // Command Palette: true for its settings window.
    let mut palette: Option<bool> = None;
    let mut dock = false;
    let (mut tool, mut paths, mut peeked) = (None, vec![], None);
    let mut trimmed = None;
    let (mut replaced, mut restarted, mut open) = (None, false, true);
    let mut awake: Option<Vec<String>> = None;
    // The installer: true to install, false to uninstall; without questions; start with Windows.
    let (mut setup, mut quiet, mut startup): (Option<bool>, bool, Option<bool>) = (None, false, None);
    let (mut launched, mut page) = (None, None);
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--help" | "-h" | "-?" | "/?") => return say(USAGE),
            Some("--version" | "-V") => return say(concat!("ToysRust ", env!("CARGO_PKG_VERSION"))),
            Some("--settings") => window = Some(Window::Settings),
            // Everything that follows is its.
            Some("--peek") => peeked = Some(args.by_ref().collect::<Vec<_>>()),
            Some(crate::modules::zoomit::record::trim::FLAG) => trimmed = args.next().map(PathBuf::from),
            Some("--zones") => window = Some(Window::Zones),
            Some("--tour") => window = Some(Window::Tour),
            Some("--oobe") => window = Some(Window::Oobe),
            Some("--whats-new") => window = Some(Window::WhatsNew),
            Some("--accent-guide") => window = Some(Window::AccentGuide),
            // The page of the settings to show.
            Some("--page") if let Some(p) = args.next() => page = p.into_string().ok(),
            Some("--keyboard-editor") => window = Some(Window::Keyboard),
            Some("--color-editor") => window = Some(Window::Colors),
            Some("--advanced-paste") => window = Some(Window::Paste),
            Some("--panel") if let Some(r) = args.next().and_then(|a| parse_rect(a.to_str()?)) => window = Some(Window::Panel(r)),
            Some("--host") if let Some(h) = args.next().and_then(|a| a.to_str()?.parse::<usize>().ok()) => host = HWND(h as *mut _),
            Some("--settings-dir") if let Some(dir) = args.next() => private = Some(PathBuf::from(dir)),
            Some("--restartedElevated") => restarted = true,
            Some(BACKGROUND) => open = false,
            Some("--install") => setup = Some(true),
            Some("--uninstall") => setup = Some(false),
            Some("--quiet") => quiet = true,
            Some("--startup") => startup = Some(true),
            Some("--no-startup") => startup = Some(false),
            // A workspace to launch, with what else its launcher takes.
            Some("--launch-workspace") => launched = Some(vec![]),
            // Everything after it is Awake's.
            Some(crate::run::FLAG) => launcher = true,
            Some(crate::run::community::FLAG) => std::process::exit(crate::run::community::host(&args.by_ref().map(PathBuf::from).collect::<Vec<_>>()).unwrap_or(1)),
            Some(crate::power_display::process::FLAG) => display = Some(false),
            Some(crate::power_display::process::SHOW) if display.is_some() => display = Some(true),
            Some(crate::cmdpal::FLAG) => palette = Some(false),
            Some(crate::cmdpal::SETTINGS_FLAG) => palette = Some(true),
            Some(crate::cmdpal::DOCK_FLAG) => dock = true,
            Some("--awake") => awake = Some(args.by_ref().map(|a| a.to_string_lossy().into_owned()).collect()),
            Some("--replace") if let Some(h) = args.next().and_then(|a| a.to_str()?.parse::<usize>().ok()) => replaced = Some(HWND(h as *mut _)),
            Some(flag) if let Some(t) = Tool::from_flag(flag) => tool = Some(t),
            Some(flag) if let Some(e) = Editor::from_flag(flag) => window = Some(Window::Editor(e)),
            Some(a) if launched.is_some() => launched.get_or_insert_with(Vec::new).push(a.to_string()),
            _ if tool.is_some() || matches!(window, Some(Window::Editor(_))) => paths.push(file_windows::fix_path(a)),
            _ => return say(USAGE),
        }
    }
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let log_dir = match (&private, portable()) {
        (Some(d), _) => d.with_extension("log.d"),
        (None, Some(folder)) => folder.to_path_buf(),
        (None, None) => local.join("ToysRust"),
    };
    let _ = std::fs::create_dir_all(&log_dir);
    let log = log_dir.join("toysrust.log");
    // A window adds to the log of the resident process.
    if setup.is_none() && window.is_none() && tool.is_none() && awake.is_none() && peeked.is_none() && launched.is_none() && !launcher && display.is_none() && palette.is_none() && !dock && trimmed.is_none() {
        let _ = std::fs::remove_file(&log);
    }
    let _ = LOG.set(log);

    let is_private = private.is_some();
    let root = private.or_else(|| portable().map(crate::portable::settings)).unwrap_or_else(|| local.join("Microsoft").join("PowerToys"));
    crate::lang::load(&root);
    crate::prefs::load(&root);
    if let Some(installing) = setup {
        let done = prepare().map_err(std::io::Error::other).and_then(|_| {
            if installing { install::run_install(quiet, startup, replaced) } else { install::run_uninstall(quiet) }
        });
        if let Err(e) = done {
            if quiet {
                log_err("setup", Err::<(), _>(&e));
                std::process::exit(1);
            }
            message(&format!("ToysRust: {e}"));
        }
        return;
    }
    let result = if let Some(video) = trimmed {
        prepare().and_then(|_| crate::modules::zoomit::record::trim::run(video, load_icon(icon_size())?))
    } else if dock {
        prepare().and_then(|_| crate::cmdpal::dock::run(root, is_private, load_icon(icon_size())?))
    } else if let Some(settings) = palette {
        let open = if settings { crate::cmdpal::settings_window::run } else { crate::cmdpal::window::run };
        prepare().and_then(|_| open(root, is_private, load_icon(icon_size())?))
    } else if launcher {
        prepare().and_then(|_| crate::run::window::run(root, is_private, load_icon(icon_size())?))
    } else if let Some(show) = display {
        prepare().and_then(|_| crate::power_display::process::run(root, is_private, load_icon(icon_size())?, show))
    } else if let Some(args) = launched {
        prepare().and_then(|_| crate::workspaces::launcher::run(&args, &root, is_private, load_icon(icon_size())?))
    } else if let Some(args) = awake {
        prepare().and_then(|_| modules::awake_cli::run(&args, root, is_private))
    } else if let Some(files) = peeked {
        prepare().and_then(|_| crate::peek::run(files, root, is_private, load_icon(icon_size())?))
    } else if let Some(tool) = tool {
        prepare().and_then(|_| file_windows::run(tool, paths, root, is_private, load_icon(icon_size())?))
    } else if let Some(Window::Editor(e)) = window {
        prepare().and_then(|_| editors::run(e, paths.pop(), root, is_private, load_icon(icon_size())?))
    } else if let Some(which) = window {
        prepare().and_then(|_| settings_ui::run(which, root, is_private, load_icon(icon_size())?, host, page))
    } else {
        if let Some(old) = replaced {
            replace(old);
            // One that restarts from the settings comes back with them.
            open = page.is_some();
        }
        if !is_private {
            if !restarted && replaced.is_none() && elevates(&root, open) {
                return;
            }
            // PowerToys' own mutex: neither program starts while the other one runs.
            let mutex = unsafe { CreateMutexW(None, true, w!("Local\\PowerToys_Runner_MSI_InstanceMutex")) };
            if mutex.is_err() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                // Ours: its window is what was wanted.
                if let Ok(host) = unsafe { FindWindowW(sys::CLASS_HOST, None) } {
                    if open {
                        // One with other settings: its window would be about ours.
                        if install::program_of(host).is_some_and(|exe| crate::portable::of(&exe).as_deref() != portable()) {
                            return message(tr("Another copy of ToysRust is already running. Exit it from its tray icon first.", "Ya se está ejecutando otra copia de ToysRust. Ciérrala antes desde su icono de la bandeja."));
                        }
                        settings_ui::open(&root, false, host);
                    }
                    return;
                }
                return message(tr("PowerToys is already running. Exit it from its tray icon first.", "PowerToys ya se está ejecutando. Ciérralo antes desde su icono de la bandeja."));
            }
            // Held until the process ends.
            std::mem::forget(mutex);
        }
        start(root, is_private, open)
    };
    if let Err(e) = result {
        log_err("startup", Err::<(), _>(&e));
        message(&format!("ToysRust: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_click_opens_the_flyout_at_once_and_two_the_settings() {
        const TWO: [u32; 4] = [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, WM_LBUTTONUP];
        let mut click = Click::default();
        let mut does = |quick, up| TWO.map(|m| click.opens(m, presses(&Value::Null, quick), || up));
        assert_eq!(does(true, false), [Opens::Nothing, Opens::Panel, Opens::Settings, Opens::Nothing]);
        // The press that closes the flyout does not open it again.
        assert_eq!(does(true, true), [Opens::Nothing, Opens::Nothing, Opens::Settings, Opens::Nothing]);
        // Without the flyout, the settings are opened once.
        assert_eq!(does(false, false), [Opens::Nothing, Opens::Settings, Opens::Nothing, Opens::Nothing]);
    }

    #[test]
    fn awakes_icon_tells_whether_it_is_on() {
        let icon = |v| awake_icon(&Props(&serde_json::json!({ "properties": v })));
        let off = icon(serde_json::json!({})).unwrap();
        assert_eq!(off, (false, format!("Awake: {}", tr("Off (use the power plan)", "Desactivado (según el plan de energía)"))));
        let hour = icon(serde_json::json!({"mode": 2, "intervalHours": 1, "intervalMinutes": 0})).unwrap();
        assert_eq!(hour, (true, format!("Awake: {}", tr("Keep awake for 1 hour", "Mantener activo 1 hora"))));
        // Seven minutes are not in the menu, nor is a date.
        assert_eq!(icon(serde_json::json!({"mode": 2, "intervalMinutes": 7})), Some((true, "Awake".into())));
        assert_eq!(icon(serde_json::json!({"mode": 3})), Some((true, "Awake".into())));
        assert_eq!(icon(serde_json::json!({"mode": 1, "show_tray_icon": false})), None);
    }

    #[test]
    fn each_press_does_what_was_chosen() {
        let own = serde_json::json!({"tray_click": "menu", "tray_double_click": "nothing", "tray_middle_click": "panel"});
        let chosen = presses(&own, true);
        let mut click = Click::default();
        let all = [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP];
        assert_eq!(all.map(|m| click.opens(m, chosen, || false)), [Opens::Nothing, Opens::Menu, Opens::Nothing, Opens::Nothing, Opens::Nothing, Opens::Panel]);
        assert_eq!([WM_MBUTTONDOWN, WM_MBUTTONUP].map(|m| click.opens(m, chosen, || true)), [Opens::Nothing; 2]);
        // Anything else in the file is the default.
        assert_eq!(presses(&serde_json::json!({"tray_click": 2, "tray_middle_click": "x"}), true), [Opens::Panel, Opens::Settings, Opens::Nothing]);
    }
}
