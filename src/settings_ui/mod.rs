//! The settings window. It runs in a process of its own (`toysrust --settings`), so it costs nothing
//! while closed. It only edits PowerToys' files; the resident process picks the changes up.
mod accent_guide;
mod art;
pub(crate) mod assets;
pub(crate) mod autostart;
pub(crate) mod cards;
mod catalog;
mod cmdpal;
mod general;
mod home;
mod jump_preview;
mod light_switch;
mod mascot;
pub(crate) mod model;
mod module;
mod mwb;
mod oobe;
mod own;
mod pages;
mod paste_ai;
mod panel;
mod perf;
mod power_display;
pub(crate) mod run_plugins;
mod search;
mod shell;
mod special;
mod star;
mod tour;
#[cfg(test)]
pub(crate) mod tests;

use crate::modules::zoomit::config as zoomit;
use crate::{
    app::{self, log_err, tr},
    editors::{self, Editor},
    gdi::Canvas,
    modules::{ALL, ColorEditor, KeyboardEditor},
    settings::{Argb, Hotkey, Props, Store, is_enabled},
    sys,
    ui::{gfx::*, theme::{Mode, Theme}, widgets::*, window, *},
};
use cards::Col;
use general::Part;
use crate::lang::res;
use pages::{Field, Kind, Page as ModulePage, Shape};
use serde_json::{Value, json};
use std::path::PathBuf;
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::DataExchange::COPYDATASTRUCT,
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
    },
    core::*,
};

/// Mouse Highlighter's mode, as a property to show or hide rows by.
const HIGHLIGHT: &str = "@highlight";

/// Ours in the two languages, or PowerToys' text by the name of its resource.
fn t((en, es): pages::Text) -> &'static str {
    match (en, es) {
        ("", "") => "",
        (key, "") => catalog::own(crate::lang::res(key)),
        _ => tr(en, es),
    }
}

/// The settings files and what has been read from them.
pub struct Data {
    pub store: Store,
    general: Value,
    /// ToysRust's own options (see `prefs`).
    pub own: Value,
    docs: Vec<Value>,
    /// The plugins of PowerToys Run that others make.
    others: Vec<crate::run::community::Outside>,
    /// What group policies force on or off, by module.
    pub policies: Vec<Option<bool>>,
    pub error: Option<String>,
    /// A settings folder of its own, given in the command line.
    pub private: bool,
}

impl Data {
    pub fn new(root: PathBuf, private: bool) -> Self {
        let mut d = Self { store: Store { root }, general: Value::Null, own: Value::Null, docs: vec![Value::Null; ALL.len()], others: vec![], policies: crate::gpo::modules(), error: None, private };
        d.reload();
        d
    }
    /// A file that is being written keeps what was read before.
    pub fn reload(&mut self) {
        if let Ok(v) = Store::read(&self.store.general_path()) {
            self.general = v;
        }
        if let Ok(v) = Store::read(&crate::prefs::path(&self.store.root)) {
            self.own = v;
        }
        self.others = crate::run::community::found(&self.store.root);
        for (doc, info) in self.docs.iter_mut().zip(ALL) {
            if matches!(pages::of(info.key).map(|p| p.shape), Some(Shape::Registry)) {
                let config = zoomit::Config::load(&zoomit::key_path(self.private, &self.store.root));
                *doc = config.to_json();
                // Not in PowerToys' JSON: the page shows which face it is.
                doc["properties"]["Font"] = json!({ "value": config.font().0 });
                continue;
            }
            // Flat files are read as if their values were properties, like the others.
            let flat = match pages::of(info.key).map(|p| p.shape) {
                Some(Shape::Flat(file)) => Some(self.store.root.join(info.key).join(file)),
                _ => None,
            };
            if let Ok(v) = Store::read(&flat.clone().unwrap_or_else(|| self.store.module_path(info.key))) {
                *doc = if flat.is_some() { json!({ "properties": v }) } else { v };
            }
            if let Some(Shape::Split(file, _)) = pages::of(info.key).map(|p| p.shape)
                && let Ok(Value::Object(other)) = Store::read(&self.store.root.join(info.key).join(file))
            {
                if !doc["properties"].is_object() {
                    doc["properties"] = json!({});
                }
                doc["properties"].as_object_mut().unwrap().extend(other);
            }
        }
    }
    pub fn enabled(&self, i: usize) -> bool {
        self.policies[i].unwrap_or_else(|| is_enabled(&self.general, ALL[i].key, ALL[i].default_on))
    }
    fn done(&mut self, r: std::io::Result<()>) {
        self.error = r.as_ref().err().map(ToString::to_string);
        log_err("save settings", r);
        self.reload();
    }
    pub fn set_enabled(&mut self, i: usize, on: bool) {
        let r = self.store.set_enabled(ALL[i].key, on);
        self.done(r);
    }
    fn zoomit_font(&self) -> Vec<u8> {
        zoomit::Config::load(&zoomit::key_path(self.private, &self.store.root)).font_bytes()
    }
    fn save(&mut self, page: &ModulePage, key: &str, v: Value) {
        let wrap = match page.shape {
            Shape::Registry => {
                let registry = zoomit::key_path(self.private, &self.store.root);
                let mut config = zoomit::Config::load(&registry);
                config.apply(key, &v);
                let r = config.save(&registry).map_err(std::io::Error::other);
                crate::modules::zoomit::settings_changed(self.private);
                return self.done(r);
            }
            Shape::Bare => false,
            Shape::Wrapped => !v.is_object() && !key.contains('/'),
            Shape::AllWrapped => true,
            Shape::Split(file, keys) if keys.contains(&key) => {
                let r = Store::update(&self.store.root.join(page.key).join(file), |d| d[key] = json!({ "value": v }));
                return self.done(r);
            }
            Shape::Split(..) => !v.is_object(),
            Shape::Except(bare) => !bare.contains(&key),
            Shape::Flat(file) => {
                let r = Store::update(&self.store.root.join(page.key).join(file), |d| d[key] = v);
                return self.done(r);
            }
        };
        let r = Store::update(&self.store.module_path(page.key), |d| {
            if d.as_object().is_some_and(|o| o.is_empty()) {
                *d = json!({"properties": {}, "name": page.key, "version": page.version});
            }
            model::set(d, key, v, wrap);
        });
        self.done(r);
    }
    fn keys_of(&self, i: usize, f: &Field) -> Option<Hotkey> {
        match f.kind {
            Kind::Keys(default) => Some(Props(&self.docs[i]).hotkey(f.key, default)),
            // Its shortcut only counts while the action is shown.
            Kind::Action(shown) if Props(&self.docs[i]).bool(shown, false) => Some(Props(&self.docs[i]).hotkey(f.key, Default::default())),
            _ => None,
        }
    }
    fn visible(&self, i: usize, f: &Field) -> bool {
        let p = Props(&self.docs[i]);
        if f.word.is_some_and(|(key, default, want)| !p.str(key).unwrap_or(default).eq_ignore_ascii_case(want)) {
            return false;
        }
        f.when.is_none_or(|w| self.holds(i, w))
    }
    fn usable(&self, i: usize, f: &Field) -> bool {
        f.gray.is_none_or(|w| self.holds(i, w))
    }
    fn holds(&self, i: usize, (key, default, mask): pages::When) -> bool {
        let p = Props(&self.docs[i]);
        let v = if key == HIGHLIGHT {
            if p.bool("spotlight_mode", false) { 0 } else if p.bool("ripple_mode", true) { 2 } else { 1 }
        } else {
            let v = key.split('/').fold(&p.0["properties"], |v, k| &v[k]);
            let v = v.get("value").unwrap_or(v);
            v.as_i64().or_else(|| v.as_bool().map(i64::from)).unwrap_or(default)
        };
        (0..32).contains(&v) && mask >> v & 1 == 1
    }
    /// The shortcut a utility has in a setting, if it is set and counts.
    fn shortcut(&self, i: usize, field: &str) -> Option<Hotkey> {
        // Command Palette keeps its settings in its own folder, not in a page of fields.
        if ALL[i].key == "CmdPal" {
            return crate::cmdpal::settings::Config::load(&crate::cmdpal::settings::folder(&self.store.root, self.private)).hotkey.filter(|h| h.key != 0);
        }
        let f = pages::of(ALL[i].key)?.fields.iter().find(|f| f.key == field)?;
        self.visible(i, f).then(|| self.keys_of(i, f)).flatten().filter(|h| h.key != 0)
    }
    /// Another enabled module that already uses these keys.
    fn clash(&self, h: Hotkey, module: usize, key: &str) -> Option<String> {
        if h.key == 0 {
            return None;
        }
        (0..ALL.len()).filter(|i| self.enabled(*i) || *i == module).find_map(|i| {
            let fields = pages::of(ALL[i].key)?.fields;
            let hit = fields.iter().any(|f| (i, f.key) != (module, key) && self.visible(i, f) && self.keys_of(i, f) == Some(h));
            hit.then(|| catalog::name(i).to_string())
        })
    }
}

/// Which window shows by itself when the resident process starts, if one does (see `oobe::first_window`).
pub fn first_window(root: &std::path::Path) -> Option<Window> {
    oobe::first_window(root, env!("CARGO_PKG_VERSION"), !crate::gpo::no_news_after_updates())
}

/// A switch that is on, and how to flip it.
type Startup = (bool, fn(bool) -> std::io::Result<()>);

/// What the window shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Home,
    /// What is about ToysRust itself.
    General(Part),
    /// A utility, by its place in `ALL`.
    Module(usize),
    /// The mouse utilities, all together.
    Mouse,
    /// What the search box found.
    Search,
}

impl Page {
    /// The page another window asks for: "Home", the word of a page under General or the key of a utility.
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "Home" => Some(Self::Home),
            key if catalog::is_mouse(key) => Some(Self::Mouse),
            key => Part::ALL.into_iter().find(|p| p.word() == key).map(Self::General).or_else(|| ALL.iter().position(|m| m.key == key).map(Self::Module)),
        }
    }
}

pub struct Settings {
    pub data: Data,
    /// Window of the resident process.
    host: HWND,
    monitor: perf::Monitor,
    /// Whether Windows starts us, and how to change it. None for a private instance, and in tests.
    pub startup: Option<Startup>,
    pub host_page: general::State,
    pub page: Page,
    /// Groups of the navigation opened or closed by hand.
    groups: [Option<bool>; catalog::GROUPS.len()],
    /// The one of General, the same way.
    general_open: Option<bool>,
    search: search::Search,
    /// Module and field to scroll to when its page is shown.
    target: Option<(usize, &'static str)>,
    /// The appearance and look the theme in use was made for.
    mode: (Mode, (usize, u32, bool)),
    /// What "restore defaults" replaced on the page in view.
    undo: Option<(usize, own::Undo)>,
    /// Expanders opened or closed by hand.
    opened: std::collections::HashMap<(usize, &'static str), bool>,
    /// The dialog that is open.
    dialog: Option<special::Dialog>,
    /// A folder being chosen: (where it will arrive, module, property).
    picking: Option<(std::sync::mpsc::Receiver<PathBuf>, usize, &'static str)>,
    fonting: Option<std::sync::mpsc::Receiver<Vec<u8>>>,
    /// Text typed in a box and not saved yet: (module, field, text).
    pending: Option<(usize, &'static Field, String)>,
    mwb: mwb::Form,
    run: run_plugins::State,
    ai: paste_ai::State,
    /// The tour, while it is being taken.
    tour: Option<tour::Tour>,
    /// The card that asks for a star is in view.
    star: bool,
}

impl Settings {
    pub fn new(data: Data, host: HWND) -> Self {
        let mode = (general::mode_of(&data.general), crate::prefs::look_of(&data.own));
        Self { data, host, monitor: Default::default(), startup: None, host_page: Default::default(), page: Page::Home, groups: Default::default(), general_open: None, search: Default::default(), target: None, mode, undo: None, opened: Default::default(), dialog: None, picking: None, fonting: None, pending: None, mwb: Default::default(), run: Default::default(), ai: Default::default(), tour: None, star: false }
    }
    fn flush(&mut self) {
        self.flush_apps();
        self.ai.save_key();
        if let Some((i, f, text)) = self.pending.take()
            && let Some(page) = pages::of(ALL[i].key)
        {
            // Line breaks as PowerToys' text boxes write them.
            let v = match f.kind {
                Kind::List => json!(text.split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>()),
                Kind::Apps => json!(text.replace('\n', "\r")),
                _ => json!(text),
            };
            self.data.save(page, f.key, v);
        }
    }
    fn go(&mut self, ui: &mut Ui, page: Page) {
        self.flush();
        (self.page, self.target, self.undo) = (page, None, None);
        // Looked at again each time their page is opened.
        (self.host_page.privacy.counts, self.host_page.diagnostics.found) = (None, None);
        self.visited(page);
        ui.scroll_to(id_of(1, "page"), 0.);
    }

    fn error(&self, ui: &mut Ui, c: &mut Col) {
        if let Some(e) = &self.data.error {
            let text = format!("{} {e}", tr("The change could not be saved:", "No se pudo guardar el cambio:"));
            c.y += ui.info(c.x, c.y, c.w, Tone::Bad, &text) + 8.;
        }
    }

    fn heading(&self) -> &'static str {
        match self.page {
            Page::Home => res("DashboardTitle.Text"),
            Page::General(part) => part.title(),
            Page::Module(i) => catalog::name(i),
            Page::Mouse => res("MouseUtils.ModuleTitle"),
            Page::Search => res("SearchResults_Title.ModuleTitle"),
        }
    }
}

impl View for Settings {
    fn view(&mut self, ui: &mut Ui) {
        let mode = (general::mode_of(&self.data.general), crate::prefs::look_of(&self.data.own));
        if mode != self.mode {
            (self.mode, ui.th) = (mode, Theme::load(mode.0));
            ui.motion = crate::comp::animations();
        }
        self.picked();
        self.prepare_tour(ui);
        let (w, h) = ui.size;
        let narrow = w < shell::NARROW;
        let side = if narrow { 0. } else { shell::PANE };
        if !narrow {
            self.navigation(ui, rect(0., window::CAPTION, side, h - window::CAPTION - 4.));
        }
        let title = self.heading();
        ui.label = Default::default();
        let area = rect(side, window::CAPTION + 56., w - side, h - window::CAPTION - 56.);
        let cw = (area.w - 40.).min(1000.);
        let x = area.x + (area.w - cw) / 2.;
        let new = matches!(self.page, Page::Module(i) if catalog::is_new(ALL[i].key));
        cards::title(ui, title, Style { size: 28., ..TITLE }, x, window::CAPTION + 26., cw, new);
        // Pages keep their own state, such as which popups are open.
        ui.scroll_area(id_of(1, "page"), area, |ui, top| {
            let mut c = Col { x, y: top + 4., w: cw, inside: false };
            match self.page {
                Page::Home => self.home(ui, &mut c),
                Page::General(part) => self.general(ui, &mut c, part),
                Page::Module(i) => self.module(ui, &mut c, top, i),
                Page::Mouse => self.mouse(ui, &mut c, top),
                Page::Search => self.results(ui, &mut c),
            }
            c.y + 24.
        });
        self.star_card(ui);
        self.title_bar(ui, narrow);
        ui.caption_buttons();
        self.show_tour(ui, side, (x, cw));
    }

    fn notice(&mut self, ui: &mut Ui, n: Notice) {
        match n {
            Notice::Closing | Notice::Active(false) => self.flush(),
            Notice::Signal | Notice::Active(true) => {
                self.data.reload();
                self.host_page.backup.picked();
                self.picked();
            }
            Notice::SystemColors => ui.th = Theme::load(self.mode.0),
            Notice::Message(page) => {
                if let Some(page) = Page::named(&page) {
                    self.go(ui, page);
                }
            }
            Notice::Moved | Notice::Placed | Notice::FullScreen(_) => {}
        }
    }
}

/// Which window this process shows.
#[derive(Clone, Copy)]
pub enum Window {
    Settings,
    /// The settings, with the tour of the first time.
    Tour,
    /// The editor of Keyboard Manager.
    Keyboard,
    /// The editor of Color Picker.
    Colors,
    /// Advanced Paste's list of actions.
    Paste,
    /// Next to this rectangle of the tray icon.
    Panel(RECT),
    /// FancyZones' layout editor.
    Zones,
    /// "Welcome to PowerToys".
    Oobe,
    /// "What's new".
    WhatsNew,
    /// Quick Accent's character reference guide.
    AccentGuide,
    /// One of the windows in `editors`, which run on their own.
    Editor(Editor),
}

fn class_of(which: Window, private: bool) -> PCWSTR {
    match (which, private) {
        (Window::Keyboard, false) => w!("ToysRust.Keyboard"),
        (Window::Keyboard, true) => w!("ToysRust.Keyboard-private"),
        (Window::Colors, false) => w!("ToysRust.Colors"),
        (Window::Colors, true) => w!("ToysRust.Colors-private"),
        (Window::Paste, false) => w!("ToysRust.AdvancedPaste"),
        (Window::Paste, true) => w!("ToysRust.AdvancedPaste-private"),
        (Window::Settings | Window::Tour, false) => w!("ToysRust.Settings"),
        (Window::Settings | Window::Tour, true) => w!("ToysRust.Settings-private"),
        (Window::Panel(_), false) => w!("ToysRust.Panel"),
        (Window::Panel(_), true) => w!("ToysRust.Panel-private"),
        (Window::Zones, false) => w!("ToysRust.ZonesEditor"),
        (Window::Zones, true) => w!("ToysRust.ZonesEditor-private"),
        (Window::Oobe, false) => w!("ToysRust.Oobe"),
        (Window::Oobe, true) => w!("ToysRust.Oobe-private"),
        (Window::WhatsNew, false) => w!("ToysRust.WhatsNew"),
        (Window::WhatsNew, true) => w!("ToysRust.WhatsNew-private"),
        (Window::AccentGuide, false) => w!("ToysRust.AccentGuide"),
        (Window::AccentGuide, true) => w!("ToysRust.AccentGuide-private"),
        (Window::Editor(e), p) => e.class(p),
    }
}

/// Starts a window process of ours, telling it where the resident one and a private folder are.
fn launch(arg: &[&str], root: &std::path::Path, private: bool, host: HWND) {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut c = std::process::Command::new(exe);
    c.args(arg).args(["--host", &(host.0 as usize).to_string()]);
    if private {
        c.arg("--settings-dir").arg(root);
    }
    // The resident process, told by an event, has had no input: without its own it cannot hand over the foreground.
    sys::empty_input();
    match c.spawn() {
        // Lets the new window come to the front.
        Ok(child) => drop(unsafe { AllowSetForegroundWindow(child.id()) }),
        Err(e) => log_err("open a window", Err(e)),
    }
}

/// Shows the settings, or brings them to the front if they are already open.
pub fn open(root: &std::path::Path, private: bool, host: HWND) {
    open_window(Window::Settings, root, private, host);
}

/// Shows one of our windows, or brings it to the front if it is already open.
pub fn open_window(which: Window, root: &std::path::Path, private: bool, host: HWND) {
    if let Window::Editor(e) = which {
        return editors::open(e, root, private, None);
    }
    if let Ok(w) = unsafe { FindWindowW(class_of(which, private), None) } {
        if let Window::Paste = which {
            let _ = unsafe { PostMessageW(Some(w), crate::ui::window::COME, WPARAM(0), LPARAM(0)) };
        } else {
            crate::win::activate(w);
        }
    } else {
        launch(&[argument(which)], root, private, host);
    }
}

/// The settings on the page of this name (see `Page::named`), already open or not.
pub fn open_page(root: &std::path::Path, private: bool, host: HWND, page: &str) {
    let Ok(w) = (unsafe { FindWindowW(class_of(Window::Settings, private), None) }) else {
        return launch(&["--settings", "--page", page], root, private, host);
    };
    let data = COPYDATASTRUCT { dwData: 0, cbData: page.len() as u32, lpData: page.as_ptr() as *mut _ };
    unsafe { SendMessageW(w, WM_COPYDATA, None, Some(LPARAM(&data as *const _ as isize))) };
    open_window(Window::Settings, root, private, host);
}

/// Command line that opens it; see `app::run`.
fn argument(which: Window) -> &'static str {
    match which {
        Window::Keyboard => "--keyboard-editor",
        Window::Colors => "--color-editor",
        Window::Paste => "--advanced-paste",
        Window::Zones => "--zones",
        Window::Tour => "--tour",
        Window::Oobe => "--oobe",
        Window::WhatsNew => "--whats-new",
        Window::AccentGuide => "--accent-guide",
        _ => "--settings",
    }
}

/// Opens FancyZones' layout editor, or closes it if it is open, as PowerToys' shortcut does.
pub fn toggle_zones(root: &std::path::Path, private: bool, host: HWND) {
    match unsafe { FindWindowW(class_of(Window::Zones, private), None) } {
        Ok(w) => _ = unsafe { PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0)) },
        Err(_) => launch(&["--zones"], root, private, host),
    }
}

/// Whether the panel is up, or on its way out.
pub fn panel_open(private: bool) -> bool {
    unsafe { FindWindowW(class_of(Window::Panel(RECT::default()), private), None) }.is_ok()
}

/// Shows the panel next to the tray icon. If it was just dismissed by this very click, it stays so.
pub fn open_panel(root: &std::path::Path, private: bool, host: HWND, icon: RECT) {
    if unsafe { FindWindowW(class_of(Window::Panel(icon), private), None) }.is_err() {
        let at = format!("{},{},{},{}", icon.left, icon.top, icon.right, icon.bottom);
        launch(&["--panel", &at], root, private, host);
    }
}

fn changed(h: HANDLE) {
    let _ = unsafe { FindNextChangeNotification(h) };
}

/// Entry point of the settings process. `root` is the folder of PowerToys' settings.
pub fn run(which: Window, root: PathBuf, private: bool, icon: HICON, host: HWND, page: Option<String>) -> Result<()> {
    if let Window::Paste = which {
        return crate::modules::advanced_paste::show(&root, icon, class_of(which, private));
    }
    let dir = sys::wide(&root.to_string_lossy());
    let watch = unsafe { FindFirstChangeNotificationW(PCWSTR(dir.as_ptr()), true, FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME) }.ok();
    let options = window::Options {
        class: class_of(which, private),
        title: tr("ToysRust settings", "Ajustes de ToysRust").into(),
        size: (1200., 800.),
        min: (480., 480.),
        icon,
        flyout: None::<RECT>,
        hidden: false,
        signal: watch,
        on_signal: changed,
    };
    let zones = matches!(which, Window::Zones).then(|| crate::modules::fancy_zones::editor::Editor::new(&root));
    let data = Data::new(root, private);
    let mode = if let Window::Settings | Window::Tour = which { general::mode_of(&data.general) } else { Mode::System };
    let (options, view): (_, Box<dyn View>) = match which {
        Window::Settings | Window::Tour => {
            let mut view = Settings::new(data, host);
            view.startup = (!private).then(|| (autostart::enabled(), autostart::set as fn(bool) -> _));
            let first = general::opening(&view.data.own).map(str::to_string);
            view.page = page.or(first).and_then(|p| Page::named(&p)).unwrap_or(view.page);
            if let Window::Tour = which {
                view.start_tour();
            } else {
                view.remind_star(general::now_seconds());
            }
            (options, Box::new(view))
        }
        Window::Oobe => {
            let options = window::Options { title: catalog::own(res("OobeWindow_Title")).into(), size: (1100., 700.), ..options };
            (options, Box::new(oobe::Welcome::new(data, host)))
        }
        Window::WhatsNew => {
            let options = window::Options { title: catalog::own(res("ScoobeWindow_Title")).into(), size: (1100., 700.), ..options };
            (options, Box::new(oobe::News::new(data, host)))
        }
        Window::AccentGuide => {
            let options = window::Options { title: res("QuickAccent_ReferenceGuide_WindowTitle").into(), size: (640., 760.), min: (480., 500.), ..options };
            (options, Box::new(accent_guide::Guide::new(data.store.root)))
        }
        Window::Keyboard => {
            let options = window::Options { title: "Keyboard Manager".into(), size: (900., 680.), min: (600., 420.), ..options };
            (options, Box::new(KeyboardEditor::new(data.store.root, private)))
        }
        Window::Colors => {
            let options = window::Options { title: "Color Picker".into(), size: (720., 700.), min: (480., 420.), ..options };
            (options, Box::new(ColorEditor::new(data.store.root, private, host)))
        }
        Window::Paste => unreachable!("shown above"),
        Window::Panel(at) => (window::Options { size: panel::size(&data, false), min: (0., 0.), flyout: Some(at), ..options }, Box::new(panel::Panel::new(data, host))),
        Window::Editor(e) => return editors::run(e, None, data.store.root, private, icon),
        Window::Zones => {
            use crate::modules::fancy_zones::editor::{MIN_SIZE, SIZE};
            let title = tr("FancyZones layouts", "Diseños de FancyZones").into();
            (window::Options { title, size: SIZE, min: MIN_SIZE, ..options }, Box::new(zones.unwrap()))
        }
    };
    window::run(options, Theme::load(mode), view)
}

/// Our icon, `size` wide.
pub fn logo(ui: &mut Ui, size: f32, cx: f32, cy: f32) {
    // Enough for the large one of the welcome window at 300%; Direct2D scales it down well.
    const PIXELS: i32 = 256;
    thread_local!(static LOGO: std::cell::OnceCell<Option<Image>> = const { std::cell::OnceCell::new() });
    let image = LOGO.with(|l| {
        l.get_or_init(|| {
            let icon = app::load_icon(PIXELS).ok()?;
            let canvas = Canvas::new(PIXELS, PIXELS).ok()?;
            let drawn = unsafe { DrawIconEx(canvas.dc, 0, 0, icon, PIXELS, PIXELS, 0, None, DI_NORMAL) };
            let _ = unsafe { DestroyIcon(icon) };
            drawn.ok()?;
            Some(Image { size: (PIXELS as u32, PIXELS as u32), pixels: std::rc::Rc::new(canvas.pixels().to_vec()) })
        })
        .clone()
    });
    if let Some(image) = image {
        ui.image(rect(cx - size / 2., cy - size / 2., size, size), &image);
    }
}
