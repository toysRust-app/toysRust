//! Active Window: a border around the window in use, and the rest of the screen darker.
use super::{always_on_top::Border, *};
use crate::{app::log_err, comp::*, settings::Argb, sys::WinEventHook, win};
use windows::{
    UI::ViewManagement::UIColorType,
    Win32::{Foundation::*, Graphics::Dwm::DWMWA_CLOAKED, UI::WindowsAndMessaging::*},
    core::Result,
};

const T_AGAIN: usize = 0;

#[derive(PartialEq, Debug)]
enum Front {
    /// A window to point out.
    Window,
    /// Nothing is in use.
    Desktop,
    /// The taskbar, the Start menu, a menu…: the window in use is still the last one.
    Passing,
}

fn kind(class: &str, style: WINDOW_STYLE) -> Front {
    match class {
        "Progman" | "WorkerW" => Front::Desktop,
        "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "XamlExplorerHostIslandWindow" | "Windows.UI.Core.CoreWindow" | "TopLevelWindowForOverflowXamlIsland" => Front::Passing,
        _ if class.starts_with("ToysRust.Overlay") => Front::Passing,
        _ if style.contains(WS_CAPTION) || style.contains(WS_THICKFRAME) => Front::Window,
        _ => Front::Passing,
    }
}

/// On screen, and in this virtual desktop.
fn shown(w: HWND) -> bool {
    let up = unsafe { IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() };
    up && win::dwm::<u32>(w, DWMWA_CLOAKED).unwrap_or(0) == 0
}

/// The window a dialog was opened from, through as many dialogs as there are, or the window itself.
/// Some programs give their windows an owner nobody sees: hidden, or without a size.
fn opener(mut w: HWND) -> HWND {
    while let Ok(owner) = unsafe { GetWindow(w, GW_OWNER) }
        && shown(owner)
        && win::rect(owner).is_some_and(|r| r.right > r.left && r.bottom > r.top)
    {
        w = owner;
    }
    w
}

pub struct ActiveWindow {
    cx: Cx,
    hotkey: Hotkey,
    border: bool,
    thickness: i32,
    color: Option<Argb>,
    round: bool,
    /// How dark the rest is, from 0 to 1.
    dim: f32,
    excluded: Vec<String>,
    foreground: Option<WinEventHook>,
    /// Turned off with the shortcut, until ToysRust starts again.
    off: bool,
    /// The window in use, and the hooks of its thread.
    window: Option<(HWND, Vec<WinEventHook>)>,
    frame: Option<Border>,
    shade: Option<Overlay>,
}

impl ActiveWindow {
    pub fn new(cx: Cx) -> Self {
        Self { cx, hotkey: Hotkey::default(), border: true, thickness: 3, color: None, round: true, dim: 0., excluded: vec![], foreground: None, off: false, window: None, frame: None, shade: None }
    }
    fn start(&mut self) {
        self.foreground = WinEventHook::new(EVENT_SYSTEM_FOREGROUND, 0);
        self.follow();
    }
    fn stop(&mut self) {
        (self.foreground, self.window, self.frame, self.shade) = (None, None, None, None);
        sys::kill_timer(self.cx.timer(T_AGAIN));
    }
    /// Points out the window in use now.
    fn follow(&mut self) {
        let front = unsafe { GetForegroundWindow() };
        let wanted = match kind(&win::class(front), win::style(front)) {
            Front::Window => Some(front),
            Front::Desktop => None,
            Front::Passing => self.window.as_ref().map(|w| w.0),
        };
        let wanted = wanted.filter(|w| shown(*w) && !sys::is_excluded(*w, &self.excluded));
        if wanted != self.window.as_ref().map(|w| w.0) {
            self.window = wanted.map(|w| {
                let thread = win::thread_and_process(w).0;
                let events = [EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_SYSTEM_MINIMIZESTART];
                (w, events.iter().filter_map(|e| WinEventHook::new(*e, thread)).collect())
            });
        }
        log_err("point out the active window", self.draw(true));
    }
    /// `order`: the window may have changed its place among the others, not only on the screen.
    fn draw(&mut self, order: bool) -> Result<()> {
        let Some(w) = self.window.as_ref().map(|w| w.0) else {
            (self.frame, self.shade) = (None, None);
            return Ok(());
        };
        // One that fills the screen has nothing around it; it may leave it later.
        if fills_screen(w) {
            (self.frame, self.shade) = (None, None);
            return Ok(());
        }
        // The border of a maximized window would be off the screen.
        if self.border && !unsafe { IsZoomed(w) }.as_bool() {
            let mut frame = match self.frame.take() {
                Some(f) => f,
                None => Border::new()?,
            };
            let color = self.color.or_else(|| ui_color(UIColorType::Accent)).unwrap_or(Argb::rgb(0x0078D4));
            frame.place(w, self.thickness, color, self.round)?;
            self.frame = Some(frame);
        } else {
            self.frame = None;
        }
        if self.dim > 0. && order {
            if self.shade.is_none() {
                let shade = Overlay::full_screen()?;
                let dark = shade.c.CreateSpriteVisual()?;
                dark.SetRelativeSizeAdjustment(v2(1., 1.))?;
                dark.SetBrush(&shade.c.CreateColorBrushWithColor(color(Argb { a: (self.dim * 255.) as u8, r: 0, g: 0, b: 0 }))?)?;
                shade.root.Children()?.InsertAtTop(&dark)?;
                self.shade = Some(shade);
            }
            // Right behind the window and its border, so over all the others. A dialog leaves the window it
            // belongs to in the light: Windows keeps that one behind it and brings both to the front.
            let behind = opener(w);
            let above = self.frame.as_ref().filter(|_| behind == w).map_or(behind, |f| f.hwnd());
            let (shade, r) = (self.shade.as_ref().unwrap().hwnd, sys::overlay_rect());
            let put = |above| unsafe { SetWindowPos(shade, Some(above), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW) };
            if win::ex_style(behind).contains(WS_EX_TOPMOST) {
                // Behind it would still be over the taskbar and the rest that stay on top.
                put(HWND_NOTOPMOST)?;
                put(HWND_TOP)?;
            } else {
                put(above)?;
            }
        }
        Ok(())
    }
}

fn fills_screen(w: HWND) -> bool {
    let Some(r) = win::rect(w) else { return false };
    !win::style(w).contains(WS_CAPTION) && sys::Monitor::all().iter().any(|m| m.area == r)
}

impl Module for ActiveWindow {
    fn configure(&mut self, p: &Props) {
        self.hotkey = p.hotkey("activation_shortcut", keys(true, true, true, false, b'F'));
        self.border = p.bool("border", true);
        self.thickness = p.int("thickness", 3, 1..=20);
        self.color = (!p.bool("accent_color", true)).then(|| p.color("border_color", "#0078D4"));
        self.round = p.bool("round_corners", true);
        self.dim = if p.bool("dim", false) { p.int("dim_level", 40, 5..=95) as f32 / 100. } else { 0. };
        self.excluded = p.excluded_apps();
        self.stop();
        if !self.off {
            self.start();
        }
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false)]
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Hotkey { .. } => {
                self.off = !self.off;
                if self.off { self.stop() } else { self.start() }
            }
            _ if self.foreground.is_none() => {}
            Event::Win { event: EVENT_SYSTEM_FOREGROUND, .. } => {
                self.follow();
                // Some windows come to the front before they are shown.
                sys::set_timer(self.cx.timer(T_AGAIN), 150);
            }
            Event::Win { event, hwnd, object, .. } if object == OBJID_WINDOW.0 && self.window.as_ref().is_some_and(|w| w.0 == hwnd) => match event {
                EVENT_OBJECT_LOCATIONCHANGE if shown(hwnd) => log_err("point out the active window", self.draw(self.shade.is_none())),
                EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_HIDE | EVENT_SYSTEM_MINIMIZESTART => {
                    self.window = None;
                    self.follow();
                }
                _ => {}
            },
            Event::Timer(t) if t == self.cx.timer(T_AGAIN) => {
                sys::kill_timer(t);
                self.follow();
            }
            Event::DisplayChange => self.follow(),
            // The accent color comes with it.
            Event::ThemeChange => {
                self.frame = None;
                self.follow();
            }
            _ => {}
        }
    }
}

impl Drop for ActiveWindow {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_does_not_take_the_place_of_the_window() {
        assert_eq!(kind("Notepad", WS_OVERLAPPEDWINDOW), Front::Window);
        // Programs that draw their own title bar.
        assert_eq!(kind("Chrome_WidgetWin_1", WS_POPUP | WS_THICKFRAME), Front::Window);
        assert_eq!(kind("Progman", WS_POPUP), Front::Desktop);
        assert_eq!(kind("Shell_TrayWnd", WS_POPUP), Front::Passing);
        assert_eq!(kind("#32768", WS_POPUP), Front::Passing);
    }

    #[test]
    #[ignore = "needs a desktop: opens windows off screen"]
    fn a_dialog_leads_to_the_window_it_belongs_to() {
        let open = |owner: Option<HWND>, size, style| unsafe {
            CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, windows::core::w!("STATIC"), None, WS_POPUP | style, -30000, -30000, size, size, owner, None, None, None).unwrap()
        };
        let window = open(None, 50, WS_VISIBLE);
        let dialog = open(Some(window), 30, WS_VISIBLE);
        let question = open(Some(dialog), 20, WS_VISIBLE);
        assert_eq!((opener(window), opener(dialog), opener(question)), (window, window, window));
        for nobody_sees in [open(None, 50, Default::default()), open(None, 0, WS_VISIBLE)] {
            let owned = open(Some(nobody_sees), 30, WS_VISIBLE);
            assert_eq!(opener(owned), owned);
        }
    }
}
