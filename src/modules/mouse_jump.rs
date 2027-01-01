use super::*;
use super::Event;
use crate::{app::log_err, input::jump::*, paint::Canvas, settings::Argb, sys::{self, WinEventHook}, zones::Rect};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::Result,
};

fn win(r: Rect) -> RECT {
    RECT { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
}

/// `GetSysColor`, for the colors the settings name.
pub fn system_color(n: i32) -> Argb {
    let v = unsafe { GetSysColor(SYS_COLOR_INDEX(n)) };
    Argb { a: 255, r: v as u8, g: (v >> 8) as u8, b: (v >> 16) as u8 }
}

/// The window's picture, with placeholders where the screens will go.
pub fn draw(style: &Style, l: &Layout) -> Result<Canvas> {
    let canvas = Canvas::new(l.size.0, l.size.1)?;
    let b = style.border;
    let moved = |r: Rect| Rect::new(r.left + b, r.top + b, r.right + b, r.bottom + b);
    canvas.draw(|c| {
        let all = Rect::new(0, 0, c.w, c.h);
        c.fill(all, b as f32, style.border_color)?;
        bevel(c, all, style.border_depth.min(b / 2))?;
        c.gradient(moved(Rect::new(0, 0, l.pane.0, l.pane.1)), style.background)?;
        for s in &l.screens {
            c.fill(moved(s.bezel), 0., style.bezel_color)?;
            bevel(c, moved(s.bezel), style.bezel_depth.min(style.bezel / 2))?;
            c.fill(moved(s.content), 0., style.screen)?;
        }
        Ok(())
    })?;
    Ok(canvas)
}
/// Light from the top left.
fn bevel(c: &Canvas, r: Rect, depth: i32) -> Result<()> {
    for i in 0..depth {
        let a = (0x44 * (depth - i) / depth) as u8;
        let (light, shade) = (Argb { a, r: 255, g: 255, b: 255 }, Argb { a, r: 0, g: 0, b: 0 });
        let (l, t, right, bottom) = (r.left + i, r.top + i, r.right - i, r.bottom - i);
        c.fill(Rect::new(l, t, right - 1, t + 1), 0., light)?;
        c.fill(Rect::new(l, t + 1, l + 1, bottom - 1), 0., light)?;
        c.fill(Rect::new(l + 1, bottom - 1, right, bottom), 0., shade)?;
        c.fill(Rect::new(right - 1, t + 1, right, bottom - 1), 0., shade)?;
    }
    Ok(())
}
/// Shrinks what `from` shows of each screen into its place.
pub fn capture(canvas: &Canvas, l: &Layout, border: i32, displays: &[Rect], from: HDC) {
    unsafe {
        SetStretchBltMode(canvas.dc, HALFTONE);
        for (s, d) in l.screens.iter().zip(displays) {
            let c = s.content;
            let to = Rect::new(c.left + border, c.top + border, c.right + border, c.bottom + border);
            if StretchBlt(canvas.dc, to.left, to.top, to.width(), to.height(), Some(from), d.left, d.top, d.width(), d.height(), SRCCOPY).as_bool() {
                canvas.make_opaque(to);
            }
        }
    }
}

struct View {
    hwnd: HWND,
    origin: (i32, i32),
    layout: Layout,
    displays: Vec<Rect>,
    primary: usize,
    current: usize,
    _foreground: Option<WinEventHook>,
}

impl View {
    fn new(style: &Style) -> Result<Self> {
        let at = sys::cursor();
        let monitors = sys::monitors();
        let displays: Vec<Rect> = monitors.iter().map(|(_, m)| Rect::new(m.rcMonitor.left, m.rcMonitor.top, m.rcMonitor.right, m.rcMonitor.bottom)).collect();
        let primary = monitors.iter().position(|(_, m)| m.dwFlags & MONITORINFOF_PRIMARY != 0).unwrap_or(0);
        let under = sys::monitor_rect(at);
        let current = displays.iter().position(|d| win(*d) == under).unwrap_or(primary);
        let active = Rect::new(under.left, under.top, under.right, under.bottom);
        let layout = layout(style, &displays, active);
        let origin = position(layout.size, (at.x, at.y), active);
        let canvas = draw(style, &layout)?;
        let screen = unsafe { GetDC(None) };
        capture(&canvas, &layout, style.border, &displays, screen);
        unsafe { ReleaseDC(None, screen) };
        let r = Rect::new(origin.0, origin.1, origin.0 + layout.size.0, origin.1 + layout.size.1);
        let hwnd = sys::create_overlay(WS_EX_LAYERED | WS_EX_TOPMOST, win(r))?;
        let me = Self { hwnd, origin, layout, displays, primary, current, _foreground: WinEventHook::new(EVENT_SYSTEM_FOREGROUND, 0) };
        canvas.present(hwnd, POINT { x: origin.0, y: origin.1 })?;
        sys::catch_pointer(hwnd, IDC_ARROW);
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        Ok(me)
    }
    fn inside(&self, p: POINT) -> bool {
        let (x, y) = (p.x - self.origin.0, p.y - self.origin.1);
        (0..self.layout.size.0).contains(&x) && (0..self.layout.size.1).contains(&y)
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

/// Moves the pointer there, and lets programs know that it moved.
fn jump((x, y): (i32, i32)) {
    for _ in 0..2 {
        // Between screens of different scaling the first try can fall short.
        let _ = unsafe { SetCursorPos(x, y) };
        if sys::cursor() == (POINT { x, y }) {
            break;
        }
    }
    sys::send_all(&[sys::Input::Mouse(MOUSEEVENTF_MOVE)]);
}

/// Keys and clicks come through the hooks, so the window never takes the focus from anybody.
pub struct MouseJump {
    cx: Cx,
    hotkey: Hotkey,
    settings: serde_json::Value,
    view: Option<View>,
}

impl MouseJump {
    pub fn new(cx: Cx) -> Self {
        Self { cx, hotkey: Hotkey::default(), settings: Default::default(), view: None }
    }
    fn style(&self) -> Style {
        style(&self.settings, &system_color)
    }
    fn open(&mut self) {
        // The old one must be gone from the screen before we photograph it.
        if self.view.is_some() {
            self.close();
            let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
        }
        match View::new(&self.style()) {
            Ok(v) => {
                self.listen(&v);
                self.view = Some(v);
            }
            Err(e) => log_err("mouse jump", Err(e)),
        }
    }
    /// Keeps from programs the keys we use and the clicks on the preview, press and release alike.
    fn listen(&self, v: &View) {
        let mut taken = 0u128;
        sys::filter_keys(self.cx.index, Some(Box::new(move |info, down| {
            let vk = info.vkCode;
            if !is_ours(vk) {
                return false;
            }
            let bit = 1u128 << vk;
            if down {
                taken |= bit;
                sys::push(Event::Key { vk, down });
                return true;
            }
            let was = taken & bit != 0;
            taken &= !bit;
            was
        })));
        let r = win(Rect::new(v.origin.0, v.origin.1, v.origin.0 + v.layout.size.0, v.origin.1 + v.layout.size.1));
        let mut held = 0u8;
        sys::filter_mouse(self.cx.index, Some(Box::new(move |msg, info| {
            let (bit, down) = match msg {
                WM_LBUTTONDOWN => (1, true),
                WM_RBUTTONDOWN => (2, true),
                WM_LBUTTONUP => (1, false),
                WM_RBUTTONUP => (2, false),
                _ => return false,
            };
            if down {
                let inside = (r.left..r.right).contains(&info.pt.x) && (r.top..r.bottom).contains(&info.pt.y);
                held |= if inside { bit } else { 0 };
                return inside;
            }
            let was = held & bit != 0;
            held &= !bit;
            was
        })));
    }
    fn close(&mut self) {
        if self.view.take().is_some() {
            sys::filter_keys(self.cx.index, None);
            sys::filter_mouse(self.cx.index, None);
        }
    }
    fn jump_and_close(&mut self, to: (i32, i32)) {
        self.close();
        jump(to);
    }
}

impl Module for MouseJump {
    fn configure(&mut self, p: &Props) {
        self.close();
        let default = Hotkey { win: true, shift: true, key: b'D', ..Default::default() };
        self.hotkey = p.hotkey("activation_shortcut", default);
        if self.hotkey.key == 0 {
            self.hotkey = default;
        }
        self.settings = p.0.clone();
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false)]
    }
    fn event(&mut self, ev: &Event) {
        if let Event::Hotkey { .. } = ev {
            return self.open();
        }
        let Some(v) = &mut self.view else { return };
        match *ev {
            Event::Key { vk, down: true } if vk == VK_ESCAPE.0 as u32 => self.close(),
            Event::Key { vk, down: true } => {
                if let Some(d) = chosen(vk, v.displays.len(), v.primary, v.current).map(|i| v.displays[i]) {
                    self.jump_and_close(((d.left + d.right) / 2, (d.top + d.bottom) / 2));
                }
            }
            Event::Mouse { msg: WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN, pt, .. } if !v.inside(pt) => self.close(),
            Event::Mouse { msg: WM_RBUTTONUP, pt, .. } if v.inside(pt) => self.close(),
            Event::Mouse { msg: WM_LBUTTONUP, pt, .. } if v.inside(pt) => {
                let b = self.style().border;
                let Some(v) = &self.view else { return };
                if let Some(to) = click(&v.layout, &v.displays, (pt.x - v.origin.0 - b, pt.y - v.origin.1 - b)) {
                    self.jump_and_close(to);
                }
            }
            Event::Win { event: EVENT_SYSTEM_FOREGROUND, .. } | Event::SessionLock(true) | Event::DisplayChange => self.close(),
            _ => {}
        }
    }
}

impl Drop for MouseJump {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::snapshot;
    use windows::Win32::UI::HiDpi::*;

    /// `cargo test --lib -- --ignored pictures`. Without photographs of the real screens.
    #[test]
    #[ignore = "opens windows off screen to look at them"]
    fn pictures_of_the_preview() {
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }.unwrap();
        sys::create_host().unwrap();
        let displays = [Rect::new(-1920, 0, 0, 1080), Rect::new(0, 0, 2560, 1440)];
        let blue = Argb { a: 255, r: 0, g: 120, b: 215 };
        for (name, style) in [("jump", Style::bezelled((1600, 1200), blue)), ("jump-compact", Style::compact((800, 600), blue))] {
            let l = layout(&style, &displays, displays[1]);
            let canvas = draw(&style, &l).unwrap();
            let hwnd = sys::create_overlay(WS_EX_LAYERED, RECT { left: -20_000, top: 0, right: l.size.0 - 20_000, bottom: l.size.1 }).unwrap();
            canvas.present(hwnd, POINT { x: -20_000, y: 0 }).unwrap();
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            snapshot(hwnd, name);
            unsafe { DestroyWindow(hwnd) }.unwrap();
        }
    }
}
