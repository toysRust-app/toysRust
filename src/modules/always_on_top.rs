use super::*;
use crate::sys::Event;
use crate::{app::{log_err, tr}, comp::*, logic::step_opacity, settings::Argb, sys::{self, WinEventHook}, win::{self, Opacity, dwm, ex_style}};
use windows::{
    UI::{Composition::*, ViewManagement::UIColorType},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::{CreateRectRgn, DeleteObject}},
        Media::Audio::*,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::*,
};

/// Same window property PowerToys sets, so pins survive switching between the two.
const PINNED: PCWSTR = w!("AlwaysOnTop_Pinned");
const MENU_ID: u32 = 0xEFE0;
const MENU_TAG: usize = 0x414F5450;

/// Frame drawn around a window.
pub(super) struct Border {
    overlay: Overlay,
    geometry: CompositionRoundedRectangleGeometry,
    shape: CompositionSpriteShape,
    drawn: Option<(i32, i32, u32, i32)>,
}

struct Pinned {
    hwnd: HWND,
    border: Option<Border>,
    opacity: Option<Opacity>,
    /// Hooks limited to this window's thread. Nothing is hooked while nothing is pinned.
    _hooks: Vec<WinEventHook>,
}

pub struct AlwaysOnTop {
    cx: Cx,
    /// Said once that a program run as administrator is out of reach.
    warned: bool,
    pin: Hotkey,
    more: Hotkey,
    less: Hotkey,
    frame: bool,
    thickness: i32,
    color: Argb,
    use_accent: bool,
    opacity: f32,
    round: bool,
    sound: bool,
    skip_games: bool,
    in_menu: bool,
    excluded: Vec<String>,
    started: bool,
    windows: Vec<Pinned>,
    foreground: Option<WinEventHook>,
    menu_hooks: Vec<WinEventHook>,
    menu_window: HWND,
}

fn set_topmost(w: HWND, on: bool) -> bool {
    unsafe { SetWindowPos(w, Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) }.is_ok()
}
fn is_topmost(w: HWND) -> bool {
    ex_style(w).contains(WS_EX_TOPMOST)
}
fn is_pinned(w: HWND) -> bool {
    !unsafe { GetPropW(w, PINNED) }.is_invalid()
}

impl Border {
    pub fn new() -> Result<Self> {
        let overlay = Overlay::new(RECT::default())?;
        let hwnd = overlay.hwnd;
        unsafe {
            // Per-pixel transparency for the area the frame does not cover.
            let region = CreateRectRgn(-2, -2, -1, -1);
            let blur = DWM_BLURBEHIND { dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION, fEnable: true.into(), hRgnBlur: region, fTransitionOnMaximized: false.into() };
            let _ = DwmEnableBlurBehindWindow(hwnd, &blur);
            let _ = DeleteObject(region.into());
            let on = BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_EXCLUDED_FROM_PEEK, &on as *const _ as *const _, 4);
        }
        let geometry = overlay.c.CreateRoundedRectangleGeometry()?;
        let shape = overlay.c.CreateSpriteShapeWithGeometry(&geometry)?;
        let visual = overlay.c.CreateShapeVisual()?;
        visual.SetRelativeSizeAdjustment(v2(1., 1.))?;
        visual.Shapes()?.Append(&shape)?;
        overlay.root.Children()?.InsertAtTop(&visual)?;
        Ok(Self { overlay, geometry, shape, drawn: None })
    }
    pub fn hwnd(&self) -> HWND {
        self.overlay.hwnd
    }
    /// Puts it around `w`, `t` pixels thick.
    pub fn place(&mut self, w: HWND, t: i32, c: Argb, round: bool) -> Result<()> {
        let Some(r) = dwm::<RECT>(w, DWMWA_EXTENDED_FRAME_BOUNDS) else {
            self.overlay.show(false);
            return Ok(());
        };
        let (width, height) = (r.right - r.left + 2 * t, r.bottom - r.top + 2 * t);
        let dpi = unsafe { GetDpiForWindow(w) };
        let corner = if round { win::corner_radius(w) } else { 0 };
        if self.drawn.replace((width, height, dpi, corner)) != Some((width, height, dpi, corner)) {
            let scale = dpi as f32 / 96.;
            let stroke = (t as f32 * scale).trunc();
            // One extra pixel inwards closes the gap between frame and window.
            let inset = stroke / 2. + 1.;
            self.geometry.SetOffset(v2(inset, inset))?;
            self.geometry.SetSize(v2(width as f32 - 2. * inset, height as f32 - 2. * inset))?;
            self.geometry.SetCornerRadius(v2(corner as f32 * scale, corner as f32 * scale))?;
            self.shape.SetStrokeThickness(stroke)?;
            self.shape.SetStrokeBrush(&self.overlay.c.CreateColorBrushWithColor(color(c))?)?;
        }
        // Directly behind the window, so the frame never covers it.
        unsafe { SetWindowPos(self.overlay.hwnd, Some(w), r.left - t, r.top - t, width, height, SWP_NOACTIVATE | SWP_NOREDRAW | SWP_SHOWWINDOW) }
    }
}

impl AlwaysOnTop {
    pub fn new(cx: Cx) -> Self {
        let k = Hotkey::default();
        Self {
            pin: k, more: k, less: k, frame: true, thickness: 4, color: Argb { a: 255, r: 0, g: 153, b: 204 }, use_accent: true, opacity: 1., round: true, sound: true,
            skip_games: true, in_menu: false, excluded: vec![], started: cx.private, windows: vec![], foreground: None, menu_hooks: vec![], menu_window: HWND::default(), warned: false, cx,
        }
    }
    fn play(&self, file: PCWSTR) {
        if self.sound {
            let _ = unsafe { PlaySoundW(file, None, SND_FILENAME | SND_ASYNC) };
        }
    }
    fn toggle(&mut self, w: HWND) {
        if w.is_invalid() || (self.skip_games && sys::game_mode()) || sys::is_excluded(w, &self.excluded) {
            return;
        }
        if is_topmost(w) {
            if self.unpin(w) {
                self.play(w!("Media\\Speech Sleep.wav"));
            }
        } else if set_topmost(w, true) {
            let _ = unsafe { SetPropW(w, PINNED, Some(HANDLE(1 as _))) };
            self.track(w);
            self.play(w!("Media\\Speech On.wav"));
        } else if !self.warned && win::out_of_reach(w) {
            self.warned = true;
            self.cx.warn_elevated("Always On Top", tr(
                "Windows of programs run as administrator cannot be pinned unless ToysRust also runs as administrator.",
                "Las ventanas de programas ejecutados como administrador no se pueden fijar si ToysRust no se ejecuta también como administrador.",
            ));
        }
        self.update_menu(w);
    }
    fn track(&mut self, w: HWND) {
        let thread = unsafe { GetWindowThreadProcessId(w, None) };
        let hooks = [EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_FOCUS, EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND];
        self.windows.retain(|p| p.hwnd != w);
        self.windows.push(Pinned { hwnd: w, border: None, opacity: None, _hooks: hooks.iter().filter_map(|e| WinEventHook::new(*e, thread)).collect() });
        self.update_foreground_hook();
        self.refresh(w);
    }
    fn update_foreground_hook(&mut self) {
        let want = self.in_menu || !self.windows.is_empty();
        if want != self.foreground.is_some() {
            self.foreground = want.then(|| WinEventHook::new(EVENT_SYSTEM_FOREGROUND, 0)).flatten();
        }
    }
    fn unpin(&mut self, w: HWND) -> bool {
        if let Some(i) = self.windows.iter().position(|p| p.hwnd == w) {
            self.windows.remove(i);
        }
        let _ = unsafe { RemovePropW(w, PINNED) };
        self.update_foreground_hook();
        set_topmost(w, false)
    }
    /// Forget windows that were closed or hidden; their DESTROY event is not reliable.
    fn prune(&mut self) {
        let gone: Vec<HWND> = self.windows.iter().map(|p| p.hwnd).filter(|w| !unsafe { IsWindowVisible(*w) }.as_bool()).collect();
        for w in gone {
            self.unpin(w);
        }
    }
    /// Creates, moves, redraws or removes the frame of `w` to match its current state.
    fn refresh(&mut self, w: HWND) {
        let show = self.frame && !unsafe { IsIconic(w) }.as_bool() && win::on_current_desktop(w);
        let Some(i) = self.windows.iter().position(|p| p.hwnd == w) else { return };
        if !show {
            self.windows[i].border = None;
            return;
        }
        if self.windows[i].border.is_none() {
            match Border::new() {
                Ok(b) => self.windows[i].border = Some(b),
                Err(e) => return log_err("always on top frame", Err(e)),
            }
        }
        let mut border = self.windows[i].border.take().unwrap();
        log_err("always on top frame", border.place(w, self.thickness, self.color(), self.round));
        self.windows[i].border = Some(border);
    }
    fn color(&self) -> Argb {
        let c = if self.use_accent { ui_color(UIColorType::Accent).unwrap_or(self.color) } else { self.color };
        Argb { a: (self.opacity * 255.) as u8, ..c }
    }
    fn step(&mut self, delta: i32) {
        let w = unsafe { GetForegroundWindow() };
        let Some(p) = self.windows.iter_mut().find(|p| p.hwnd == w) else { return };
        let percent = (Opacity::current(w) as i32 * 100 + 254) / 255;
        let Some(next) = step_opacity(percent, delta) else { return };
        if p.opacity.is_none() {
            p.opacity = Opacity::take(w);
        }
        let Some(o) = &p.opacity else { return };
        o.set((255 * next / 100) as u8);
        self.play(if delta > 0 { w!("Media\\Windows Hardware Insert.wav") } else { w!("Media\\Windows Hardware Remove.wav") });
    }

    // Optional "Always on top" entry in the title bar menu of other windows.

    fn owns_menu_item(menu: HMENU) -> bool {
        let mut mi = MENUITEMINFOW { cbSize: size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_DATA, ..Default::default() };
        unsafe { GetMenuItemInfoW(menu, MENU_ID, false, &mut mi) }.is_ok() && mi.dwItemData == MENU_TAG
    }
    fn update_menu(&self, w: HWND) {
        let menu = unsafe { GetSystemMenu(w, false) };
        if menu.is_invalid() {
            return;
        }
        let ours = Self::owns_menu_item(menu);
        if !self.in_menu {
            if ours {
                let _ = unsafe { RemoveMenu(menu, MENU_ID, MF_BYCOMMAND) };
            }
            return;
        }
        let mut text = sys::wide(crate::app::tr("Always on top", "Siempre visible"));
        let mi = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_STATE | MIIM_STRING | MIIM_DATA,
            fState: if is_pinned(w) { MFS_CHECKED } else { MFS_UNCHECKED },
            wID: MENU_ID,
            dwTypeData: PWSTR(text.as_mut_ptr()),
            dwItemData: MENU_TAG,
            ..Default::default()
        };
        unsafe {
            if ours {
                let _ = SetMenuItemInfoW(menu, MENU_ID, false, &mi);
            } else if GetMenuState(menu, MENU_ID, MF_BYCOMMAND) == u32::MAX {
                let _ = InsertMenuItemW(menu, SC_CLOSE, false, &mi);
            }
        }
    }
    fn win_event(&mut self, event: u32, w: HWND, object: i32, child: i32) {
        match event {
            EVENT_SYSTEM_MENUPOPUPSTART if object == OBJID_SYSMENU.0 => {
                self.menu_window = w;
                self.update_menu(w);
            }
            EVENT_OBJECT_INVOKED if self.in_menu && child == MENU_ID as i32 => {
                let target = [self.menu_window, w, unsafe { GetForegroundWindow() }];
                let has_item = |w: &HWND| !w.is_invalid() && Self::owns_menu_item(unsafe { GetSystemMenu(*w, false) });
                if let Some(w) = target.into_iter().find(has_item) {
                    self.toggle(w);
                }
            }
            EVENT_SYSTEM_FOREGROUND => {
                self.prune();
                if self.in_menu {
                    self.update_menu(w);
                }
                // Also covers switching virtual desktops.
                for w in self.windows.iter().map(|p| p.hwnd).collect::<Vec<_>>() {
                    self.refresh(w);
                }
            }
            EVENT_OBJECT_FOCUS => {
                // Some programs clear the topmost flag by themselves.
                for p in self.windows.iter().filter(|p| !is_topmost(p.hwnd)) {
                    set_topmost(p.hwnd, true);
                }
            }
            EVENT_SYSTEM_MINIMIZEEND if self.windows.iter().any(|p| p.hwnd == w) => {
                set_topmost(w, true);
                self.refresh(w);
            }
            EVENT_OBJECT_DESTROY | EVENT_OBJECT_HIDE if object == OBJID_WINDOW.0 => self.prune(),
            EVENT_OBJECT_LOCATIONCHANGE | EVENT_SYSTEM_MINIMIZESTART if object == OBJID_WINDOW.0 => self.refresh(w),
            _ => {}
        }
    }
}

impl Module for AlwaysOnTop {
    fn configure(&mut self, p: &Props) {
        self.pin = p.hotkey("hotkey", keys(true, true, false, false, b'T'));
        self.more = p.hotkey("increase-opacity-hotkey", keys(true, true, false, false, 0xBB));
        self.less = p.hotkey("decrease-opacity-hotkey", keys(true, true, false, false, 0xBD));
        self.frame = p.bool("frame-enabled", true);
        self.thickness = p.int("frame-thickness", 4, 1..=100);
        self.color = p.color("frame-color", "#0099cc");
        self.use_accent = p.bool("frame-accent-color", true);
        self.opacity = p.int("frame-opacity", 100, 0..=100) as f32 / 100.;
        self.round = p.bool("round-corners-enabled", true);
        self.sound = p.bool("sound-enabled", true);
        self.skip_games = p.bool("do-not-activate-on-game-mode", true);
        self.in_menu = p.bool("show-in-system-menu", false);
        self.excluded = p.excluded_apps();
        self.menu_hooks = if self.in_menu {
            [EVENT_SYSTEM_MENUPOPUPSTART, EVENT_OBJECT_INVOKED].iter().filter_map(|e| WinEventHook::new(*e, 0)).collect()
        } else {
            vec![]
        };
        self.update_foreground_hook();
        self.update_menu(unsafe { GetForegroundWindow() });
        if !std::mem::replace(&mut self.started, true) {
            // Windows still pinned by a previous run that did not exit cleanly.
            win::visible_windows().into_iter().filter(|w| is_pinned(*w)).for_each(|w| self.track(w));
        }
        for w in self.windows.iter().map(|p| p.hwnd).collect::<Vec<_>>() {
            if sys::is_excluded(w, &self.excluded) {
                self.unpin(w);
            } else {
                self.windows.iter_mut().filter_map(|p| p.border.as_mut()).for_each(|b| b.drawn = None);
                self.refresh(w);
            }
        }
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.pin, false), (1, self.more, true), (2, self.less, true)]
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Hotkey { id: 0, .. } => self.toggle(unsafe { GetForegroundWindow() }),
            Event::Hotkey { id: 1, .. } => self.step(10),
            Event::Hotkey { .. } => self.step(-10),
            Event::Win { event, hwnd, object, child } => self.win_event(event, hwnd, object, child),
            _ => {}
        }
    }
}

impl Drop for AlwaysOnTop {
    fn drop(&mut self) {
        for w in self.windows.iter().map(|p| p.hwnd).collect::<Vec<_>>() {
            self.unpin(w);
        }
    }
}
