//! ZoomIt: zooms and draws on the screen for presentations, with a break timer, live zoom and snips. Its
//! settings are in the registry, shared with ZoomIt and PowerToys (`config`).
use super::*;
use crate::{app::{self, log_err, tr}, modules::advanced_paste::clip, sys::{self, Event}};
use break_timer::BreakTimer;
use config::Config;
use live::LiveZoom;
use draw::Ink;
use screen::Screen;
use record::Recording;
use session::{Action, Options, Purpose, Session, Start};
use std::{rc::Rc, sync::{Arc, atomic::{AtomicBool, Ordering}}};
use windows::{
    Win32::{
        Foundation::*,
        System::{Shutdown::LockWorkStation, Threading::CreateEventW},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::{MONITORINFOF_PRIMARY, WM_CONTEXTMENU, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP}},
    },
    core::*,
};

mod break_timer;
pub mod config;
mod demorun;
mod demotype;
mod draw;
mod export;
mod live;
mod mirror;
mod paint;
mod panorama;
pub(crate) mod record;
mod screen;
mod session;
mod tray;
mod zoom;

pub const KEY: &str = "ZoomIt";

/// Hotkeys, in the order of PowerToys' events in `signals`; those after `RECORD` have none.
const ZOOM: u8 = 0;
const DRAW: u8 = 1;
const BREAK: u8 = 2;
const LIVE: u8 = 3;
const SNIP: u8 = 4;
const SNIP_TEXT: u8 = 5;
const RECORD: u8 = 6;
const SNIP_SAVE: u8 = 7;
const LIVE_DRAW: u8 = 8;
const RECORD_REGION: u8 = 9;
const RECORD_WINDOW: u8 = 10;
const DEMO_TYPE: u8 = 11;
/// The DemoType shortcut with Shift the other way: back to the part before.
const DEMO_BACK: u8 = 12;
const PANORAMA: u8 = 13;
const PANORAMA_SAVE: u8 = 14;
const MIRROR: u8 = 15;
const MIRROR_REGION: u8 = 16;
const MIRROR_WINDOW: u8 = 17;

pub const SIGNALS: &[&str] = &[
    "PowerToysZoomIt-ZoomEvent-1e4190d7-94bc-4ad5-adc0-9a8fd07cb393",
    "PowerToysZoomIt-DrawEvent-56338997-404d-4549-bd9a-d132b6766975",
    "PowerToysZoomIt-BreakEvent-17f2e63c-4c56-41dd-90a0-2d12f9f50c6b",
    "PowerToysZoomIt-LiveZoomEvent-390bf0c7-616f-47dc-bafe-a2d228add20d",
    "PowerToysZoomIt-SnipEvent-2fd9c211-436d-4f17-a902-2528aaae3e30",
    "PowerToysZoomIt-SnipOcrEvent-a7c3b1d2-9e4f-4a6b-8d5c-1f2e3a4b5c6d",
    "PowerToysZoomIt-RecordEvent-74539344-eaad-4711-8e83-23946e424512",
];

/// Timers of the module.
const FRAME: usize = 0;
const REFRESH: usize = 1;
const SECOND: usize = 2;
const LENS: usize = 3;
const RECORDED: usize = 4;
const TYPED: usize = 5;
const SCROLL: usize = 6;
const MIRRORED: usize = 7;
/// How often a scrolling screenshot looks at its region, in ms.
const SCROLL_EVERY: u32 = 60;

/// The event PowerToys' settings, or ours, set after changing the registry.
struct Refresh(HANDLE);
impl Refresh {
    fn new(private: bool, timer: usize) -> Result<Self> {
        let h = unsafe { CreateEventW(None, false, false, PCWSTR(refresh_name(private).as_ptr())) }?;
        sys::watch_handle(h, timer);
        Ok(Self(h))
    }
}
impl Drop for Refresh {
    fn drop(&mut self) {
        sys::unwatch_handle(self.0);
        let _ = unsafe { CloseHandle(self.0) };
    }
}
fn refresh_name(private: bool) -> Vec<u16> {
    sys::wide(&format!("Local\\{}{}", config::REFRESH_EVENT, if private { "-private" } else { "" }))
}

/// Tells a running ZoomIt, ToysRust's or PowerToys', that the settings changed.
pub fn settings_changed(private: bool) {
    use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
    unsafe {
        if let Ok(h) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(refresh_name(private).as_ptr())) {
            log_err("zoomit refresh", SetEvent(h));
            let _ = CloseHandle(h);
        }
    }
}

pub struct ZoomIt {
    cx: Cx,
    /// Registry key of the settings.
    key: String,
    config: Config,
    screen: Option<Screen>,
    pause: Option<BreakTimer>,
    live: Option<LiveZoom>,
    recording: Option<Recording>,
    /// The save dialog of the last recording is up.
    saving: Arc<AtomicBool>,
    /// A region chosen to record or to scroll, once the screen it was chosen on has gone: in pixels of the desktop.
    chosen: Option<(Purpose, RECT)>,
    scrolling: Option<Scrolling>,
    mirror: Option<mirror::Mirror>,
    demo: demorun::State,
    typing: Option<demorun::Run>,
    icon: Option<tray::Icon>,
    _refresh: Option<Refresh>,
}

impl ZoomIt {
    pub fn new(cx: Cx) -> Self {
        let key = config::key_path(cx.private, &cx.store.root);
        let refresh = Refresh::new(cx.private, cx.timer(REFRESH));
        log_err("zoomit", refresh.as_ref().map(|_| ()).map_err(Clone::clone));
        Self { config: Config::load(&key), key, screen: None, pause: None, live: None, recording: None, saving: Default::default(), chosen: None, scrolling: None, mirror: None, demo: Default::default(), typing: None, icon: None, _refresh: refresh.ok(), cx }
    }

    fn show_icon(&mut self) {
        match (self.config.bool("ShowTrayIcon"), &self.icon) {
            (true, None) => self.icon = Some(tray::Icon::new()),
            (false, Some(_)) => self.icon = None,
            _ => {}
        }
    }

    /// What the icon's menu chose.
    fn choose(&mut self, choice: tray::Choice) {
        match choice {
            tray::Choice::Settings => crate::settings_ui::open(&self.cx.store.root, self.cx.private, sys::host()),
            tray::Choice::Break => self.hotkey(BREAK),
            tray::Choice::Draw => self.hotkey(DRAW),
            tray::Choice::Zoom => self.hotkey(ZOOM),
            tray::Choice::Record => self.hotkey(RECORD),
            tray::Choice::Exit => {
                log_err("save settings", self.cx.store.set_enabled(KEY, false));
                app::reload_soon();
            }
        }
    }

    fn options(&self, live: bool) -> Options {
        let c = &self.config;
        let ink = Ink::from_stored(c.dword("PenColor"));
        Options {
            animate: c.bool("AnimnateZoom") && crate::comp::animations(),
            smooth: c.bool("SmoothImage"),
            snap: c.bool("SnapToGrid"),
            // Without a capture there is nothing to blur or to highlight.
            ink: if live && !matches!(ink, Ink::Solid(_)) { Ink::Solid(0x0000_00FF) } else { ink },
            width: c.dword("PenWidth").clamp(draw::MIN_WIDTH, draw::MAX_WIDTH),
            font_scale: c.dword("FontScale") as i32,
            live,
            wide: c.bool("RecordAspectRatio"),
        }
    }

    /// Takes over the monitor under the pointer.
    fn open(&mut self, start: Start, live: bool) {
        let pt = sys::cursor();
        // Over live zoom, its monitor.
        let area = self.live.as_ref().map_or_else(|| sys::monitor_rect(pt), |l| l.area);
        let size = ((area.right - area.left) as f32, (area.bottom - area.top) as f32);
        let open = || -> Result<Screen> {
            let capture = if live { None } else { Some(Rc::new(screen::grab(area)?)) };
            let cursor = ((pt.x - area.left) as f32, (pt.y - area.top) as f32);
            let session = Session::new(size, cursor, self.options(live), start, sys::now());
            Screen::new(area, capture, self.config.font(), session, self.cx.index, self.cx.timer(FRAME))
        };
        match open() {
            Ok(screen) => {
                if let Some(lens) = &mut self.live {
                    // Drawing on the screen as it is goes over the lens; a still picture replaces it.
                    if live {
                        lens.exclude(Some(screen.hwnd));
                    } else {
                        lens.show(false);
                    }
                    sys::filter_keys(self.cx.index, None);
                }
                self.screen = Some(screen);
                self.act();
            }
            Err(e) => log_err("zoomit", Err(e)),
        }
    }

    fn take_a_break(&mut self) {
        // The old one goes first, so the new one does not take a picture of it.
        let area = self.pause.take().map(|p| p.area);
        let second = || sys::monitors().into_iter().find(|m| m.1.dwFlags & MONITORINFOF_PRIMARY == 0).map(|m| m.1.rcMonitor);
        let area = area.or_else(|| self.config.bool("BreakOnSecondary").then(second).flatten()).unwrap_or_else(|| sys::monitor_rect(sys::cursor()));
        match BreakTimer::new(area, &self.config, self.cx.timer(SECOND)) {
            Ok(timer) => {
                self.pause = Some(timer);
                // The timer goes on behind the lock screen and is there on return.
                if self.config.bool("BreakLockWorkstation") {
                    log_err("zoomit lock", unsafe { LockWorkStation() });
                }
            }
            Err(e) => log_err("zoomit break", Err(e)),
        }
    }

    fn close_screen(&mut self) {
        self.screen = None;
        if let Some(lens) = &mut self.live {
            lens.exclude(None);
            lens.show(true);
            self.steps_on_keys();
        }
    }

    /// While live zoom is on, Ctrl+Up and Ctrl+Down change its level and reach no program.
    fn steps_on_keys(&self) {
        let mut taken = [false; 2];
        sys::filter_keys(self.cx.index, Some(Box::new(move |info, down| {
            let which = match VIRTUAL_KEY(info.vkCode as u16) {
                VK_UP => 0,
                VK_DOWN => 1,
                _ => return false,
            };
            if !down {
                return std::mem::take(&mut taken[which]);
            }
            taken[which] = sys::is_down(VK_CONTROL);
            if taken[which] {
                sys::push(Event::Key { vk: info.vkCode, down });
            }
            taken[which]
        })));
    }

    fn toggle_live(&mut self) {
        match &mut self.live {
            Some(lens) => lens.leave(),
            None => {
                let c = &self.config;
                let level = zoom::LEVELS[(c.dword("ZoominSliderLevel") as usize).min(zoom::LEVELS.len() - 1)];
                let options = self.options(false);
                match LiveZoom::new(level, options.animate, options.smooth, self.cx.timer(LENS)) {
                    Ok(lens) => {
                        self.live = Some(lens);
                        sys::on_crash(self.cx.index, Some(crash));
                        self.steps_on_keys();
                    }
                    Err(e) => log_err("zoomit live zoom", Err(e)),
                }
            }
        }
    }

    fn close_live(&mut self) {
        if self.live.take().is_some() {
            sys::filter_keys(self.cx.index, None);
        }
    }

    /// A still zoom or a snip of what live zoom shows.
    fn open_over_live(&mut self, then: Option<Purpose>) {
        let Some((level, at)) = self.live.as_ref().map(LiveZoom::shown) else { return };
        self.open(Start::Frozen(level, at), false);
        if let (Some(screen), Some(purpose)) = (&mut self.screen, then) {
            screen.session.select(purpose);
            screen.later();
            self.act();
        }
    }

    fn demo_type(&mut self) {
        // The shortcut again while typing does nothing: Escape ends it.
        if self.typing.is_some() || self.screen.is_some() {
            return;
        }
        let clipboard = clip::read(sys::host()).and_then(|c| c.text);
        if let Err(e) = demorun::load(&mut self.demo, clipboard.as_deref(), self.config.text("DemoTypeFile")) {
            sys::notify(sys::host(), "ZoomIt", demo_error(e));
            return;
        }
        // Apart from the slot of live zoom's keys: module numbers stay below this.
        let slot = self.cx.index + 64;
        match demorun::Run::start(self.demo.script.clone(), &self.config, slot, self.cx.timer(TYPED)) {
            Ok(run) => self.typing = Some(run),
            Err(e) => log_err("zoomit demotype", Err(e)),
        }
    }

    /// Copies or saves the scrolling screenshot, or drops it.
    fn end_scrolling(&mut self, keep: bool) {
        let Some(mut scrolling) = self.scrolling.take() else { return };
        if !keep {
            return;
        }
        let Some(stitcher) = scrolling.stitcher.take() else { return };
        let (mut pixels, height) = stitcher.finish();
        pixels.iter_mut().for_each(|p| *p |= 0xFF00_0000);
        let picture = export::Picture { pixels, size: (scrolling.width, height as u32) };
        if (!scrolling.save || self.config.bool("SnipCopyToClipboard")) && !export::copy(sys::host(), &picture) {
            log_err("zoomit", Err("the clipboard is in use by another program"));
        }
        if scrolling.save {
            export::save(picture.clone(), picture, self.key.clone(), || {});
        }
    }

    fn mirror(&mut self, source: mirror::Source) {
        let at = match source {
            mirror::Source::Rect(r) => POINT { x: r.left, y: r.top },
            mirror::Source::Window(_) => sys::cursor(),
        };
        let Some(target) = mirror::target(at) else {
            sys::notify(sys::host(), "ZoomIt", tr("DemoMirror needs a second monitor", "DemoMirror necesita un segundo monitor"));
            return;
        };
        match mirror::Mirror::new(source, target, self.cx.timer(MIRRORED)) {
            Ok(m) => self.mirror = Some(m),
            Err(e) => log_err("zoomit mirror", Err(e)),
        }
    }

    /// The hotkeys of DemoMirror: they start it and, while mirroring, stop it.
    fn mirror_key(&mut self, id: u8) {
        if self.mirror.take().is_some() {
            return;
        }
        match id {
            MIRROR_REGION => match &mut self.screen {
                Some(s) => {
                    s.session.select(Purpose::Mirror);
                    s.later();
                    self.act();
                }
                None => self.open(Start::Snip(Purpose::Mirror), false),
            },
            MIRROR_WINDOW => {
                let window = window_under_pointer();
                if !window.is_invalid() {
                    self.mirror(mirror::Source::Window(window.0 as isize));
                }
            }
            _ => self.mirror(mirror::Source::Rect(sys::monitor_rect(sys::cursor()))),
        }
    }

    /// Records a monitor, a window or a part of the screen.
    fn record(&mut self, source: record::Source, region: Option<RECT>) {
        let around = |r: RECT, by: i32| RECT { left: r.left - by, top: r.top - by, right: r.right + by, bottom: r.bottom + by };
        let (area, border) = match (region, source) {
            (Some(r), _) => {
                let m = sys::monitor_rect(POINT { x: r.left, y: r.top });
                let area = ((r.left - m.left).max(0) as u32, (r.top - m.top).max(0) as u32, (r.right - r.left) as u32, (r.bottom - r.top) as u32);
                (Some(area), around(r, 3))
            }
            (None, record::Source::Window(w)) => (None, around(crate::win::rect(HWND(w as _)).unwrap_or_default(), 3)),
            // A full-screen overlay makes the taskbar opaque.
            (None, _) => (None, around(sys::monitor_rect(sys::cursor()), -1)),
        };
        match Recording::start(source, area, border, record::Settings::of(&self.config), self.cx.timer(RECORDED)) {
            Ok(r) => self.recording = Some(r),
            Err(e) => log_err("zoomit record", Err(e)),
        }
    }

    fn monitor_of(pt: POINT) -> record::Source {
        use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
        record::Source::Monitor(unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) }.0 as isize)
    }

    /// The hotkeys of recording: they start it and, while recording, stop it.
    fn record_key(&mut self, id: u8) {
        if let Some(r) = &mut self.recording {
            // The one of a region does not stop it.
            if id != RECORD_REGION {
                r.stop();
            }
            return;
        }
        if self.saving.load(Ordering::Relaxed) {
            return;
        }
        match id {
            RECORD_REGION => match &mut self.screen {
                Some(s) => {
                    s.session.select(Purpose::Record);
                    s.later();
                    self.act();
                }
                None => self.open(Start::Snip(Purpose::Record), false),
            },
            RECORD_WINDOW => {
                let window = window_under_pointer();
                if window.is_invalid() {
                    self.record(Self::monitor_of(sys::cursor()), None);
                } else {
                    self.record(record::Source::Window(window.0 as isize), None);
                }
            }
            _ => self.record(Self::monitor_of(sys::cursor()), None),
        }
    }

    /// Does what the session asks for, then records what it chose.
    fn act(&mut self) {
        self.actions();
        // Not while the still picture it was chosen on covers the screen with its selection.
        let selecting = self.screen.as_ref().is_some_and(|s| matches!(s.session.mode, session::Mode::Select { .. }));
        if !selecting && let Some((purpose, r)) = self.chosen.take() {
            match purpose {
                Purpose::Panorama { save } => {
                    // The picture it was chosen on would be in the way of the scrolling.
                    self.close_screen();
                    match Scrolling::new(r, save, self.cx.timer(SCROLL)) {
                        Ok(s) => self.scrolling = Some(s),
                        Err(e) => log_err("zoomit scrolling screenshot", Err(e)),
                    }
                }
                Purpose::Mirror => {
                    self.close_screen();
                    self.mirror(mirror::Source::Rect(r));
                }
                _ => self.record(Self::monitor_of(POINT { x: r.left, y: r.top }), Some(r)),
            }
        }
    }

    fn actions(&mut self) {
        let Some(screen) = &mut self.screen else { return };
        for action in screen.actions() {
            match action {
                Action::Close => return self.close_screen(),
                Action::PassThrough => screen.pass_through(true),
                Action::Pen => {
                    self.config.set_dword("PenColor", screen.session.options.ink.stored());
                    self.config.set_dword("PenWidth", screen.session.options.width);
                    self.config.set_dword("FontScale", screen.session.options.font_scale as u32);
                    log_err("zoomit settings", self.config.save(&self.key));
                }
                Action::Take(purpose @ (Purpose::Record | Purpose::Panorama { .. } | Purpose::Mirror), region) => {
                    let area = screen.area;
                    self.chosen = region.map(|(x, y, w, h)| {
                        let (left, top) = (area.left + x as i32, area.top + y as i32);
                        (purpose, RECT { left, top, right: left + w as i32, bottom: top + h as i32 })
                    });
                }
                Action::Take(purpose, region) => take(screen, &self.config, &self.key, purpose, region),
                // The screen has done these.
                Action::Clip(_) | Action::Warp(_) => {}
            }
        }
    }

    fn hotkey(&mut self, id: u8) {
        if matches!(id, RECORD | RECORD_REGION | RECORD_WINDOW) {
            return self.record_key(id);
        }
        if matches!(id, PANORAMA | PANORAMA_SAVE) {
            // Either of them again ends it.
            return match (self.scrolling.is_some(), &mut self.screen) {
                (true, _) => self.end_scrolling(true),
                (false, Some(s)) => {
                    s.session.select(Purpose::Panorama { save: id == PANORAMA_SAVE });
                    s.later();
                    self.act();
                }
                (false, None) => self.open(Start::Snip(Purpose::Panorama { save: id == PANORAMA_SAVE }), false),
            };
        }
        if matches!(id, MIRROR | MIRROR_REGION | MIRROR_WINDOW) {
            return self.mirror_key(id);
        }
        if id == DEMO_TYPE {
            return self.demo_type();
        }
        if id == DEMO_BACK {
            if self.typing.is_none() {
                self.demo.script.lock().unwrap().back();
            }
            return;
        }
        let now = sys::now();
        if self.screen.is_none() {
            match id {
                // Again, it starts over with the settings as they are now.
                BREAK if self.live.is_none() => return self.take_a_break(),
                ZOOM if self.pause.is_some() => return self.pause = None,
                _ if self.pause.is_some() => return,
                LIVE => return self.toggle_live(),
                ZOOM | DRAW if self.live.is_some() => return self.open_over_live(None),
                SNIP if self.live.is_some() => return self.open_over_live(Some(Purpose::Copy)),
                SNIP_SAVE if self.live.is_some() => return self.open_over_live(Some(Purpose::Save)),
                SNIP_TEXT if self.live.is_some() => return self.open_over_live(Some(Purpose::Text)),
                _ => {}
            }
        }
        match (&mut self.screen, id) {
            // Live draw again after using the programs below.
            (Some(s), LIVE_DRAW) if s.passing => s.pass_through(false),
            (Some(s), ZOOM | DRAW | LIVE_DRAW) if s.session.options.live => s.session.close(now),
            (Some(s), ZOOM) => s.session.close(now),
            (Some(s), SNIP) => s.session.select(Purpose::Copy),
            (Some(s), SNIP_SAVE) => s.session.select(Purpose::Save),
            (Some(s), SNIP_TEXT) => s.session.select(Purpose::Text),
            (Some(_), _) => return,
            (None, ZOOM) => {
                let level = zoom::LEVELS[(self.config.dword("ZoominSliderLevel") as usize).min(zoom::LEVELS.len() - 1)];
                return self.open(Start::Zoom(level), false);
            }
            (None, DRAW) => return self.open(Start::Draw, false),
            (None, LIVE_DRAW) => return self.open(Start::Draw, true),
            (None, SNIP) => return self.open(Start::Snip(Purpose::Copy), false),
            (None, SNIP_SAVE) => return self.open(Start::Snip(Purpose::Save), false),
            (None, SNIP_TEXT) => return self.open(Start::Snip(Purpose::Text), false),
            (None, _) => return,
        }
        if let Some(s) = &mut self.screen {
            s.later();
        }
        self.act();
    }
}

fn take(screen: &Screen, config: &Config, key: &str, purpose: Purpose, region: Option<session::Region>) {
    let picture = |actual| export::render(&screen.session, screen.capture(), config.font(), region, actual);
    let copy = |p: &export::Picture| {
        if !export::copy(sys::host(), p) {
            log_err("zoomit", Err("the clipboard is in use by another program"));
        }
    };
    let taken = (|| -> Result<()> {
        let zoomed = picture(false)?;
        match purpose {
            // Recording is not a picture.
            Purpose::Record | Purpose::Panorama { .. } | Purpose::Mirror => {}
            Purpose::Copy => copy(&zoomed),
            Purpose::Text => export::copy_text(zoomed),
            Purpose::Save => {
                if config.bool("SnipCopyToClipboard") {
                    copy(&zoomed);
                }
                // The dialog has to come above our window while it is up, and the pointer has to reach it.
                screen::release_pointer();
                let hwnd = screen.hwnd.0 as isize;
                let place = |order: HWND, hwnd: isize| {
                    use windows::Win32::UI::WindowsAndMessaging::*;
                    let _ = unsafe { SetWindowPos(HWND(hwnd as _), Some(order), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
                };
                use windows::Win32::UI::WindowsAndMessaging::{HWND_NOTOPMOST, HWND_TOPMOST};
                place(HWND_NOTOPMOST, hwnd);
                export::save(zoomed, picture(true)?, key.to_string(), move || place(HWND_TOPMOST, hwnd));
            }
        }
        Ok(())
    })();
    log_err("zoomit picture", taken);
}

fn demo_error(e: &'static str) -> &'static str {
    match e {
        "No DemoType file specified" => tr("No DemoType file specified", "No se ha elegido un archivo de DemoType"),
        "Error loading DemoType file" => tr("Error loading DemoType file", "No se ha podido leer el archivo de DemoType"),
        "Unrecognized DemoType file content" => tr("Unrecognized DemoType file content", "Contenido del archivo de DemoType no reconocido"),
        _ => tr("Unsupported DemoType file size (1048576 byte limit)", "Tamaño del archivo de DemoType no admitido (máximo 1048576 bytes)"),
    }
}

/// The top level window under the pointer.
fn window_under_pointer() -> HWND {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};
    unsafe { GetAncestor(WindowFromPoint(sys::cursor()), GA_ROOT) }
}

/// A scrolling screenshot being taken. Escape drops it.
struct Scrolling {
    area: RECT,
    width: u32,
    stitcher: Option<panorama::Stitcher>,
    save: bool,
    timer: usize,
    _border: Option<crate::comp::Overlay>,
}

impl Scrolling {
    fn new(area: RECT, save: bool, timer: usize) -> Result<Self> {
        let width = (area.right - area.left) as u32;
        let first = screen::grab(area)?;
        // Around the region, so it is not in the pictures.
        let around = RECT { left: area.left - 3, top: area.top - 3, right: area.right + 3, bottom: area.bottom + 3 };
        let border = record::frame_around(around).inspect_err(|e| log_err("zoomit frame", Err(e.clone()))).ok();
        sys::take_key(Some(VK_ESCAPE));
        sys::set_timer(timer, SCROLL_EVERY);
        Ok(Self { area, width, stitcher: Some(panorama::Stitcher::new(&first.pixels, width as usize)), save, timer, _border: border })
    }

    /// Takes another picture. True when there is no room for more.
    fn look(&mut self) -> bool {
        let Ok(frame) = screen::grab(self.area) else { return false };
        self.stitcher.as_mut().is_some_and(|s| s.add(&frame.pixels))
    }
}

impl Drop for Scrolling {
    fn drop(&mut self) {
        sys::kill_timer(self.timer);
        sys::take_key(None);
    }
}

/// Gives the pointer back if the program crashes.
fn crash() {
    screen::release_pointer();
    live::show_cursor();
}

impl Drop for ZoomIt {
    fn drop(&mut self) {
        self.close_live();
        sys::on_crash(self.cx.index, None);
    }
}

impl Module for ZoomIt {
    fn configure(&mut self, _: &Props) {
        self.config = Config::load(&self.key);
        self.show_icon();
    }

    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        let key = |name| self.config.hotkey(name);
        let live = key("LiveZoomToggleKey");
        // A region with Shift the other way, a window with Alt, as long as some modifier is left.
        let record = key("RecordToggleKey");
        let held = |h: &Hotkey| h.win || h.ctrl || h.shift || h.alt;
        let others = [(RECORD_REGION, Hotkey { shift: !record.shift, ..record }), (RECORD_WINDOW, Hotkey { alt: !record.alt, ..record })];
        let mut keys = vec![
            (RECORD, record, false),
            (ZOOM, key("ToggleKey"), false),
            (DRAW, key("DrawToggleKey"), false),
            (BREAK, key("BreakTimerKey"), false),
            (LIVE, live, false),
            (SNIP, key("SnipToggleKey"), false),
            (SNIP_TEXT, key("SnipOcrToggleKey"), false),
            (SNIP_SAVE, key("SnipSaveToggleKey"), false),
            // Live draw is the live zoom shortcut with Shift the other way.
            (LIVE_DRAW, Hotkey { shift: !live.shift, ..live }, false),
        ];
        let demo = key("DemoTypeToggleKey");
        keys.push((DEMO_TYPE, demo, false));
        keys.push((DEMO_BACK, Hotkey { shift: !demo.shift, ..demo }, false));
        keys.push((PANORAMA, key("SnipPanoramaToggleKey"), false));
        keys.push((PANORAMA_SAVE, key("SnipPanoramaSaveToggleKey"), false));
        let mirror = key("MirrorToggleKey");
        let shifted = [(MIRROR_REGION, Hotkey { shift: !mirror.shift, ..mirror }), (MIRROR_WINDOW, Hotkey { alt: !mirror.alt, ..mirror })];
        keys.push((MIRROR, mirror, false));
        keys.extend(shifted.into_iter().filter(|(_, h)| held(h)).map(|(id, h)| (id, h, false)));
        keys.extend(others.into_iter().filter(|(_, h)| held(h)).map(|(id, h)| (id, h, false)));
        keys
    }

    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::ZoomItTray(WM_LBUTTONDBLCLK) => self.choose(tray::Choice::Settings),
            Event::ZoomItTray(WM_LBUTTONUP | WM_RBUTTONUP | WM_CONTEXTMENU) => {
                if let Some(choice) = tray::menu(self.recording.is_some()) {
                    self.choose(choice);
                }
            }
            Event::TaskbarCreated => {
                if let Some(icon) = &self.icon {
                    icon.restore();
                }
            }
            Event::Hotkey { module, id } if module == self.cx.index => self.hotkey(id),
            Event::Panel { hwnd, msg, wp, .. } if self.pause.as_ref().is_some_and(|p| p.hwnd == hwnd) => {
                let Some(timer) = &mut self.pause else { return };
                let (on, changed) = timer.message(&mut self.config, msg, wp);
                if changed {
                    log_err("zoomit settings", self.config.save(&self.key));
                }
                if !on {
                    self.pause = None;
                }
            }
            Event::Timer(id) if id == self.cx.timer(SECOND) => {
                if let Some(timer) = &mut self.pause {
                    let drawn = timer.tick(&self.config);
                    if drawn.is_err() {
                        self.pause = None;
                    }
                    log_err("zoomit draw", drawn);
                }
            }
            Event::Key { vk, down: true } if self.screen.is_none() && sys::is_down(VK_CONTROL) => {
                if let Some(lens) = &mut self.live {
                    match VIRTUAL_KEY(vk as u16) {
                        VK_UP => lens.step(true),
                        VK_DOWN => lens.step(false),
                        _ => {}
                    }
                }
            }
            Event::Timer(id) if id == self.cx.timer(RECORDED) => {
                if let Some((file, gif)) = self.recording.take().and_then(Recording::finish) {
                    record::save(file, gif, self.key.clone(), self.saving.clone());
                }
            }
            Event::Timer(id) if id == self.cx.timer(TYPED) => self.typing = None,
            Event::Timer(id) if id == self.cx.timer(MIRRORED) => {
                let on = self.mirror.as_mut().map(mirror::Mirror::frame);
                if !matches!(on, Some(Ok(true))) {
                    self.mirror = None;
                }
                if let Some(Err(e)) = on {
                    log_err("zoomit mirror", Err(e));
                }
            }
            Event::Timer(id) if id == self.cx.timer(SCROLL) => {
                if self.scrolling.as_mut().is_some_and(Scrolling::look) {
                    self.end_scrolling(true);
                }
            }
            Event::Key { vk, down: true } if self.scrolling.is_some() && vk == VK_ESCAPE.0 as u32 => self.end_scrolling(false),
            Event::Timer(id) if id == self.cx.timer(LENS) => {
                if let Some(lens) = &mut self.live {
                    let on = lens.frame(self.screen.is_none());
                    if !matches!(on, Ok(true)) {
                        self.close_live();
                    }
                    log_err("zoomit live zoom", on.map(|_| ()));
                }
            }
            Event::Panel { hwnd, msg, wp, lp } => {
                if let Some(screen) = self.screen.as_mut().filter(|s| s.hwnd == hwnd) {
                    screen.message(msg, wp, lp);
                    self.act();
                }
            }
            Event::Timer(id) if id == self.cx.timer(FRAME) => {
                if let Some(screen) = &mut self.screen {
                    let drawn = screen.frame();
                    if drawn.is_err() {
                        // A lost graphics device: there is nothing to keep showing.
                        self.close_screen();
                    }
                    log_err("zoomit draw", drawn);
                    self.act();
                }
            }
            Event::Timer(id) if id == self.cx.timer(REFRESH) => {
                self.config = Config::load(&self.key);
                self.show_icon();
                app::reload_soon();
            }
            Event::DisplayChange | Event::SessionLock(true) => {
                self.close_live();
                self.screen = None;
                self.scrolling = None;
                self.mirror = None;
                // The break goes on behind the lock screen.
                if matches!(ev, Event::DisplayChange) {
                    self.pause = None;
                    if let Some(r) = &mut self.recording {
                        r.stop();
                    }
                }
            }
            _ => {}
        }
    }
}
