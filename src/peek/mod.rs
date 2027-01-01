//! Peek's window: previews the file selected in Explorer. It runs in a process of its own
//! (`toysrust --peek @WINDOW` or `--peek FILES`), which ends when the window is closed.
mod content;
mod database;
mod draw;
pub mod highlight;
pub(crate) mod host;
pub mod kind;
mod load;
pub mod markdown;
mod page;
mod raster;
mod shell;
mod web;
#[cfg(test)]
mod tests;

use crate::{
    app::{log_err, tr},
    file_windows::{Mail, check, mailbox},
    settings::{Props, Store},
    sys,
    ui::{gfx::*, theme::{Mode, Theme}, widgets::Kind as Button, window, *},
};
use content::{Code, Document, Look, Shown};
use draw::Picture;
use host::{Host, Player};
use serde_json::json;
use std::{cell::{Cell, RefCell}, path::{Path, PathBuf}, rc::Rc, sync::{Arc, atomic::{AtomicU64, Ordering}, mpsc}};
use windows::{
    Win32::{Foundation::*, Graphics::Gdi::*, UI::Input::KeyboardAndMouse::*, UI::Shell::*, UI::WindowsAndMessaging::*},
    core::*,
};

/// Smallest size it takes by itself, and share of the screen it never passes.
const SMALLEST: (f32, f32) = (500., 500.);
const SHARE: f32 = 0.8;
/// Between two moves of the arrows.
const THROTTLE: f64 = 100.;

pub fn class(private: bool) -> PCWSTR {
    if private { w!("ToysRust.Peek-private") } else { w!("ToysRust.Peek") }
}

struct Settings {
    always_on_top: bool,
    taskbar_icon: bool,
    close_on_focus_loss: bool,
    confirm_delete: bool,
    tooltip: bool,
    wrap: bool,
    font: f32,
    limits: load::Limits,
}

impl Settings {
    fn load(root: &Path) -> Settings {
        let doc = Store::read(&root.join("Peek").join("settings.json")).unwrap_or_default();
        let preview = json!({ "properties": Store::read(&root.join("Peek").join("preview-settings.json")).unwrap_or_default() });
        let (p, v) = (Props(&doc), Props(&preview));
        Settings {
            always_on_top: p.bool("AlwaysOnTop", false),
            taskbar_icon: p.bool("ShowTaskbarIcon", true),
            close_on_focus_loss: p.bool("CloseAfterLosingFocus", false),
            confirm_delete: p.bool("ConfirmFileDelete", true),
            tooltip: p.bool("ShowFilePreviewTooltip", true),
            wrap: v.bool("SourceCodeWrapText", false),
            font: v.int("SourceCodeFontSize", 14, 6..=72) as f32,
            limits: load::Limits { text_bytes: v.int("SourceCodeMaxFileSize", 10240, 1..=102400) as u64 * 1024, format_json: v.bool("SourceCodeTryFormat", false), web: false, wrap: v.bool("SourceCodeWrapText", false), font: v.int("SourceCodeFontSize", 14, 6..=72) as f32 },
        }
    }
}

/// The files that can be walked through: the selection or folder of Explorer, or the command line.
enum Items {
    Shell(IShellItemArray),
    List(Vec<IShellItem>),
}

impl Items {
    fn len(&self) -> usize {
        match self {
            Items::Shell(a) => unsafe { a.GetCount() }.unwrap_or(0) as usize,
            Items::List(v) => v.len(),
        }
    }
    fn get(&self, i: usize) -> Option<IShellItem> {
        match self {
            Items::Shell(a) => unsafe { a.GetItemAt(i as u32) }.ok(),
            Items::List(v) => v.get(i).cloned(),
        }
    }
}

/// What a window has selected, if it is a folder window or the desktop.
struct Source {
    folder: Option<shell::Folder>,
    items: Items,
    /// Position in `items` of the first one shown.
    start: usize,
}

impl Source {
    fn of(window: HWND) -> Option<Source> {
        let folder = shell::Folder::of(window)?;
        let (items, start) = folder.selection()?;
        Some(Source { folder: Some(folder), items: Items::Shell(items), start })
    }
}

struct Current {
    item: IShellItem,
    path: Option<PathBuf>,
    name: String,
    app: Option<String>,
}

/// Video, preview handler or audio of the file being shown. Creating and destroying them sends
/// messages, so it is done between paints.
#[derive(Default)]
struct Media {
    host: Option<Host>,
    audio: Option<Player>,
    of: u64,
    failed: bool,
}

struct Peek {
    root: PathBuf,
    private: bool,
    settings: Settings,
    source: Source,
    /// Position among the items counted from the first one shown.
    at: usize,
    gone: Vec<bool>,
    forwards: bool,
    current: Option<Current>,
    details: load::Details,
    folder_size: Option<(u64, u64, u64, bool)>,
    shown: Shown,
    look: Look,
    latest: Arc<AtomicU64>,
    mail: Mail<(u64, load::Found)>,
    inbox: mpsc::Receiver<(u64, load::Found)>,
    media: Rc<RefCell<Media>>,
    /// Which file `media` should be for.
    wanted: Rc<Cell<u64>>,
    navigated: f64,
    pinned: bool,
    /// When to look whether the focus really left.
    leaving: Option<f64>,
    error: String,
    dont_ask: bool,
    started: bool,
    /// The window resizes itself to what it shows. Not in tests, where it stays off screen.
    frames: bool,
    /// The size was already chosen for this file.
    sized: bool,
    /// The window it was opened from, whose monitor it goes to.
    from: HWND,
    /// Activated again from this window; looked at in the next pass, because while the message that
    /// says so is being handled Windows does not let us ask Explorer anything.
    again: Option<HWND>,
}

fn work_area(window: HWND) -> RECT {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut mi) };
    mi.rcWork
}

fn move_to(hwnd: HWND, r: RECT) {
    let _ = unsafe { SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE) };
}

impl Peek {
    fn new(source: Source, root: PathBuf, private: bool, mail: Mail<(u64, load::Found)>, inbox: mpsc::Receiver<(u64, load::Found)>) -> Peek {
        let settings = Settings::load(&root);
        let gone = vec![false; source.items.len()];
        Peek {
            root, private, settings, source, at: 0, gone, forwards: true, current: None, details: Default::default(), folder_size: None,
            shown: Shown::Loading, look: Default::default(), latest: Default::default(), mail, inbox, media: Default::default(), wanted: Default::default(),
            navigated: 0., pinned: false, leaving: None, error: String::new(), dont_ask: false, started: false, frames: true, sized: false, from: HWND::default(), again: None,
        }
    }

    fn id(&self) -> u64 {
        self.latest.load(Ordering::Relaxed)
    }

    fn job(&self) -> load::Job {
        load::Job { mail: self.mail.clone(), latest: self.latest.clone(), id: self.id() }
    }

    /// Starts showing the item at `self.at`.
    fn open_current(&mut self, ui: &mut Ui) {
        let id = self.latest.fetch_add(1, Ordering::Relaxed) + 1;
        self.wanted.set(id);
        (self.shown, self.details, self.folder_size, self.sized) = (Shown::Loading, Default::default(), None, false);
        self.look = Look { zoom: 1., ..Default::default() };
        self.error.clear();
        self.drop_media(ui);
        let index = (self.source.start + self.at) % self.gone.len().max(1);
        self.current = self.source.items.get(index).map(|item| {
            let (path, name) = (shell::path_of(&item), shell::file_name(&item));
            let app = path.as_ref().filter(|p| p.is_file()).and_then(|_| shell::default_app(&kind::extension(&name)));
            Current { item, path, name, app }
        });
        let Some(current) = &self.current else { return };
        let (job, path, label, limits) = (self.job(), current.path.clone(), current.name.clone(), self.settings.limits);
        let parsing = path.is_none().then(|| shell::parsing_name(&current.item)).flatten();
        std::thread::spawn(move || load::load(job, path, parsing, label, limits));
    }

    fn drop_media(&self, ui: &mut Ui) {
        let media = self.media.clone();
        ui.after.push(Box::new(move || {
            // Taken out first: closing them sends messages that paint again.
            let old = media.try_borrow_mut().map(|mut m| (m.host.take(), m.audio.take()));
            drop(old);
        }));
    }

    fn receive(&mut self, ui: &mut Ui) {
        while let Ok((id, found)) = self.inbox.try_recv() {
            if id != self.id() {
                continue;
            }
            match found {
                load::Found::Details(d) => self.details = d,
                load::Found::FolderSize(bytes, files, folders, done) => self.folder_size = Some((bytes, files, folders, done)),
                load::Found::Page(i, pixels) => {
                    if let Shown::Pdf { pages, .. } = &mut self.shown
                        && let Some(page) = pages.get_mut(&i)
                        && let Some(pixels) = pixels
                    {
                        page.1 = Some(Picture::new(pixels));
                    }
                }
                load::Found::Content(c) => {
                    let name = self.current.as_ref().map_or(String::new(), |c| c.name.clone());
                    self.shown = match c {
                        load::Content::Card { icon, note, used } => Shown::Card { icon: icon.map(Picture::new), note, used },
                        load::Content::Web { url, folder } => Shown::Web { url, folder },
                        load::Content::Image { frames, size } => Shown::Image { frames: frames.into_iter().map(|(p, d)| (Picture::new(p), d)).collect(), size, at: 0, next: 0. },
                        load::Content::Svg { data, size } => Shown::Svg { data: Rc::new(data), size },
                        load::Content::Text(lines) => Shown::Code(Code::new(lines, &name)),
                        load::Content::Markdown(blocks) => Shown::Markdown(Document::new(blocks)),
                        load::Content::Pdf { document, pages } => Shown::Pdf { document, sizes: pages, pages: Default::default() },
                        load::Content::Audio { cover, tags } => Shown::Audio { cover: cover.map(Picture::new), tags },
                        load::Content::Video => Shown::Video,
                        load::Content::Archive { entries, all } => Shown::Archive { entries, all },
                        load::Content::Handler(clsid) => Shown::Handler(clsid),
                    };
                    self.fit_window(ui);
                }
            }
        }
    }

    /// Unless it is pinned, gives the window the size that suits what it shows, keeping its centre.
    fn fit_window(&mut self, ui: &mut Ui) {
        if !self.frames || self.pinned || ui.maximized {
            return;
        }
        let (hwnd, from, scale) = (sys::host(), self.from, ui.scale);
        let work = work_area(if self.sized || from.is_invalid() { hwnd } else { from });
        let max = ((work.right - work.left) as f32 * SHARE / scale, (work.bottom - work.top) as f32 * SHARE / scale);
        let room = (max.0, max.1 - window::CAPTION);
        let size = match &self.shown {
            Shown::Image { size, .. } => kind::fit((size.0 as f32 / scale, size.1 as f32 / scale), room),
            Shown::Svg { size, .. } => kind::fit(*size, room),
            Shown::Pdf { sizes, .. } => sizes.first().map_or(SMALLEST, |s| kind::fit((s.0 * 1.5 + 32., room.1), room)),
            Shown::Video => (room.0 * 0.75, room.1 * 0.75),
            Shown::Code(_) | Shown::Markdown(_) | Shown::Handler(_) | Shown::Web { .. } => (room.0.min(1000.), room.1),
            _ => SMALLEST,
        };
        let w = (size.0.max(SMALLEST.0) * scale) as i32;
        let h = ((size.1 + window::CAPTION).max(SMALLEST.1) * scale) as i32;
        let (w, h) = (w.min(work.right - work.left), h.min(work.bottom - work.top));
        let mut now = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut now) };
        let centre = if self.sized { ((now.left + now.right) / 2, (now.top + now.bottom) / 2) } else { ((work.left + work.right) / 2, (work.top + work.bottom) / 2) };
        let x = (centre.0 - w / 2).clamp(work.left, work.right - w);
        let y = (centre.1 - h / 2).clamp(work.top, work.bottom - h);
        self.sized = true;
        ui.after.push(Box::new(move || move_to(hwnd, RECT { left: x, top: y, right: x + w, bottom: y + h })));
    }

    fn state_file(&self) -> PathBuf {
        self.root.join("Peek").join("toysrust-window.json")
    }

    /// Place and size stay between files and, saved here, between runs.
    fn save_pin(&self) {
        let file = self.state_file();
        if !self.pinned {
            let _ = std::fs::remove_file(file);
            return;
        }
        let mut r = RECT::default();
        let _ = unsafe { GetWindowRect(sys::host(), &mut r) };
        log_err("save the pinned place", Store::write(&file, &json!({ "rect": [r.left, r.top, r.right, r.bottom] })));
    }

    fn start(&mut self, ui: &mut Ui) {
        self.started = true;
        // Its window is not made off screen, so tests keep our own views.
        self.settings.limits.web = self.frames && web::runtime().is_some();
        if self.frames {
            let saved = Store::read(&self.state_file()).ok().and_then(|v| {
                let n = |i: usize| v["rect"][i].as_i64().map(|n| n as i32);
                Some(RECT { left: n(0)?, top: n(1)?, right: n(2)?, bottom: n(3)? })
            });
            // A monitor that is gone would leave it out of reach.
            let saved = saved.filter(|r| !unsafe { MonitorFromRect(r, MONITOR_DEFAULTTONULL) }.is_invalid());
            self.pinned = saved.is_some();
            let (top, icon, hwnd) = (self.settings.always_on_top, self.settings.taskbar_icon, sys::host());
            ui.after.push(Box::new(move || unsafe {
                if !icon {
                    SetWindowLongPtrW(hwnd, GWL_EXSTYLE, GetWindowLongPtrW(hwnd, GWL_EXSTYLE) | WS_EX_TOOLWINDOW.0 as isize);
                }
                if top {
                    let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
                if let Some(r) = saved {
                    move_to(hwnd, r);
                }
            }));
        }
        self.open_current(ui);
    }

    fn go(&mut self, ui: &mut Ui, steps: isize) {
        if ui.now - self.navigated < THROTTLE {
            return;
        }
        self.navigated = ui.now;
        self.forwards = steps > 0;
        let Some(to) = kind::step(self.at, steps, &self.gone) else { return ui.close = true };
        if to == self.at && !self.gone[self.at] {
            return;
        }
        self.at = to;
        self.open_current(ui);
        // Explorer follows, so that closing Peek leaves the last file seen selected.
        if let (Some(folder), Some(current)) = (&self.source.folder, &self.current) {
            folder.select(&current.item);
        }
    }

    fn launch(&self) {
        if let Some(path) = self.current.as_ref().and_then(|c| c.path.as_deref()) {
            let ask = path.is_file() && self.current.as_ref().is_some_and(|c| c.app.is_none());
            shell::open(path, ask);
        }
    }

    fn delete(&mut self, ui: &mut Ui) {
        let Some(path) = self.current.as_ref().and_then(|c| c.path.clone()) else { return };
        // Whatever holds the file open lets it go first.
        self.latest.fetch_add(1, Ordering::Relaxed);
        let old = self.media.try_borrow_mut().map(|mut m| (m.host.take(), m.audio.take()));
        drop(old);
        match shell::delete(&path, sys::host()) {
            Ok(()) => {
                self.gone[self.at] = true;
                self.navigated = 0.;
                self.go(ui, if self.forwards { 1 } else { -1 });
            }
            Err(message) => {
                self.open_current(ui);
                self.error = message;
            }
        }
    }

    fn ask_delete(&mut self, ui: &mut Ui) {
        if self.current.as_ref().and_then(|c| c.path.as_deref()).is_none_or(|p| !p.exists()) {
            return;
        }
        if self.settings.confirm_delete {
            self.dont_ask = false;
            ui.open(id_of(9, "delete"), false);
        } else {
            self.delete(ui);
        }
    }

    fn confirm(&mut self, ui: &mut Ui) {
        let owner = id_of(9, "delete");
        let name = self.current.as_ref().map_or(String::new(), |c| c.name.clone());
        let buttons = [(tr("Delete", "Eliminar"), Button::Accent, true), (tr("Cancel", "Cancelar"), Button::Standard, true)];
        let mut dont_ask = self.dont_ask;
        let chosen = ui.dialog(owner, tr("Delete file?", "¿Eliminar el archivo?"), 420., 64., &buttons, |ui, r| {
            ui.say(&name, BODY, r.x, r.y + 12., r.w, ui.th.ink);
            if check(ui, id_of(9, "again"), r.x, r.y + 44., tr("Don't ask again", "No volver a preguntar"), dont_ask, true) {
                dont_ask = !dont_ask;
            }
        });
        self.dont_ask = dont_ask;
        if chosen == Some(0) {
            if dont_ask {
                self.settings.confirm_delete = false;
                let file = self.root.join("Peek").join("settings.json");
                log_err("save settings", Store::update(&file, |d| d["properties"]["ConfirmFileDelete"] = json!({ "value": false })));
            }
            self.delete(ui);
        }
    }

    fn keys(&mut self, ui: &mut Ui) {
        let Some(Ev::Key { vk, mods }) = ui.event else { return };
        if ui.any_popup() {
            return;
        }
        let vk = VIRTUAL_KEY(vk);
        let row = |me: &Peek| me.source.folder.as_ref().map_or(1, shell::Folder::columns) as isize;
        match vk {
            VK_LEFT if !mods.ctrl && !mods.shift => self.go(ui, -1),
            VK_RIGHT if !mods.ctrl && !mods.shift => self.go(ui, 1),
            VK_UP if mods == Mods::default() => {
                let steps = row(self);
                self.go(ui, -steps);
            }
            VK_DOWN if mods == Mods::default() => {
                let steps = row(self);
                self.go(ui, steps);
            }
            VK_ESCAPE if mods == Mods::default() => ui.close = true,
            VK_W if mods.ctrl && !mods.alt => ui.close = true,
            VK_RETURN if mods == Mods::default() => self.launch(),
            VK_DELETE if mods == Mods::default() => self.ask_delete(ui),
            VK_SPACE if mods == Mods::default() => match &self.media.try_borrow() {
                Ok(m) if m.audio.is_some() || m.host.as_ref().is_some_and(|h| h.video.is_some()) => m.audio.as_ref().or_else(|| m.host.as_ref()?.video.as_ref()).into_iter().for_each(Player::toggle),
                _ => ui.close = true,
            },
            _ => return,
        }
        ui.take_key();
    }

    fn title_bar(&mut self, ui: &mut Ui) {
        let cy = window::CAPTION / 2.;
        let mut right = ui.size.0 - 3. * 46. - 8.;
        let pin = id_of(8, "pin");
        right -= 32.;
        let label = if self.pinned { tr("Unpin", "Desanclar") } else { tr("Keep this size and position", "Fijar este tamaño y posición") };
        ui.label = (label.into(), String::new());
        if ui.button(pin, rect(right, cy - 16., 32., 32.), "", Some(if self.pinned { '\u{E77A}' } else { '\u{E718}' }), Button::Subtle, true) {
            self.pinned = !self.pinned;
            if self.frames {
                self.save_pin();
            }
        }
        ui.label = Default::default();
        ui.tip(pin, label);
        let current = self.current.as_ref();
        if let Some(c) = current.filter(|c| c.path.as_ref().is_some_and(|p| p.is_file())) {
            let text = match &c.app {
                Some(app) => format!("{} {app}", tr("Open with", "Abrir con")),
                None => tr("Open with…", "Abrir con…").to_string(),
            };
            let w = ui.button_width(&text, None).min(ui.size.0 * 0.35);
            right -= w + 8.;
            let open = id_of(8, "open");
            if ui.button(open, rect(right, cy - 16., w, 32.), &text, None, Button::Standard, true) {
                self.launch();
            }
            ui.tip(open, "Enter");
        }
        let mut x = 16.;
        let left = self.gone.iter().filter(|g| !**g).count();
        if left > 1 {
            let position = self.gone[..self.at].iter().filter(|g| !**g).count() + 1;
            x += ui.say(&format!("{position}/{left}"), CAPTION, x, cy, 90., ui.th.ink2) + 10.;
        }
        let name = self.current.as_ref().map_or("Peek", |c| &c.name);
        ui.say(name, STRONG, x, cy, (right - x - 12.).max(0.), ui.th.ink);
        ui.caption_buttons();
    }

    /// The name and what is known about the file, one thing per line.
    fn card(&self) -> Vec<String> {
        let Some(c) = &self.current else { return vec![] };
        let d = &self.details;
        let mut lines = vec![c.name.clone()];
        let mut add = |label: &str, value: &str| {
            if !value.is_empty() {
                lines.push(format!("{label}: {value}"));
            }
        };
        add(tr("Type", "Tipo"), &d.kind);
        add(tr("Modified", "Modificado"), &d.modified);
        add(tr("Created", "Creado"), &d.created);
        if let Shown::Image { size, .. } = &self.shown {
            add(tr("Dimensions", "Dimensiones"), &format!("{} × {}", size.0, size.1));
        }
        if let Some(size) = d.size {
            add(tr("Size", "Tamaño"), &kind::size_text(size));
        }
        if let Some((bytes, files, folders, done)) = self.folder_size {
            let more = if done { "" } else { "…" };
            add(tr("Size", "Tamaño"), &format!("{}{more}", kind::size_text(bytes)));
            add(tr("Contains", "Contiene"), &format!("{} {files}, {} {folders}{more}", tr("files", "archivos"), tr("folders", "carpetas")));
        }
        lines
    }

    /// Puts the video, preview handler or audio player where and when it is needed.
    fn play(&mut self, ui: &mut Ui, area: Rect) {
        if !self.frames || !matches!(self.shown, Shown::Video | Shown::Audio { .. } | Shown::Handler(_) | Shown::Web { .. }) {
            return;
        }
        let Some(path) = self.current.as_ref().and_then(|c| c.path.clone()) else { return };
        let owner = sys::host();
        let area = if matches!(self.shown, Shown::Video) { content::video_area(area) } else { area };
        // Questions are asked over the window, so what covers it steps aside.
        let screen = if ui.any_popup() {
            RECT::default()
        } else {
            let mut at = POINT { x: (area.x * ui.scale).round() as i32, y: (area.y * ui.scale).round() as i32 };
            let _ = unsafe { ClientToScreen(owner, &mut at) };
            RECT { left: at.x, top: at.y, right: at.x + (area.w * ui.scale) as i32, bottom: at.y + (area.h * ui.scale) as i32 }
        };
        let id = self.id();
        let kind = match &self.shown {
            Shown::Video => Some(None),
            Shown::Handler(clsid) => Some(Some(*clsid)),
            _ => None,
        };
        let page = match &self.shown {
            Shown::Web { url, folder } => Some((url.clone(), folder.clone())),
            _ => None,
        };
        let (media, wanted) = (self.media.clone(), self.wanted.clone());
        ui.after.push(Box::new(move || {
            {
                let Ok(mut m) = media.try_borrow_mut() else { return };
                if m.of == id {
                    if let Some(host) = &mut m.host {
                        host.place(screen);
                    }
                    return;
                }
                (m.of, m.failed) = (id, false);
            }
            // Outside the borrow: creating these runs other programs' code, which lets us paint.
            let (mut host, mut audio) = (None, None);
            let made = match kind {
                None if page.is_some() => {
                    let (url, folder) = page.unwrap_or_default();
                    Host::web(owner, url, folder, screen).map(|h| host = Some(h))
                }
                None => Player::new(&path, None).map(|p| audio = Some(p)),
                Some(None) => Host::video(owner, &path).map(|mut h| {
                    h.place(screen);
                    host = Some(h);
                }),
                Some(Some(clsid)) => Host::handler(owner, &path, &clsid, screen).map(|h| host = Some(h)),
            };
            if wanted.get() == id
                && let Ok(mut m) = media.try_borrow_mut()
            {
                m.failed = made.is_err();
                (m.host, m.audio) = (host, audio);
            }
            log_err("preview", made);
            let _ = unsafe { InvalidateRect(Some(owner), None, false) };
        }));
    }

    /// Another activation: by the shortcut while the window is open.
    fn activated(&mut self, ui: &mut Ui, window: HWND) {
        let new = (window != sys::host()).then(|| Source::of(window)).flatten();
        let same = |source: &Source| source.items.get(source.start).and_then(|i| shell::path_of(&i)) == self.current.as_ref().and_then(|c| c.path.clone());
        match new {
            Some(source) if !same(&source) => {
                self.gone = vec![false; source.items.len()];
                (self.source, self.at, self.from) = (source, 0, window);
                self.open_current(ui);
                let hwnd = sys::host();
                ui.after.push(Box::new(move || unsafe {
                    if IsIconic(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    }
                    let _ = SetForegroundWindow(hwnd);
                }));
            }
            _ => close(),
        }
    }

    /// The focus moving to a window of ours, such as a preview or a question, does not count.
    fn check_focus(&mut self, ui: &mut Ui) {
        let Some(due) = self.leaving else { return };
        if ui.now < due {
            return ui.wake_at(due);
        }
        self.leaving = None;
        let hwnd = sys::host();
        let front = unsafe { GetForegroundWindow() };
        if front != hwnd && unsafe { GetAncestor(front, GA_ROOTOWNER) } != hwnd {
            close();
        }
    }
}

/// For what is decided while painting, when `Ui::close` is not looked at.
fn close() {
    let _ = unsafe { PostMessageW(Some(sys::host()), WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

impl View for Peek {
    fn view(&mut self, ui: &mut Ui) {
        if !self.started {
            self.start(ui);
        }
        if let Some(window) = self.again.take() {
            self.activated(ui, window);
        }
        self.receive(ui);
        self.check_focus(ui);
        self.keys(ui);
        let (w, h) = ui.size;
        let mut area = rect(0., window::CAPTION, w, h - window::CAPTION);
        if !self.error.is_empty() {
            let message = self.error.clone();
            ui.say(&message, BODY, 16., window::CAPTION + 16., w - 32., ui.th.danger);
            area = rect(0., area.y + 32., w, area.h - 32.);
        }
        let failed = self.media.try_borrow().is_ok_and(|m| (m.failed || m.host.as_ref().is_some_and(Host::failed)) && m.of == self.id());
        if failed && matches!(self.shown, Shown::Web { .. }) {
            // A web view that does not start leaves our own views.
            self.settings.limits.web = false;
            self.open_current(ui);
        } else if failed && matches!(self.shown, Shown::Video | Shown::Audio { .. } | Shown::Handler(_)) {
            self.shown = Shown::Card { icon: None, note: tr("This file cannot be previewed.", "No se puede obtener la vista previa de este archivo.").into(), used: None };
        }
        let handle = id_of(7, self.id());
        let name = self.current.as_ref().map_or(String::new(), |c| c.name.clone());
        ui.node(handle, area, Role::Handle, &name, true, 0);
        let card = self.card();
        let (job, id) = (self.job(), self.id());
        let media = self.media.clone();
        let media = media.try_borrow().ok();
        let player = media.as_ref().and_then(|m| m.audio.as_ref().or_else(|| m.host.as_ref()?.video.as_ref()));
        let mut env = content::Env { area, id: id_of(6, id), look: &mut self.look, wrap: self.settings.wrap, font: self.settings.font, job, player, follow: None };
        ui.clipped(area, |ui| ui.straight(area, |ui| content::show(ui, &mut self.shown, &mut env, handle, &card)));
        if let Some(link) = env.follow.filter(|l| ["http://", "https://", "mailto:"].iter().any(|s| l.starts_with(s))) {
            shell::open(Path::new(&link), false);
        }
        drop(media);
        if self.settings.tooltip && !matches!(self.shown, Shown::Card { .. } | Shown::Loading) {
            ui.tip(handle, &card.join("\n"));
        }
        self.title_bar(ui);
        self.confirm(ui);
        self.play(ui, area);
    }

    fn notice(&mut self, ui: &mut Ui, n: Notice) {
        match n {
            Notice::Active(false) if self.settings.close_on_focus_loss => self.leaving = Some(ui.now + 200.),
            Notice::Active(true) => self.leaving = None,
            Notice::Message(text) => self.again = window_arg(&text),
            Notice::Closing => {
                self.latest.fetch_add(1, Ordering::Relaxed);
                if self.pinned && self.frames && !ui.maximized {
                    self.save_pin();
                }
                let old = self.media.try_borrow_mut().map(|mut m| (m.host.take(), m.audio.take()));
                drop(old);
                let _ = std::fs::remove_dir_all(web::temp());
            }
            _ => {}
        }
    }
}

/// `@123`: a window, as the resident process names the one to preview from.
fn window_arg(text: &str) -> Option<HWND> {
    text.strip_prefix('@')?.parse::<usize>().ok().map(|h| HWND(h as *mut _))
}

/// Entry point of the process. `args` is `@WINDOW` or the files to preview.
pub fn run(args: Vec<std::ffi::OsString>, root: PathBuf, private: bool, icon: HICON) -> Result<()> {
    let from = args.first().and_then(|a| window_arg(a.to_str()?));
    let source = match from {
        Some(window) => Source::of(window),
        None => {
            let items: Vec<IShellItem> = args.into_iter().filter_map(|a| shell::item(&std::path::absolute(crate::file_windows::fix_path(a)).ok()?).ok()).collect();
            (!items.is_empty()).then(|| Source { folder: None, items: Items::List(items), start: 0 })
        }
    };
    // Nothing selected, nothing to show.
    let Some(source) = source else { return Ok(()) };
    let (mail, inbox, signal) = mailbox();
    let mut view = Peek::new(source, root, private, mail, inbox);
    view.from = from.unwrap_or_default();
    let options = window::Options { class: class(view.private), title: "Peek".into(), size: SMALLEST, min: (480., 320.), icon, flyout: None, hidden: false, signal, on_signal: |_| {} };
    window::run(options, Theme::load(Mode::System), Box::new(view))
}

#[cfg(test)]
pub(crate) fn sample(root: PathBuf, files: &[PathBuf]) -> Box<dyn View> {
    let items = files.iter().filter_map(|f| shell::item(f).ok()).collect();
    let (mail, inbox, _) = mailbox();
    let mut view = Peek::new(Source { folder: None, items: Items::List(items), start: 0 }, root, true, mail, inbox);
    view.frames = false;
    Box::new(view)
}
