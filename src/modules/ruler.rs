//! Screen Ruler. A toolbar, and while one of its tools is active a transparent window over every screen.
//! Normally the screen under the pointer is captured once and stays frozen; with continuous capture a
//! thread reads only the row and the column of the pointer.
use super::*;
use crate::sys::Event;
use crate::{app::{log_err, tr}, comp::*, logic::RectF, measure::{Density, Tolerance, Tool, Unit, edges, label_box, start}, settings::Argb, sys::{self, Monitor, inside}, win, zones::Rect};
use std::{sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU8, Ordering::Relaxed}}, thread, time::Duration};
use windows::{
    UI::{Color, Composition::*, ViewManagement::UIColorType},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{Controls::WM_MOUSELEAVE, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};
use windows_numerics::Vector3;

const T_TIP: usize = 0;
/// Posted by the capturing thread.
const T_FOUND: usize = 1;
const TOLERANCE_STEP: i32 = 15;
/// Toolbar size, at 96 dpi.
const BAR: (f32, f32) = (216., 50.);
const BUTTON: f32 = 32.;
const CLOSE: usize = 4;
const TOOLS: [Tool; CLOSE] = [Tool::Bounds, Tool::Cross, Tool::Horizontal, Tool::Vertical];

fn rgb(a: u8, v: u8) -> Argb {
    Argb { a, r: v, g: v, b: v }
}

// ---- screen capture ------------------------------------------------------

/// Pixels copied from the screen.
struct Shot {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *const u32,
    size: (i32, i32),
}
impl Shot {
    fn new(w: i32, h: i32) -> Result<Self> {
        unsafe {
            let header = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(None, &BITMAPINFO { bmiHeader: header, ..Default::default() }, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            Ok(Self { dc, bmp, old: SelectObject(dc, bmp.into()), bits: bits as *const u32, size: (w, h) })
        }
    }
    fn grab(&self, x: i32, y: i32) -> bool {
        unsafe {
            let screen = GetDC(None);
            let ok = BitBlt(self.dc, 0, 0, self.size.0, self.size.1, Some(screen), x, y, SRCCOPY).is_ok();
            ReleaseDC(None, screen);
            let _ = GdiFlush();
            ok
        }
    }
    fn pixel(&self, x: i32, y: i32) -> u32 {
        assert!((0..self.size.0).contains(&x) && (0..self.size.1).contains(&y));
        // The top byte is not a color and GDI does not define it.
        unsafe { *self.bits.add((y * self.size.0 + x) as usize) | 0xFF00_0000 }
    }
}
impl Drop for Shot {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// What a screen looked like, shown over it while it is being measured.
struct Frozen {
    shot: Shot,
    hwnd: HWND,
}
impl Frozen {
    fn new(m: &Monitor) -> Result<Self> {
        let shot = Shot::new(m.area.right - m.area.left, m.area.bottom - m.area.top)?;
        if !shot.grab(m.area.left, m.area.top) {
            return Err(Error::from_thread());
        }
        Ok(Self { shot, hwnd: sys::create_overlay(WS_EX_TOPMOST, m.area)? })
    }
    fn paint(&self) {
        unsafe {
            let dc = GetDC(Some(self.hwnd));
            let _ = BitBlt(dc, 0, 0, self.shot.size.0, self.shot.size.1, Some(self.shot.dc), 0, 0, SRCCOPY);
            ReleaseDC(Some(self.hwnd), dc);
        }
    }
}
impl Drop for Frozen {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

type Found = (usize, Rect);

/// Thread of the continuous capture. Reading the screen waits for the next frame, hence the thread.
struct Watcher {
    stop: Arc<AtomicBool>,
    tolerance: Arc<AtomicU8>,
    found: Arc<Mutex<Option<Found>>>,
}
impl Watcher {
    fn new(screens: Vec<RECT>, avoid: RECT, t: Tolerance, timer: usize) -> Self {
        let me = Self { stop: Default::default(), tolerance: Arc::new(t.value.into()), found: Default::default() };
        let (stop, tolerance, found, host) = (me.stop.clone(), me.tolerance.clone(), me.found.clone(), sys::host().0 as isize);
        thread::spawn(move || {
            let mut strips: Option<(usize, Shot, Shot)> = None;
            let mut last = None;
            while !stop.load(Relaxed) {
                thread::sleep(Duration::from_millis(11));
                let pt = sys::cursor();
                let Some(i) = screens.iter().position(|r| inside(r, pt)).filter(|_| !inside(&avoid, pt)) else { continue };
                let area = screens[i];
                let size = (area.right - area.left, area.bottom - area.top);
                if strips.as_ref().is_none_or(|s| s.0 != i) {
                    let (Ok(row), Ok(column)) = (Shot::new(size.0, 1), Shot::new(1, size.1)) else { return };
                    strips = Some((i, row, column));
                }
                let (_, row, column) = strips.as_ref().unwrap();
                let at = (pt.x - area.left, pt.y - area.top);
                let (x, y) = start(size, at);
                if !(row.grab(area.left, area.top + y) && column.grab(area.left + x, area.top)) {
                    continue;
                }
                let t = Tolerance { value: tolerance.load(Relaxed), ..t };
                let now = Some((i, edges(size, at, t, |px, py| if py == y { row.pixel(px, 0) } else { column.pixel(0, py) })));
                if now != last {
                    last = now;
                    *found.lock().unwrap() = now;
                    let _ = unsafe { PostMessageW(Some(HWND(host as *mut _)), WM_TIMER, WPARAM(timer), LPARAM(0)) };
                }
            }
        });
        me
    }
}
impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

// ---- measurements on screen ----------------------------------------------

#[derive(Clone, Copy)]
struct Theme {
    line: Argb,
    ink: Argb,
    back: Argb,
    border: Argb,
}
impl Theme {
    fn new(line: Argb, dark: bool) -> Self {
        let (ink, back) = if dark { (rgb(255, 255), rgb(237, 43)) } else { (rgb(255, 0), rgb(237, 245)) };
        Self { line, ink, back, border: rgb(102, 112) }
    }
}

struct Label {
    text: String,
    visual: ContainerVisual,
    size: (f32, f32),
    line: f32,
}
impl Label {
    /// `size` is that of the text alone. The multiplication signs are dimmed.
    fn new(c: &Compositor, text: String, t: &Theme, scale: f32) -> Result<Self> {
        let visual = c.CreateContainerVisual()?;
        let faint = Argb { a: 64, ..t.ink };
        let mut rows = vec![];
        for row in text.split('\n') {
            let mut parts = vec![];
            for part in row.split_inclusive("× ") {
                let (number, cross) = part.strip_suffix("× ").map_or((part, ""), |n| (n, "× "));
                for (s, ink) in [(number, t.ink), (cross, faint)] {
                    if !s.is_empty() {
                        parts.push(Text::new(c, s, 14. * scale, 400, ink, f32::MAX)?);
                    }
                }
            }
            rows.push(parts);
        }
        let line = rows[0][0].height;
        let width = |parts: &[Text]| parts.iter().map(|p| p.width).sum::<f32>();
        let size = (rows.iter().map(|r| width(r)).fold(0., f32::max), line * rows.len() as f32);
        let b = label_box(size, line, (0., 0.), None, scale);

        let shadow = c.CreateDropShadow()?;
        shadow.SetBlurRadius(18.)?;
        shadow.SetOffset(Vector3 { x: 5. * scale, y: 5. * scale, z: 0. })?;
        shadow.SetColor(Color { A: 255, R: 0, G: 0, B: 0 })?;
        shadow.SetOpacity(0.4)?;
        let caster = c.CreateSpriteVisual()?;
        caster.SetSize(v2(b.w, b.h))?;
        caster.SetShadow(&shadow)?;
        visual.Children()?.InsertAtTop(&caster)?;
        let panel = Panel::new(c, (b.w, b.h), 4. * scale, t.back, Some((t.border, scale)))?;
        visual.Children()?.InsertAtTop(&panel.visual)?;
        for (i, parts) in rows.iter().enumerate() {
            let mut x = (b.w - width(parts)) / 2.;
            for p in parts {
                p.visual.SetOffset(Vector3 { x, y: line * (0.25 + i as f32), z: 0. })?;
                visual.Children()?.InsertAtTop(&p.visual)?;
                x += p.width;
            }
        }
        Ok(Self { text, visual, size, line })
    }
}

/// The drawing of one measurement.
struct Marks {
    layer: ContainerVisual,
    lines: Vec<SpriteVisual>,
    label: Option<Label>,
}
impl Marks {
    fn new(v: &Overlay) -> Result<Self> {
        let layer = v.c.CreateContainerVisual()?;
        v.root.Children()?.InsertAtTop(&layer)?;
        Ok(Self { layer, lines: vec![], label: None })
    }
    fn draw(&mut self, v: &Overlay, t: &Theme, lines: &[RectF], text: String, scale: f32, place: impl Fn(&Label) -> RectF) -> Result<()> {
        let below = self.layer.Children()?;
        while self.lines.len() < lines.len() {
            let s = v.c.CreateSpriteVisual()?;
            s.SetBrush(&v.c.CreateColorBrushWithColor(color(t.line))?)?;
            below.InsertAtBottom(&s)?;
            self.lines.push(s);
        }
        for (s, l) in self.lines.iter().zip(lines) {
            v.fill(s, l.x, l.y, l.w, l.h)?;
        }
        if self.label.as_ref().is_none_or(|l| l.text != text) {
            let new = Label::new(&v.c, text, t, scale)?;
            if let Some(old) = self.label.take() {
                below.Remove(&old.visual)?;
            }
            below.InsertAtTop(&new.visual)?;
            self.label = Some(new);
        }
        let l = self.label.as_ref().unwrap();
        let b = place(l);
        l.visual.SetOffset(Vector3 { x: b.x.round(), y: b.y.round(), z: 0. })?;
        self.layer.SetIsVisible(true)
    }
}

/// Size of a pixel in millimetres, if the screen knows its own size.
fn pixel_mm(m: &Monitor) -> Option<f32> {
    unsafe {
        let device = PCWSTR(m.device.as_ptr());
        let dc = CreateDCW(None, device, None, None);
        let mm = GetDeviceCaps(Some(dc), HORZSIZE);
        let _ = DeleteDC(dc);
        let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        let ok = EnumDisplaySettingsExW(device, ENUM_CURRENT_SETTINGS, &mut mode, EDS_RAWMODE).as_bool();
        (ok && mm > 0 && mode.dmPelsWidth > 0).then_some(mm as f32 / mode.dmPelsWidth as f32)
    }
}

/// One screen while a tool is active. Points are relative to it.
struct Screen {
    m: Monitor,
    density: Density,
    // Before the overlay, which goes on top of it.
    frozen: Option<Frozen>,
    view: Overlay,
    live: Marks,
    /// What `live` shows, if anything, and from which point.
    now: Option<(Rect, (i32, i32))>,
    drag: Option<(i32, i32)>,
    /// Kept with Shift.
    saved: Vec<(Rect, Marks)>,
}

impl Screen {
    fn new(m: Monitor) -> Result<Self> {
        let view = Overlay::panel(WS_EX_NOACTIVATE, m.area)?;
        let hide_in_peek = BOOL(1);
        let _ = unsafe { DwmSetWindowAttribute(view.hwnd, DWMWA_EXCLUDED_FROM_PEEK, &hide_in_peek as *const _ as *const _, 4) };
        let density = Density { mm: pixel_mm(&m), dpi: m.scale * 96. };
        Ok(Self { density, live: Marks::new(&view)?, view, m, frozen: None, now: None, drag: None, saved: vec![] })
    }
    fn size(&self) -> (i32, i32) {
        (self.m.area.right - self.m.area.left, self.m.area.bottom - self.m.area.top)
    }
    fn local(&self, pt: POINT) -> (i32, i32) {
        (pt.x - self.m.area.left, pt.y - self.m.area.top)
    }
    fn draw(&mut self, o: &Options, tool: Tool, rect: Rect, at: (i32, i32)) -> Result<()> {
        self.now = Some((rect, at));
        let (scale, size) = (self.m.scale, self.size());
        let near = |l: &Label| label_box(l.size, l.line, (at.0 as f32, at.1 as f32), Some(size), scale);
        self.live.draw(&self.view, &o.theme, &tool.lines(&rect, at, o.feet), tool.label(&rect, self.density, o.unit), scale, near)
    }
    /// Keeps the current measurement on screen.
    fn save(&mut self, tool: Tool) -> Result<()> {
        let Some((rect, _)) = self.now.take() else { return Ok(()) };
        let marks = std::mem::replace(&mut self.live, Marks::new(&self.view)?);
        if let (Tool::Bounds, Some(l)) = (tool, &marks.label) {
            let middle = (rect.left as f32 + (rect.width() + 1) as f32 / 2., rect.top as f32 + (rect.height() + 1) as f32 / 2.);
            let b = label_box(l.size, l.line, middle, None, self.m.scale);
            l.visual.SetOffset(Vector3 { x: b.x.round(), y: b.y.round(), z: 0. })?;
        }
        self.saved.push((rect, marks));
        Ok(())
    }
    fn clear(&mut self) {
        self.now = None;
        let _ = self.live.layer.SetIsVisible(false);
        if let Some(f) = &self.frozen {
            let _ = unsafe { ShowWindow(f.hwnd, SW_HIDE) };
        }
    }
    fn forget_saved(&mut self) {
        for (_, m) in self.saved.drain(..) {
            let _ = self.view.root.Children().and_then(|c| c.Remove(&m.layer));
        }
    }
}

struct Session {
    wheel: crate::logic::Notches,
    tool: Tool,
    tolerance: Tolerance,
    screens: Vec<Screen>,
    /// Screen with the pointer.
    current: Option<usize>,
    watcher: Option<Watcher>,
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = unsafe { ClipCursor(None) };
    }
}

impl Session {
    /// Follows the pointer. Over the toolbar everything hides.
    fn track(&mut self, o: &Options, bar: &RECT) -> Result<()> {
        let pt = sys::cursor();
        let over = self.screens.iter().position(|s| inside(&s.m.area, pt));
        let now = over.filter(|_| !inside(bar, pt));
        if let Some(i) = over {
            self.screens[i].view.root.SetIsVisible(now.is_some())?;
        }
        if now != self.current {
            if let Some(i) = self.current {
                self.screens[i].clear();
            }
            self.current = now;
        }
        let Some(s) = now.map(|i| &mut self.screens[i]) else { return Ok(()) };
        let at = s.local(pt);
        if self.tool == Tool::Bounds {
            let Some(from) = s.drag else { return Ok(()) };
            let rect = Rect::new(from.0.min(at.0), from.1.min(at.1), from.0.max(at.0), from.1.max(at.1));
            return s.draw(o, self.tool, rect, at);
        }
        if self.watcher.is_some() {
            // Only the lines move; the thread tells when the edges change.
            return s.now.map_or(Ok(()), |(rect, _)| s.draw(o, self.tool, rect, at));
        }
        if s.frozen.is_none() {
            s.frozen = Some(Frozen::new(&s.m)?);
        }
        let f = s.frozen.as_ref().unwrap();
        if s.now.is_none() {
            // Right below our own window.
            let _ = unsafe { SetWindowPos(f.hwnd, Some(s.view.hwnd), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW) };
            f.paint();
        }
        let rect = edges(s.size(), at, self.tolerance, |x, y| f.shot.pixel(x, y));
        s.draw(o, self.tool, rect, at)
    }
    fn found(&mut self, o: &Options) -> Result<()> {
        let Some((i, rect)) = self.watcher.as_ref().and_then(|w| w.found.lock().unwrap().take()) else { return Ok(()) };
        if self.current != Some(i) {
            return Ok(());
        }
        let s = &mut self.screens[i];
        s.draw(o, self.tool, rect, s.local(sys::cursor()))
    }
    fn copy(&self, unit: Unit) {
        let all = self.screens.iter().flat_map(|s| s.saved.iter().map(|(r, _)| r).chain(s.now.as_ref().map(|(r, _)| r)).map(|r| self.tool.plain(r, s.density, unit)));
        let text = all.collect::<Vec<_>>().join("\n");
        if !text.is_empty() && !sys::set_clipboard(&text) {
            log_err("screen ruler", Err("clipboard is in use by another program"));
        }
    }
    /// Mouse and wheel over a screen. Returns false when the tool has finished.
    fn mouse(&mut self, o: &Options, bar: &RECT, hwnd: HWND, msg: u32, wp: usize) -> Result<bool> {
        let Some(i) = self.screens.iter().position(|s| s.view.hwnd == hwnd) else { return Ok(true) };
        let bounds = self.tool == Tool::Bounds;
        match msg {
            WM_MOUSEWHEEL if !bounds => {
                let step = self.wheel.turn((wp >> 16) as i16 as i32) * TOLERANCE_STEP;
                self.tolerance.value = (self.tolerance.value as i32 + step).clamp(0, 255) as u8;
                if let Some(w) = &self.watcher {
                    w.tolerance.store(self.tolerance.value, Relaxed);
                }
            }
            WM_LBUTTONDOWN if bounds => {
                let s = &mut self.screens[i];
                s.drag = Some(s.local(sys::cursor()));
                unsafe {
                    SetCapture(hwnd);
                    let _ = ClipCursor(Some(&s.m.area));
                }
                sys::panel_cursor(hwnd, None);
            }
            WM_LBUTTONUP if !bounds || self.screens[i].drag.is_some() => {
                self.track(o, bar)?;
                self.copy(o.unit);
                let keep = sys::is_down(VK_SHIFT);
                if keep {
                    self.screens[i].save(self.tool)?;
                }
                if bounds {
                    self.end_drag(i);
                } else if !keep {
                    return Ok(false);
                }
            }
            WM_RBUTTONUP if !bounds => return Ok(false),
            WM_RBUTTONUP if self.screens[i].drag.is_some() => self.end_drag(i),
            WM_RBUTTONUP if self.screens[i].saved.is_empty() => return Ok(false),
            WM_RBUTTONUP => self.screens[i].forget_saved(),
            WM_CAPTURECHANGED if self.screens[i].drag.is_some() => self.end_drag(i),
            WM_MOUSEMOVE => {}
            _ => return Ok(true),
        }
        self.track(o, bar)?;
        Ok(true)
    }
    fn end_drag(&mut self, i: usize) {
        let s = &mut self.screens[i];
        s.drag = None;
        s.clear();
        sys::panel_cursor(s.view.hwnd, Some(IDC_CROSS));
        unsafe {
            let _ = ClipCursor(None);
            let _ = ReleaseCapture();
        }
    }
}

// ---- toolbar -------------------------------------------------------------

struct Button {
    back: CompositionColorBrush,
    inks: Vec<CompositionColorBrush>,
}

struct Bar {
    view: Overlay,
    area: RECT,
    scale: f32,
    dark: bool,
    buttons: Vec<Button>,
    hover: Option<usize>,
    pressed: Option<usize>,
    tip: Option<Overlay>,
}

impl Bar {
    fn new(m: &Monitor) -> Result<Self> {
        let (scale, dark) = (m.scale, dark());
        let px = |v: f32| (v * scale) as i32;
        let (left, top) = (m.work.left + (m.work.right - m.work.left) / 2 - px(BAR.0 / 2.), m.work.top + px(12.));
        let area = RECT { left, top, right: left + px(BAR.0), bottom: top + px(BAR.1) };
        let view = Overlay::panel(WINDOW_EX_STYLE::default(), area)?;
        sys::panel_cursor(view.hwnd, Some(IDC_ARROW));
        let round = DWMWCP_ROUND;
        let _ = unsafe { DwmSetWindowAttribute(view.hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4) };
        let c = &view.c;
        let back = c.CreateSpriteVisual()?;
        back.SetRelativeSizeAdjustment(v2(1., 1.))?;
        back.SetBrush(&c.CreateColorBrushWithColor(color(rgb(255, if dark { 0x20 } else { 0xF3 })))?)?;
        let all = view.root.Children()?;
        all.InsertAtTop(&back)?;

        let ink = if dark { rgb(255, 255) } else { rgb(228, 0) };
        let mut buttons = vec![];
        for (i, strokes) in ICONS.iter().enumerate() {
            let (x, y) = (Self::left(i) * scale, (BAR.1 - BUTTON) / 2. * scale);
            let panel = Panel::new(c, (BUTTON * scale, BUTTON * scale), 4. * scale, rgb(0, 0), None)?;
            panel.visual.SetOffset(Vector3 { x, y, z: 0. })?;
            all.InsertAtTop(&panel.visual)?;
            let inside = panel.visual.Children()?;
            let icon = match i {
                0 => Some(('\u{EF20}', 16., ink)),
                CLOSE => Some(('\u{E8BB}', 12., Argb { a: 255, r: 0xC4, g: 0x2B, b: 0x1C })),
                _ => None,
            };
            let mut inks = vec![];
            if let Some((symbol, size, ink)) = icon {
                let t = Text::icon(c, symbol, size * scale, ink)?;
                t.visual.SetOffset(Vector3 { x: (BUTTON * scale - t.width) / 2., y: (BUTTON * scale - t.height) / 2., z: 0. })?;
                inside.InsertAtTop(&t.visual)?;
                inks.push(t.brush);
            }
            for r in *strokes {
                let p = Panel::new(c, (r.2 * scale, r.3 * scale), r.2.min(r.3) / 2. * scale, ink, None)?;
                p.visual.SetOffset(Vector3 { x: (r.0 + 7.5) * scale, y: (r.1 + 7.5) * scale, z: 0. })?;
                inside.InsertAtTop(&p.visual)?;
                inks.push(p.fill);
            }
            buttons.push(Button { back: panel.fill, inks });
        }
        let line = c.CreateSpriteVisual()?;
        line.SetBrush(&c.CreateColorBrushWithColor(color(Argb { a: 21, ..ink }))?)?;
        view.fill(&line, ((Self::left(CLOSE) - 10.5) * scale).round(), 9. * scale, scale.round(), 32. * scale)?;
        all.InsertAtTop(&line)?;
        Ok(Self { view, area, scale, dark, buttons, hover: None, pressed: None, tip: None })
    }
    /// Four tools, a separator and the close button, centered with gaps of 8.
    fn left(i: usize) -> f32 {
        5.5 + (BUTTON + 8.) * i as f32 + if i == CLOSE { 13. } else { 0. }
    }
    fn at(&self, lp: isize) -> Option<usize> {
        let (x, y) = (lp as i16 as f32 / self.scale, (lp >> 16) as i16 as f32 / self.scale);
        let top = (BAR.1 - BUTTON) / 2.;
        (0..=CLOSE).find(|i| (Self::left(*i)..Self::left(*i) + BUTTON).contains(&x) && (top..top + BUTTON).contains(&y))
    }
    fn paint(&self, active: Option<usize>) -> Result<()> {
        let accent = ui_color(if self.dark { UIColorType::AccentLight2 } else { UIColorType::AccentDark1 }).unwrap_or(rgb(255, 128));
        let ink = if self.dark { rgb(255, 255) } else { rgb(228, 0) };
        for (i, b) in self.buttons.iter().enumerate() {
            let (hover, down) = (self.hover == Some(i), self.hover == Some(i) && self.pressed == Some(i));
            let on = active == Some(i);
            let back = match (on, hover, down) {
                (true, _, true) => Argb { a: 204, ..accent },
                (true, true, _) => Argb { a: 230, ..accent },
                (true, ..) => accent,
                (_, _, true) => Argb { a: 8, ..ink },
                (_, true, _) => Argb { a: 21, ..ink },
                _ => rgb(0, 0),
            };
            b.back.SetColor(color(back))?;
            if i != CLOSE {
                // On the accent color, which is light in the dark theme.
                let ink = if on { rgb(255, if self.dark { 0 } else { 255 }) } else { ink };
                b.inks.iter().try_for_each(|b| b.SetColor(color(ink)))?;
            }
        }
        Ok(())
    }
    fn show_tip(&mut self) -> Result<()> {
        let Some(i) = self.hover else { return Ok(()) };
        let text = [
            tr("Bounds (Ctrl+1)", "Límites (Ctrl+1)"),
            tr("Spacing (Ctrl+2)", "Espaciado (Ctrl+2)"),
            tr("Horizontal spacing (Ctrl+3)", "Espaciado horizontal (Ctrl+3)"),
            tr("Vertical spacing (Ctrl+4)", "Espaciado vertical (Ctrl+4)"),
            tr("Close (Esc)", "Cerrar (Esc)"),
        ][i];
        let (ink, back) = if self.dark { (rgb(255, 255), rgb(255, 0x2C)) } else { (rgb(228, 0), rgb(255, 0xF9)) };
        let s = self.scale;
        let t = Text::new(&self.view.c, text, 12. * s, 400, ink, f32::MAX)?;
        let (w, h) = (t.width + 18. * s, t.height + 14. * s);
        let x = self.area.left + ((Self::left(i) + BUTTON / 2.) * s - w / 2.) as i32;
        let y = self.area.bottom + (4. * s) as i32;
        let tip = Overlay::new(RECT { left: x, top: y, right: x + w.ceil() as i32, bottom: y + h.ceil() as i32 })?;
        // It must not appear among what is being measured.
        let _ = unsafe { SetWindowDisplayAffinity(tip.hwnd, WDA_EXCLUDEFROMCAPTURE) };
        let all = tip.root.Children()?;
        all.InsertAtTop(&Panel::new(&tip.c, (w, h), 4. * s, back, Some((rgb(102, 112), s)))?.visual)?;
        t.visual.SetOffset(Vector3 { x: 9. * s, y: 7. * s, z: 0. })?;
        all.InsertAtTop(&t.visual)?;
        tip.show(true);
        self.tip = Some(tip);
        Ok(())
    }
}

/// (x, y, width, height) of the strokes of each icon, on a 17 x 17 grid. The others are font symbols.
const ICONS: [&[(f32, f32, f32, f32)]; CLOSE + 1] = [
    &[],
    &[(0., 8., 17., 1.), (8., 0., 1., 17.), (0., 5., 1., 7.), (16., 5., 1., 7.), (5., 0., 7., 1.), (5., 16., 7., 1.)],
    &[(0.5, 8., 16., 1.), (0.5, 5., 1., 7.), (15.5, 5., 1., 7.)],
    &[(8., 0.5, 1., 16.), (5., 0.5, 7., 1.), (5., 15.5, 7., 1.)],
    &[],
];

// ---- module --------------------------------------------------------------

struct Options {
    theme: Theme,
    unit: Unit,
    feet: bool,
    continuous: bool,
    tolerance: Tolerance,
}

pub struct Ruler {
    cx: Cx,
    hotkey: Hotkey,
    first_tool: usize,
    options: Options,
    // Windows over the screens go before the toolbar they use.
    session: Option<Session>,
    bar: Option<Bar>,
}

impl Ruler {
    pub fn new(cx: Cx) -> Self {
        let options = Options { theme: Theme::new(rgb(255, 0), false), unit: Unit::Pixel, feet: true, continuous: false, tolerance: Tolerance { value: 30, per_channel: false } };
        Self { cx, hotkey: Hotkey::default(), first_tool: 0, options, session: None, bar: None }
    }
    fn open(&mut self) -> Result<()> {
        let monitors = Monitor::all();
        let main = monitors.iter().find(|m| m.primary).ok_or_else(Error::empty)?;
        let bar = Bar::new(main)?;
        bar.paint(None)?;
        bar.view.show(true);
        win::activate(bar.view.hwnd);
        self.bar = Some(bar);
        if (1..=CLOSE).contains(&self.first_tool) {
            self.toggle(self.first_tool - 1)?;
        }
        Ok(())
    }
    fn close(&mut self) {
        self.session = None;
        self.bar = None;
        sys::kill_timer(self.cx.timer(T_TIP));
    }
    fn active(&self) -> Option<usize> {
        self.session.as_ref().and_then(|s| TOOLS.iter().position(|t| *t == s.tool))
    }
    fn toggle(&mut self, i: usize) -> Result<()> {
        let was = self.active();
        self.session = None;
        let Some(bar) = &self.bar else { return Ok(()) };
        if was != Some(i) {
            let tool = TOOLS[i];
            let measures = tool != Tool::Bounds;
            self.options.theme = Theme::new(self.options.theme.line, dark());
            let screens = Monitor::all().into_iter().map(Screen::new).collect::<Result<Vec<_>>>()?;
            let continuous = measures && self.options.continuous;
            for s in &screens {
                sys::panel_cursor(s.view.hwnd, if measures { None } else { Some(IDC_CROSS) });
                if continuous {
                    let _ = unsafe { SetWindowDisplayAffinity(s.view.hwnd, WDA_EXCLUDEFROMCAPTURE) };
                }
                s.view.show(true);
            }
            // The toolbar stays usable, above the windows that cover the screens.
            let _ = unsafe { SetWindowPos(bar.view.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
            let watcher = continuous.then(|| Watcher::new(screens.iter().map(|s| s.m.area).collect(), bar.area, self.options.tolerance, self.cx.timer(T_FOUND)));
            let mut session = Session { tool, tolerance: self.options.tolerance, wheel: Default::default(), screens, current: None, watcher };
            session.track(&self.options, &bar.area)?;
            self.session = Some(session);
        }
        bar.paint(self.active())
    }
    fn finish(&mut self) -> Result<()> {
        self.session = None;
        self.bar.as_ref().map_or(Ok(()), |b| b.paint(None))
    }
    fn key(&mut self, vk: u16) -> Result<()> {
        match vk {
            0x31..=0x34 if sys::is_down(VK_CONTROL) => self.toggle(vk as usize - 0x31),
            _ if vk != VK_ESCAPE.0 => Ok(()),
            _ => {
                let Some(s) = &self.session else {
                    self.close();
                    return Ok(());
                };
                if s.tool == Tool::Bounds {
                    s.copy(self.options.unit);
                }
                self.finish()
            }
        }
    }
    fn bar_mouse(&mut self, msg: u32, lp: isize) -> Result<()> {
        let active = self.active();
        let Some(bar) = &mut self.bar else { return Ok(()) };
        let at = if msg == WM_MOUSELEAVE { None } else { bar.at(lp) };
        if bar.hover != at || msg == WM_LBUTTONDOWN {
            bar.hover = at;
            bar.tip = None;
            sys::kill_timer(self.cx.timer(T_TIP));
            if at.is_some() && msg == WM_MOUSEMOVE {
                sys::set_timer(self.cx.timer(T_TIP), 500);
            }
        }
        match msg {
            WM_LBUTTONDOWN => bar.pressed = at,
            WM_LBUTTONUP => {
                let pressed = bar.pressed.take();
                match at.filter(|_| at == pressed) {
                    Some(CLOSE) => {
                        self.close();
                        return Ok(());
                    }
                    Some(i) => return self.toggle(i),
                    None => {}
                }
            }
            _ => {}
        }
        bar.paint(active)?;
        // The pointer has left the screen it was measuring.
        self.session.as_mut().map_or(Ok(()), |s| s.track(&self.options, &bar.area))
    }
    fn panel(&mut self, hwnd: HWND, msg: u32, wp: usize, lp: isize) -> Result<()> {
        let Some(bar) = &self.bar else { return Ok(()) };
        if hwnd != bar.view.hwnd {
            let Some(s) = &mut self.session else { return Ok(()) };
            if msg == WM_LBUTTONDOWN {
                // The keyboard is always the toolbar's.
                let _ = unsafe { SetForegroundWindow(bar.view.hwnd) };
            }
            return if s.mouse(&self.options, &bar.area, hwnd, msg, wp)? { Ok(()) } else { self.finish() };
        }
        match msg {
            // Bit 30: the key was already down.
            WM_KEYDOWN if lp >> 30 & 1 == 0 => self.key(wp as u16),
            WM_CLOSE => {
                self.close();
                Ok(())
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSELEAVE => self.bar_mouse(msg, lp),
            // Windows can be set to send the wheel to the window with the focus.
            WM_MOUSEWHEEL => match self.session.as_mut().and_then(|s| Some((s.screens[s.current?].view.hwnd, s))) {
                Some((over, s)) => s.mouse(&self.options, &bar.area, over, msg, wp).map(|_| ()),
                None => Ok(()),
            },
            _ => Ok(()),
        }
    }
}

impl Module for Ruler {
    /// Takes effect the next time a tool starts.
    fn configure(&mut self, p: &Props) {
        let usual = keys(true, true, true, false, b'M');
        self.hotkey = Some(p.hotkey("ActivationShortcut", usual)).filter(|k| k.key != 0).unwrap_or(usual);
        self.first_tool = p.int("DefaultMeasureStyle", 0, 0..=CLOSE as i32) as usize;
        let tolerance = Tolerance { value: p.int("PixelTolerance", 30, 0..=255) as u8, per_channel: p.bool("PerColorChannelEdgeDetection", false) };
        let line = Argb { a: 255, ..p.color("MeasureCrossColor", "#FF4500") };
        self.options = Options { theme: Theme::new(line, false), unit: Unit::from_index(p.int("UnitsOfMeasure", 0, 0..=9)), feet: p.bool("DrawFeetOnCross", true), continuous: p.bool("ContinuousCapture", false), tolerance };
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false)]
    }
    fn event(&mut self, ev: &Event) {
        let done = match *ev {
            Event::Hotkey { .. } if self.bar.is_none() => self.open(),
            Event::Hotkey { .. } => {
                self.close();
                Ok(())
            }
            Event::Panel { hwnd, msg, wp, lp } => self.panel(hwnd, msg, wp, lp),
            Event::Timer(t) if t == self.cx.timer(T_FOUND) => self.session.as_mut().map_or(Ok(()), |s| s.found(&self.options)),
            Event::Timer(t) if t == self.cx.timer(T_TIP) => {
                sys::kill_timer(t);
                self.bar.as_mut().map_or(Ok(()), Bar::show_tip)
            }
            Event::Repaint(w) => {
                let frozen = self.session.iter().flat_map(|s| &s.screens).filter_map(|s| s.frozen.as_ref());
                frozen.filter(|f| f.hwnd == w).for_each(Frozen::paint);
                Ok(())
            }
            // The windows no longer match the screens.
            Event::DisplayChange => {
                self.close();
                Ok(())
            }
            _ => Ok(()),
        };
        if done.is_err() {
            self.close();
        }
        log_err("screen ruler", done);
    }
}

impl Drop for Ruler {
    fn drop(&mut self) {
        self.close();
    }
}
