use super::*;
use crate::{app::log_err, comp::ui_color, input::cycle::*, paint::Canvas, settings::Argb, sys, win, zones::Rect};
use std::{cell::RefCell, mem::take};
use windows::{
    UI::ViewManagement::UIColorType,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::Result,
};

const NEXT: u8 = 0;
const PREVIOUS: u8 = 1;
const PANEL: Argb = Argb { a: 0xF4, r: 0x20, g: 0x20, b: 0x22 };
const EDGE: Argb = Argb { a: 0x40, r: 255, g: 255, b: 255 };
const CARD: Argb = Argb { a: 255, r: 43, g: 43, b: 46 };
const CARD_SELECTED: Argb = Argb { a: 255, r: 58, g: 58, b: 62 };
const INK: Argb = Argb { a: 255, r: 207, g: 207, b: 207 };
const INK_SELECTED: Argb = Argb { a: 255, r: 255, g: 255, b: 255 };

thread_local! {
    /// Icons that programs have sent us but are not drawn yet.
    static ARRIVED: RefCell<Vec<(HWND, HICON)>> = const { RefCell::new(Vec::new()) };
}

/// A picture with titles and icons, and live previews that Windows draws over it.
struct View {
    hwnd: HWND,
    canvas: Canvas,
    layout: Layout,
    accent: Argb,
    windows: Vec<HWND>,
    icons: Vec<HICON>,
    selected: i32,
    previews: Vec<isize>,
}

impl View {
    fn new(windows: Vec<HWND>, selected: i32, work: Rect, scale: f64) -> Result<Self> {
        ARRIVED.take();
        let layout = Layout::new(work, windows.len() as i32, scale);
        let p = layout.panel;
        let canvas = Canvas::new(p.width(), p.height())?;
        let hwnd = sys::create_overlay(WS_EX_LAYERED | WS_EX_TOPMOST, RECT { left: p.left, top: p.top, right: p.right, bottom: p.bottom })?;
        let icons = windows.iter().map(|w| unsafe {
            for size in [ICON_BIG, ICON_SMALL2] {
                // The answer comes later: a busy program must not make us wait.
                let _ = SendMessageCallbackW(*w, WM_GETICON, WPARAM(size as usize), LPARAM(0), Some(icon_arrived), hwnd.0 as usize);
            }
            [GCLP_HICONSM, GCLP_HICON].iter().map(|i| HICON(GetClassLongPtrW(*w, *i) as *mut _)).find(|i| !i.is_invalid()).unwrap_or_default()
        }).collect();
        let accent = ui_color(UIColorType::Accent).unwrap_or(Argb { a: 255, r: 0, g: 120, b: 215 });
        let mut me = Self { hwnd, canvas, layout, accent, windows, icons, selected, previews: vec![] };
        me.draw()?;
        me.show_previews();
        Ok(me)
    }
    fn page(&self) -> std::ops::Range<i32> {
        let start = self.layout.page_start(self.selected);
        start..(start + self.layout.page).min(self.windows.len() as i32)
    }
    fn select(&mut self, i: i32) -> Result<()> {
        let before = self.page();
        self.selected = i;
        self.draw()?;
        if self.page() != before {
            self.show_previews();
        }
        Ok(())
    }
    fn draw(&self) -> Result<()> {
        let l = &self.layout;
        let s = |v| scaled(l.scale, v);
        let (page, radius, icon) = (self.page(), s(8) as f32, s(16));
        let tiles = || page.clone().map(|i| (i, l.tile(i - page.start)));
        let icon_at = |t: Rect| (t.left + s(12), t.top + (l.header - icon) / 2);
        self.canvas.draw(|c| {
            let all = Rect::new(0, 0, c.w, c.h);
            c.fill(all, radius, PANEL)?;
            c.outline(all, radius, s(1).max(1) as f32, EDGE)?;
            for (i, t) in tiles() {
                let on = i == self.selected;
                c.fill(t, radius, if on { CARD_SELECTED } else { CARD })?;
                let text = if self.icons[i as usize].is_invalid() { icon_at(t).0 } else { icon_at(t).0 + icon + s(8) };
                c.text(&sys::window_text(self.windows[i as usize]), Rect::new(text, t.top, t.right - s(12), t.top + l.header), 15. * l.scale as f32, false, if on { INK_SELECTED } else { INK })?;
                if on {
                    let gap = s(10);
                    c.outline(Rect::new(t.left - gap, t.top - gap, t.right + gap, t.bottom + gap), radius + gap as f32, s(3).max(2) as f32, self.accent)?;
                }
            }
            let pages = (self.windows.len() as i32 + l.page - 1) / l.page;
            if pages > 1 {
                c.text(&format!("{} / {pages}", page.start / l.page + 1), Rect::new(l.pad, c.h - l.pad, c.w - l.pad, c.h), 15. * l.scale as f32, true, INK)?;
            }
            Ok(())
        })?;
        for (i, t) in tiles().filter(|(i, _)| !self.icons[*i as usize].is_invalid()) {
            let (x, y) = icon_at(t);
            self.canvas.icon(self.icons[i as usize], x, y, icon);
        }
        self.canvas.present(self.hwnd, POINT { x: l.panel.left, y: l.panel.top })
    }
    fn show_previews(&mut self) {
        self.hide_previews();
        let page = self.page();
        for i in page.clone() {
            let (t, w) = (self.layout.tile(i - page.start), self.windows[i as usize]);
            // Previews are square, so leave room for the round corners of the card.
            let m = scaled(self.layout.scale, 3);
            let to = Rect::new(t.left + m, t.top + self.layout.header, t.right - m, t.bottom - m);
            let _ = unsafe { self.preview(w, to) };
        }
    }
    unsafe fn preview(&mut self, w: HWND, to: Rect) -> Result<()> {
        unsafe {
            let id = DwmRegisterThumbnail(self.hwnd, w)?;
            self.previews.push(id);
            let mut r = RECT::default();
            let inside = !IsIconic(w).as_bool() && GetClientRect(w, &mut r).is_ok() && r.right > 0 && r.bottom > 0;
            let from = if inside {
                let (x, y) = ((r.right / 4).min(2), (r.bottom / 4).min(2));
                Rect::new(x, y, r.right - x, r.bottom - y)
            } else {
                let size = DwmQueryThumbnailSourceSize(id)?;
                Rect::new(0, 0, size.cx, size.cy)
            };
            let win = |r: Rect| RECT { left: r.left, top: r.top, right: r.right, bottom: r.bottom };
            DwmUpdateThumbnailProperties(id, &DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: win(to),
                rcSource: win(cover(to, from)),
                opacity: 255,
                fVisible: true.into(),
                fSourceClientAreaOnly: inside.into(),
            })
        }
    }
    fn hide_previews(&mut self) {
        for id in take(&mut self.previews) {
            let _ = unsafe { DwmUnregisterThumbnail(id) };
        }
    }
    fn take_icons(&mut self) -> Result<()> {
        let new = ARRIVED.take();
        for (w, icon) in &new {
            if let Some(i) = self.windows.iter().position(|x| x == w) {
                self.icons[i] = *icon;
            }
        }
        if new.is_empty() { Ok(()) } else { self.draw() }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.hide_previews();
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

unsafe extern "system" fn icon_arrived(w: HWND, _: u32, view: usize, icon: LRESULT) {
    if icon.0 != 0 {
        ARRIVED.with_borrow_mut(|a| a.push((w, HICON(icon.0 as *mut _))));
        sys::push(Event::Repaint(HWND(view as *mut _)));
    }
}

/// Whether Alt+Tab would show it.
fn in_alt_tab(w: HWND) -> bool {
    if win::dwm::<u32>(w, DWMWA_CLOAKED).is_some_and(|c| c != 0) {
        return false;
    }
    // A window with dialogs is represented by the last one that was active.
    let mut top = unsafe { GetAncestor(w, GA_ROOTOWNER) };
    loop {
        let popup = unsafe { GetLastActivePopup(top) };
        if popup == top || unsafe { IsWindowVisible(popup) }.as_bool() {
            break;
        }
        top = popup;
    }
    let ex = win::ex_style(w);
    top == w && (!ex.contains(WS_EX_TOOLWINDOW) || ex.contains(WS_EX_APPWINDOW))
}

pub struct WindowCycle {
    cx: Cx,
    keys: [Hotkey; 2],
    hold: Hotkey,
    view: Option<View>,
}

impl WindowCycle {
    pub fn new(cx: Cx) -> Self {
        Self { cx, keys: Default::default(), hold: Hotkey::default(), view: None }
    }
    fn step(&mut self, id: u8) -> Result<()> {
        let by = if id == NEXT { 1 } else { -1 };
        if let Some(v) = &mut self.view {
            return v.select((v.selected + by).rem_euclid(v.windows.len() as i32));
        }
        let front = unsafe { GetForegroundWindow() };
        let app = sys::process_path(front).to_lowercase();
        if app.is_empty() {
            return Ok(());
        }
        let windows: Vec<_> = win::visible_windows().into_iter().filter(|w| in_alt_tab(*w) && sys::process_path(*w).to_lowercase() == app).collect();
        if windows.len() < 2 {
            return Ok(());
        }
        let current = windows.iter().position(|w| *w == front).unwrap_or(0) as i32;
        let (mut mi, mut dpi, mut same) = (MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() }, 96, 96);
        unsafe {
            let monitor = MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(monitor, &mut mi);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
        }
        let (r, count) = (mi.rcWork, windows.len() as i32);
        let view = View::new(windows, (current + by).rem_euclid(count), Rect::new(r.left, r.top, r.right, r.bottom), dpi as f64 / 96.)?;
        let _ = unsafe { ShowWindow(view.hwnd, SW_SHOWNOACTIVATE) };
        self.view = Some(view);
        self.hold = hold(self.keys[id as usize]);
        sys::take_key(Some(VK_ESCAPE));
        // Only while open. A key release can go unnoticed, for instance over an administrator's window.
        sys::set_timer(self.cx.timer(0), 25);
        Ok(())
    }
    fn close(&mut self) -> Option<View> {
        sys::kill_timer(self.cx.timer(0));
        self.view.take().inspect(|_| sys::take_key(None))
    }
}

impl Module for WindowCycle {
    fn configure(&mut self, p: &Props) {
        self.close();
        let read = |name, default: Hotkey| Some(p.hotkey(name, default)).filter(|k| k.key != 0 && (k.win || k.ctrl || k.shift || k.alt)).unwrap_or(default);
        let backtick = VK_OEM_3.0 as u8;
        self.keys = [read("next_window_shortcut", keys(false, false, false, true, backtick)), read("previous_window_shortcut", keys(false, false, true, true, backtick))];
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(NEXT, self.keys[0], true), (PREVIOUS, self.keys[1], true)]
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Hotkey { id, .. } => log_err("alt window cycle", self.step(id)),
            Event::Key { vk, down: true } if vk == VK_ESCAPE.0 as u32 => drop(self.close()),
            Event::DisplayChange => drop(self.close()),
            Event::Repaint(w) => {
                if let Some(v) = self.view.as_mut().filter(|v| v.hwnd == w) {
                    log_err("alt window cycle", v.take_icons());
                }
            }
            Event::Timer(t) if t == self.cx.timer(0) => {
                let down = Hotkey { win: sys::win_down(), ctrl: sys::is_down(VK_CONTROL), shift: sys::is_down(VK_SHIFT), alt: sys::is_down(VK_MENU), key: 0 };
                if !still_held(self.hold, down)
                    && let Some(v) = self.close()
                {
                    let chosen = v.windows[v.selected as usize];
                    drop(v);
                    if unsafe { IsWindow(Some(chosen)) }.as_bool() {
                        win::activate(chosen);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Drop for WindowCycle {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paint::snapshot;
    use windows::core::w;

    /// `cargo test --lib -- --ignored pictures`, then look at target/pictures.
    #[test]
    #[ignore = "opens windows off screen to look at them"]
    fn pictures_of_the_switcher() {
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }.unwrap();
        sys::create_host().unwrap();
        let icon = unsafe { LoadIconW(None, IDI_WARNING) }.unwrap();
        let windows: Vec<HWND> = (0..9).map(|i| {
            let (w, h) = if i % 3 == 1 { (300, 700) } else { (900, 500) };
            let hwnd = sys::create_overlay(WS_EX_LAYERED, RECT { left: -30_000, top: 0, right: w - 30_000, bottom: h }).unwrap();
            let c = Canvas::new(w, h).unwrap();
            c.draw(|c| {
                c.fill(Rect::new(0, 0, w, h), 0., CARD_SELECTED)?;
                c.fill(Rect::new(40, 40, w - 40, h - 40), 30., Argb { a: 255, r: 240, g: 190, b: 20 * i as u8 })?;
                c.text("Preview", Rect::new(0, 0, w, h), 60., true, INK_SELECTED)
            }).unwrap();
            c.present(hwnd, POINT { x: -30_000, y: 0 }).unwrap();
            unsafe {
                SetWindowTextW(hwnd, w!("A document with a long name that does not fit - Editor")).unwrap();
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            hwnd
        }).collect();
        for (name, count, selected, scale) in [("cycle", 3, 1, 1.), ("cycle-pages", 9, 7, 1.5)] {
            let mut v = View::new(windows[..count].to_vec(), 0, Rect::new(-20_000, 0, -18_080, 1040), scale).unwrap();
            v.icons.fill(icon);
            let _ = unsafe { ShowWindow(v.hwnd, SW_SHOWNOACTIVATE) };
            v.select(selected).unwrap();
            snapshot(v.hwnd, name);
        }
        windows.iter().for_each(|w| drop(unsafe { DestroyWindow(*w) }));
    }
}
