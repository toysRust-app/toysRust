use super::*;
use crate::sys::Event;
use crate::{app::{log_err, tr}, color::{self, Rgb}, settings::Store, settings_ui::{self, Window}, sys, win};
use serde_json::{Value, json};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

const OPEN_EDITOR: i32 = 0;
const CLOSE: i32 = 2;
/// Position of the event the editor sets to pick a color.
const PICK_FOR_EDITOR: u8 = 1;
pub const PICK_EVENT: &str = "ToysRustColorPickerPickEvent";

fn restore_pointer() {
    log_err("restore the pointer", unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, None, Default::default()) });
}

/// A cross as arrow and text pointer while picking. It does not touch the registry.
fn cross_pointer() -> Result<()> {
    for id in [OCR_NORMAL, OCR_IBEAM] {
        unsafe {
            // The system takes ownership of the copy.
            let copy = CopyIcon(HICON(LoadCursorW(None, IDC_CROSS)?.0))?;
            SetSystemCursor(HCURSOR(copy.0), id)?;
        }
    }
    Ok(())
}

/// Puts a color first in PowerToys' history.
pub fn remember(store: &Store, Rgb(r, g, b): Rgb, limit: usize) -> std::io::Result<()> {
    let path = store.root.join("ColorPicker").join("colorHistory.json");
    let mut list = match Store::read(&path)? {
        Value::Array(a) => a,
        _ => vec![],
    };
    let entry = format!("255|{r}|{g}|{b}");
    list.retain(|v| v.as_str() != Some(&entry));
    list.insert(0, json!(entry));
    list.truncate(limit);
    Store::write(&path, &Value::Array(list))
}
/// Side of the screen area captured for the magnifier.
const CAPTURE: i32 = 50;
const MAX_ZOOM: i32 = 4;

/// Memory bitmap that frees itself.
pub(super) struct Canvas {
    pub(super) dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
}
impl Canvas {
    pub(super) fn new(w: i32, h: i32) -> Self {
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            ReleaseDC(None, screen);
            Self { dc, bmp, old: SelectObject(dc, bmp.into()) }
        }
    }
    fn grab(&self, x: i32, y: i32, size: i32) -> bool {
        unsafe {
            let screen = GetDC(None);
            let ok = BitBlt(self.dc, 0, 0, size, size, Some(screen), x, y, SRCCOPY).is_ok();
            ReleaseDC(None, screen);
            ok
        }
    }
    fn pixel(&self, x: i32, y: i32) -> Option<Rgb> {
        let c = unsafe { GetPixel(self.dc, x, y) }.0;
        (c != u32::MAX).then_some(Rgb(c as u8, (c >> 8) as u8, (c >> 16) as u8))
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

struct Zoom {
    hwnd: HWND,
    image: Canvas,
    centre: POINT,
    level: i32,
}
impl Zoom {
    fn factor(&self) -> i32 {
        1 << (self.level - 1)
    }
    fn origin(&self) -> POINT {
        let half = CAPTURE * self.factor() / 2;
        POINT { x: self.centre.x - half, y: self.centre.y - half }
    }
    fn pixel_at(&self, pt: POINT) -> Option<Rgb> {
        let o = self.origin();
        let (x, y) = ((pt.x - o.x).div_euclid(self.factor()), (pt.y - o.y).div_euclid(self.factor()));
        ((0..CAPTURE).contains(&x) && (0..CAPTURE).contains(&y)).then(|| self.image.pixel(x, y)).flatten()
    }
    fn draw(&self) {
        let (o, size) = (self.origin(), CAPTURE * self.factor());
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), o.x, o.y, size, size, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let dc = GetDC(Some(self.hwnd));
            SetStretchBltMode(dc, COLORONCOLOR);
            let _ = StretchBlt(dc, 0, 0, size, size, Some(self.image.dc), 0, 0, CAPTURE, CAPTURE, SRCCOPY);
            ReleaseDC(Some(self.hwnd), dc);
        }
    }
}

struct Session {
    wheel: crate::logic::Notches,
    label: HWND,
    pixel: Canvas,
    zoom: Option<Zoom>,
    color: Rgb,
    text: String,
    /// `text`, plus the name of the color if asked for.
    caption: String,
    dark: bool,
    pos: Option<(i32, i32)>,
    size: (i32, i32),
    /// Set once a click has decided the outcome; the matching button-up is still swallowed.
    finishing: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.label) };
        self.drop_zoom();
    }
}

impl Session {
    fn drop_zoom(&mut self) {
        if let Some(z) = self.zoom.take() {
            let _ = unsafe { DestroyWindow(z.hwnd) };
        }
    }
    /// Text and swatch next to the pointer.
    fn draw(&mut self, at: POINT) {
        unsafe {
            let (mut dx, mut _dy) = (96, 96);
            let _ = GetDpiForMonitor(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut dx, &mut _dy);
            let s = |v: i32| v * dx as i32 / 96;
            let font = CreateFontW(-s(14), 0, 0, 0, FW_SEMIBOLD.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
            let dc = GetDC(Some(self.label));
            let mut text: Vec<u16> = self.caption.encode_utf16().collect();
            let old = SelectObject(dc, font.into());
            let mut extent = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &text, &mut extent);
            SelectObject(dc, old);
            ReleaseDC(Some(self.label), dc);

            let (pad, swatch) = (s(8), s(20));
            let (w, h) = (pad * 3 + swatch + extent.cx, pad * 2 + swatch);
            // Below and right of the pointer, flipping at the screen edges.
            let m = sys::monitor_rect(at);
            let gap = s(20);
            let x = if at.x + gap + w <= m.right { at.x + gap } else { at.x - gap - w };
            let y = if at.y + gap + h <= m.bottom { at.y + gap } else { at.y - gap - h };
            self.size = (w, h);
            let _ = SetWindowPos(self.label, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOREDRAW);

            let canvas = Canvas::new(w, h);
            let fill = |r: RECT, c: u32| {
                let b = CreateSolidBrush(COLORREF(c));
                FillRect(canvas.dc, &r, b);
                let _ = DeleteObject(b.into());
            };
            let (back, fore) = if self.dark { (0x2B2B2B, 0xFFFFFF) } else { (0xF9F9F9, 0x1A1A1A) };
            fill(RECT { left: 0, top: 0, right: w, bottom: h }, back);
            fill(RECT { left: pad - 1, top: pad - 1, right: pad + swatch + 1, bottom: pad + swatch + 1 }, 0x808080);
            let Rgb(r, g, b) = self.color;
            fill(RECT { left: pad, top: pad, right: pad + swatch, bottom: pad + swatch }, r as u32 | (g as u32) << 8 | (b as u32) << 16);
            let old = SelectObject(canvas.dc, font.into());
            SetBkMode(canvas.dc, TRANSPARENT);
            SetTextColor(canvas.dc, COLORREF(fore));
            let mut area = RECT { left: pad * 2 + swatch, top: 0, right: w, bottom: h };
            DrawTextW(canvas.dc, &mut text, &mut area, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
            SelectObject(canvas.dc, old);
            let dc = GetDC(Some(self.label));
            let _ = BitBlt(dc, 0, 0, w, h, Some(canvas.dc), 0, 0, SRCCOPY);
            ReleaseDC(Some(self.label), dc);
            let _ = DeleteObject(font.into());
        }
    }
}

pub struct ColorPicker {
    cx: Cx,
    hotkey: Hotkey,
    format: String,
    clicks: [i32; 3],
    history: usize,
    session: Option<Session>,
    /// The shortcut opens the editor instead of picking.
    editor_first: bool,
    /// The pick was asked for by the editor, which comes back afterwards.
    from_editor: bool,
    cross: bool,
    show_name: bool,
}

fn popup() -> Result<HWND> {
    let hwnd = sys::create_overlay(WS_EX_TOPMOST, RECT::default())?;
    unsafe {
        // Keep our own windows out of the pixels we read.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as *const _, 4);
    }
    Ok(hwnd)
}

impl ColorPicker {
    pub fn new(cx: Cx) -> Self {
        Self { cx, hotkey: Hotkey::default(), format: String::new(), clicks: [0, 1, 2], history: 20, session: None, editor_first: false, from_editor: false, cross: false, show_name: false }
    }
    fn open(&mut self) -> Result<()> {
        let session = Session {
            wheel: Default::default(),
            label: popup()?, pixel: Canvas::new(1, 1), zoom: None, color: Rgb(0, 0, 0), text: String::new(), caption: String::new(), dark: win::light_theme(w!("AppsUseLightTheme")) == Some(false), pos: None, size: (0, 0), finishing: false,
        };
        self.session = Some(session);
        if self.cross {
            sys::on_crash(self.cx.index, Some(restore_pointer));
            log_err("change the pointer", cross_pointer());
        }
        sys::capture_input(true);
        sys::use_mouse_hook(self.cx.index, true);
        sys::set_timer(self.cx.timer(0), 16);
        self.sample();
        Ok(())
    }
    fn close(&mut self) {
        if self.session.is_some() && self.cross {
            restore_pointer();
        }
        self.from_editor = false;
        sys::capture_input(false);
        sys::use_mouse_hook(self.cx.index, false);
        sys::kill_timer(self.cx.timer(0));
        self.session = None;
    }
    fn show_editor(&self) {
        settings_ui::open_window(Window::Colors, &self.cx.store.root, self.cx.private, sys::host());
    }
    /// Reads the pixel under the pointer and redraws only if something changed.
    fn sample(&mut self) {
        let Some(s) = &mut self.session else { return };
        let pt = sys::cursor();
        let read = match s.zoom.as_ref().and_then(|z| z.pixel_at(pt)) {
            Some(c) => Some(c),
            None => s.pixel.grab(pt.x, pt.y, 1).then(|| s.pixel.pixel(0, 0)).flatten(),
        };
        let Some(c) = read else { return };
        let moved = s.pos.replace((pt.x, pt.y)) != Some((pt.x, pt.y));
        if c != s.color || s.text.is_empty() {
            s.color = c;
            s.text = color::format_named(c, &self.format, tr);
            s.caption = if self.show_name { format!("{}   {}", s.text, tr(color::name(c).0, color::name(c).1)) } else { s.text.clone() };
        } else if !moved {
            return;
        }
        s.draw(pt);
    }
    fn zoom(&mut self, delta: i32) -> Result<()> {
        let Some(s) = &mut self.session else { return Ok(()) };
        let notches = s.wheel.turn(delta);
        if notches == 0 {
            return Ok(());
        }
        let level = (s.zoom.as_ref().map_or(0, |z| z.level) + notches).min(MAX_ZOOM);
        if level <= 0 {
            s.drop_zoom();
        } else if let Some(z) = &mut s.zoom {
            z.level = level;
            z.draw();
        } else {
            // The magnifier stays where it opened, showing what was there.
            let (centre, image) = (sys::cursor(), Canvas::new(CAPTURE, CAPTURE));
            if image.grab(centre.x - CAPTURE / 2, centre.y - CAPTURE / 2, CAPTURE) {
                let z = Zoom { hwnd: popup()?, image, centre, level };
                z.draw();
                s.zoom = Some(z);
            }
        }
        s.pos = None;
        self.sample();
        Ok(())
    }
    fn act(&mut self, action: i32) {
        self.sample();
        let Some(s) = &mut self.session else { return };
        s.finishing = true;
        sys::kill_timer(self.cx.timer(0));
        let _ = unsafe { ShowWindow(s.label, SW_HIDE) };
        s.drop_zoom();
        if action != CLOSE {
            let Rgb(r, g, b) = s.color;
            if !sys::set_clipboard(&s.text) {
                log_err("color picker", Err("clipboard is in use by another program"));
            }
            log_err("color history", remember(&self.cx.store, Rgb(r, g, b), self.history));
            if action == OPEN_EDITOR || self.from_editor {
                self.show_editor();
            }
        }
    }
}

impl Module for ColorPicker {
    fn configure(&mut self, p: &Props) {
        self.hotkey = p.hotkey("ActivationShortcut", keys(true, false, true, false, b'C'));
        let name = p.str("copiedcolorrepresentation").unwrap_or("HEX");
        let custom = p.0["properties"]["visiblecolorformats"][name]["Value"].as_str();
        self.format = custom.filter(|f| !f.is_empty()).or_else(|| color::default_format(name)).unwrap_or("%Rex%Grx%Blx").to_string();
        self.editor_first = p.int("activationaction", 1, 0..=1) == 0;
        self.cross = p.bool("changecursor", false);
        self.show_name = p.bool("showcolorname", false);
        self.clicks = [p.int("primaryclickaction", 0, 0..=2), p.int("middleclickaction", 1, 0..=2), p.int("secondaryclickaction", 2, 0..=2)];
        self.history = p.int("colorhistorylimit", 20, 0..=1000) as usize;
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false)]
    }
    fn event(&mut self, ev: &Event) {
        let finishing = self.session.as_ref().map(|s| s.finishing);
        match (*ev, finishing) {
            (Event::Hotkey { id: 0, .. }, None) if self.editor_first => self.show_editor(),
            (Event::Hotkey { id, .. }, None) => {
                self.from_editor = id == PICK_FOR_EDITOR;
                log_err("color picker", self.open());
            }
            (Event::Timer(t), Some(false)) if t == self.cx.timer(0) => self.sample(),
            (Event::Mouse { msg, wheel, .. }, Some(false)) => match msg {
                WM_MOUSEMOVE => self.sample(),
                WM_MOUSEWHEEL => log_err("color picker", self.zoom(wheel as i32)),
                WM_LBUTTONDOWN => self.act(self.clicks[0]),
                WM_MBUTTONDOWN => self.act(self.clicks[1]),
                WM_RBUTTONUP => {
                    self.act(self.clicks[2]);
                    self.close();
                }
                _ => {}
            },
            (Event::Mouse { msg: WM_LBUTTONUP | WM_MBUTTONUP, .. }, Some(true)) => self.close(),
            // Finish on key up, so the release does not reach the program below.
            (Event::Key { vk, down: true }, Some(false)) => self.act(if vk == VK_ESCAPE.0 as u32 { CLOSE } else { self.clicks[0] }),
            (Event::Key { down: false, .. }, Some(true)) => self.close(),
            (Event::Repaint(h), Some(false)) => {
                let s = self.session.as_mut().unwrap();
                match &s.zoom {
                    Some(z) if z.hwnd == h => z.draw(),
                    _ if s.label == h && !s.text.is_empty() => s.draw(sys::cursor()),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl Drop for ColorPicker {
    fn drop(&mut self) {
        self.close();
    }
}
