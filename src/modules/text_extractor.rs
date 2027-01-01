use super::*;
use crate::{app::{log_err, tr}, gdi::{Canvas, Font}, ocr::{self, Image, Mode, Reader}, selection::{Selection, contains}, sys::{self, Event}, win, window};
use std::sync::mpsc::{Receiver, channel};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

/// The other thread has finished reading.
const READ: u32 = WM_APP;

#[derive(Clone, Default)]
struct Options {
    language: String,
    single: bool,
    table: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Language,
    Single,
    Table,
    Cancel,
}

struct Theme {
    back: u32,
    fore: u32,
    border: u32,
    control: u32,
}
const DARK: Theme = Theme { back: 0x2C2C2C, fore: 0xFFFFFF, border: 0x454545, control: 0x3A3A3A };
const LIGHT: Theme = Theme { back: 0xF9F9F9, fore: 0x1A1A1A, border: 0xD0D0D0, control: 0xFFFFFF };

/// A frozen picture of all the screens. Everything is in its coordinates.
struct Overlay {
    w: HWND,
    screen: Canvas,
    dim: Canvas,
    monitors: Vec<RECT>,
    languages: Vec<Reader>,
    language: usize,
    single: bool,
    table: bool,
    selection: Option<(Selection, usize)>,
    reading: Option<Receiver<Result<String>>>,
    message: Option<&'static str>,
}

impl Overlay {
    fn new(w: HWND, screen: Canvas, monitors: Vec<RECT>, o: Options) -> Result<Self> {
        let dim = Canvas::new(screen.w, screen.h)?;
        dim.fill(RECT { left: 0, top: 0, right: dim.w, bottom: dim.h }, 0);
        let mix = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 153, ..Default::default() };
        unsafe { GdiAlphaBlend(dim.dc, 0, 0, dim.w, dim.h, screen.dc, 0, 0, dim.w, dim.h, mix) }.ok()?;
        let languages = ocr::languages().unwrap_or_default();
        let language = ocr::choose(&languages, &o.language, ocr::input_language().ok().as_ref());
        let message = languages.is_empty().then(no_languages);
        Ok(Self { w, screen, dim, monitors, languages, language, single: o.single, table: o.table, selection: None, reading: None, message })
    }

    /// Scale, frame and buttons of the toolbar of a monitor.
    fn toolbar(&self, m: &RECT) -> (f32, RECT, [(Button, RECT); 4]) {
        let (mut dpi, mut origin) = ((96, 96), POINT { x: m.left, y: m.top });
        unsafe {
            let _ = ClientToScreen(self.w, &mut origin);
            let _ = GetDpiForMonitor(MonitorFromPoint(origin, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut dpi.0, &mut dpi.1);
        }
        let scale = dpi.0 as f32 / 96.0;
        let s = |v: i32| (v as f32 * scale) as i32;
        let language = (Font::new("Segoe UI", s(14), 400).width(self.language_name()) + s(44)).max(s(120));
        let (gap, size) = (s(4), s(32));
        let width = language + 3 * size + 5 * gap;
        let (left, top) = ((m.left + m.right - width) / 2, m.top + s(12));
        let mut x = left + gap;
        let buttons = [(Button::Language, language), (Button::Single, size), (Button::Table, size), (Button::Cancel, size)].map(|(b, w)| {
            let r = RECT { left: x, top: top + s(8), right: x + w, bottom: top + s(8) + size };
            x = r.right + gap;
            (b, r)
        });
        (scale, RECT { left, top, right: left + width, bottom: top + size + s(16) }, buttons)
    }
    fn language_name(&self) -> &str {
        self.languages.get(self.language).map_or("", |l| &l.name)
    }
    fn button_at(&self, p: POINT) -> Option<Option<Button>> {
        self.monitors.iter().map(|m| self.toolbar(m)).find(|t| contains(&t.1, p)).map(|t| t.2.iter().find(|b| contains(&b.1, p)).map(|b| b.0))
    }
    fn message(&self) -> Option<&'static str> {
        if self.reading.is_some() { Some(tr("Reading the text…", "Leyendo el texto…")) } else { self.message }
    }

    /// Copies a panel to the window, and leaves its area out of what is still to be painted.
    fn panel(dc: HDC, r: RECT, draw: impl FnOnce(&Canvas)) {
        let Ok(c) = Canvas::new(r.right - r.left, r.bottom - r.top) else { return };
        draw(&c);
        c.copy_to(dc, r.left, r.top);
        unsafe { ExcludeClipRect(dc, r.left, r.top, r.right, r.bottom) };
    }
    fn paint(&self, dc: HDC, dirty: RECT) {
        let copy = |c: &Canvas, r: RECT| {
            let _ = unsafe { BitBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, Some(c.dc), r.left, r.top, SRCCOPY) };
        };
        if let Some((s, _)) = &self.selection {
            let r = s.rect;
            unsafe {
                FrameRect(dc, &r, HBRUSH(GetStockObject(WHITE_BRUSH).0));
                let inside = RECT { left: r.left + 1, top: r.top + 1, right: (r.right - 1).max(r.left + 1), bottom: (r.bottom - 1).max(r.top + 1) };
                copy(&self.screen, inside);
                ExcludeClipRect(dc, r.left, r.top, r.right, r.bottom);
            }
        } else {
            let theme = if win::light_theme(w!("AppsUseLightTheme")) == Some(false) { DARK } else { LIGHT };
            self.monitors.iter().for_each(|m| self.paint_toolbar(dc, m, &theme));
        }
        copy(&self.dim, dirty);
    }
    fn paint_toolbar(&self, dc: HDC, m: &RECT, theme: &Theme) {
        let (scale, frame, buttons) = self.toolbar(m);
        let s = |v: i32| (v as f32 * scale) as i32;
        let (font, icons) = (Font::new("Segoe UI", s(14), 400), Font::new(crate::win::icon_font(), s(16), 400));
        let back = |c: &Canvas, r: RECT| {
            // What shows behind the round corners.
            let _ = unsafe { BitBlt(c.dc, 0, 0, c.w, c.h, Some(self.dim.dc), r.left, r.top, SRCCOPY) };
            c.round(RECT { left: 0, top: 0, right: c.w, bottom: c.h }, s(16), theme.back, theme.border);
        };
        Self::panel(dc, frame, |c| {
            back(c, frame);
            for (b, r) in buttons {
                let r = RECT { left: r.left - frame.left, top: r.top - frame.top, right: r.right - frame.left, bottom: r.bottom - frame.top };
                let on = b == Button::Single && self.single || b == Button::Table && self.table;
                let (fill, fore) = unsafe {
                    match b {
                        _ if on => (GetSysColor(COLOR_HIGHLIGHT), GetSysColor(COLOR_HIGHLIGHTTEXT)),
                        Button::Language => (theme.control, theme.fore),
                        _ => (theme.back, theme.fore),
                    }
                };
                if on || b == Button::Language {
                    c.round(r, s(8), fill, if on { fill } else { theme.border });
                }
                let icon = match b {
                    Button::Single => "\u{F16E}",
                    Button::Table => "\u{E80A}",
                    Button::Cancel => "\u{E711}",
                    Button::Language => {
                        c.text(self.language_name(), RECT { left: r.left + s(12), ..r }, &font, fore, DT_LEFT);
                        c.text("\u{E70D}", RECT { left: r.right - s(28), ..r }, &Font::new(crate::win::icon_font(), s(12), 400), fore, DT_CENTER);
                        continue;
                    }
                };
                c.text(icon, r, &icons, fore, DT_CENTER);
            }
        });
        if let Some(text) = self.message() {
            let half = font.width(text) / 2 + s(16);
            let (x, y) = ((m.left + m.right) / 2, frame.bottom + s(8));
            let r = RECT { left: x - half, top: y, right: x + half, bottom: y + s(40) };
            Self::panel(dc, r, |c| {
                back(c, r);
                c.text(text, RECT { left: 0, top: 0, right: c.w, bottom: c.h }, &font, theme.fore, DT_CENTER);
            });
        }
    }
    fn redraw(&self) {
        let _ = unsafe { InvalidateRect(Some(self.w), None, false) };
    }

    fn press(&mut self, b: Button) {
        match b {
            Button::Language => {
                let at = self.monitors.iter().map(|m| self.toolbar(m).2[0].1).find(|r| contains(r, self.cursor()));
                self.menu(at.map(|r| POINT { x: r.left, y: r.bottom }), false);
            }
            Button::Single => self.single = !self.single,
            Button::Table => self.table = !self.table,
            Button::Cancel => return self.close(),
        }
        self.redraw();
    }
    fn close(&mut self) {
        self.end_drag();
        let _ = unsafe { DestroyWindow(self.w) };
    }
    fn cursor(&self) -> POINT {
        let mut p = sys::cursor();
        let _ = unsafe { ScreenToClient(self.w, &mut p) };
        p
    }
    fn menu(&mut self, at: Option<POINT>, all: bool) {
        const SINGLE: usize = 1001;
        const TABLE: usize = 1002;
        const CANCEL: usize = 1003;
        let mut at = at.unwrap_or_else(|| self.cursor());
        let choice = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let add = |id: usize, text: &str, on: bool| {
                let _ = AppendMenuW(menu, if on { MF_CHECKED } else { MF_STRING }, id, PCWSTR(sys::wide(text).as_ptr()));
            };
            self.languages.iter().enumerate().for_each(|(i, l)| add(i + 1, &l.name.replace('&', "&&"), i == self.language));
            if all {
                if !self.languages.is_empty() {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                }
                add(SINGLE, tr("Format result as a single line (S)", "Dar el resultado en una sola línea (S)"), self.single);
                add(TABLE, tr("Format result as a table (T)", "Dar el resultado como tabla (T)"), self.table);
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
                add(CANCEL, tr("Cancel (Esc)", "Cancelar (Esc)"), false);
            }
            let _ = ClientToScreen(self.w, &mut at);
            sys::show_menu(menu, at, self.w, crate::comp::dark())
        };
        match choice {
            0 => {}
            SINGLE => self.press(Button::Single),
            TABLE => self.press(Button::Table),
            CANCEL => self.press(Button::Cancel),
            i => self.language = i - 1,
        }
        self.redraw();
    }

    fn track(&mut self, p: POINT, shift: bool) {
        let Some((s, _)) = &mut self.selection else { return };
        let old = s.rect;
        if shift { s.shift(p) } else { s.resize(p) }
        let mut dirty = RECT::default();
        unsafe {
            let _ = UnionRect(&mut dirty, &old, &s.rect);
            let _ = InvalidateRect(Some(self.w), Some(&dirty), false);
        }
    }
    fn end_drag(&mut self) -> Option<(Selection, usize)> {
        let done = self.selection.take()?;
        unsafe {
            let _ = ClipCursor(None);
            let _ = ReleaseCapture();
        }
        self.redraw();
        Some(done)
    }
    /// A click reads the word below the pointer.
    fn read(&mut self, s: Selection, monitor: usize) {
        let Some(language) = self.languages.get(self.language).map(|l| l.tag.clone()) else {
            self.message = Some(no_languages());
            return;
        };
        let (m, click) = (self.monitors[monitor], s.size().0 < 3 || s.size().1 < 3);
        let mode = match (click, self.table, self.single) {
            (true, ..) => Mode::Word(s.rect.left - m.left, s.rect.top - m.top),
            (_, true, _) => Mode::Table,
            (_, _, true) => Mode::SingleLine,
            _ => Mode::Document,
        };
        let r = if click { m } else { s.rect };
        let rows = self.screen.pixels().chunks_exact(self.screen.w as usize).take(r.bottom as usize).skip(r.top as usize);
        let image = Image { pixels: rows.flat_map(|row| &row[r.left as usize..r.right as usize]).copied().collect(), size: (r.right - r.left, r.bottom - r.top) };
        let ((send, receive), w) = (channel(), self.w.0 as isize);
        self.reading = Some(receive);
        std::thread::spawn(move || {
            ocr::start();
            let _ = send.send(ocr::read(&image, &language, mode));
            let _ = unsafe { PostMessageW(Some(HWND(w as _)), READ, WPARAM(0), LPARAM(0)) };
        });
    }
    fn finish(&mut self, r: Result<String>) {
        self.message = Some(match r {
            Ok(text) if text.trim().is_empty() => tr("No text was found in this selection.", "No se ha encontrado texto en esta selección."),
            Ok(text) if sys::set_clipboard_from(self.w, &text) => return self.close(),
            Ok(_) => tr("Text Extractor could not copy the recognized text to the clipboard.", "No se ha podido copiar el texto al portapapeles."),
            Err(e) => {
                log_err::<Error>("OCR", Err(e));
                tr("Text Extractor could not recognize text in this selection.", "No se ha podido leer el texto de esta selección.")
            }
        });
        self.redraw();
    }
}

fn no_languages() -> &'static str {
    tr("No OCR languages are installed.", "No hay ningún idioma de OCR instalado.")
}

impl window::Handler for Overlay {
    fn message(&mut self, w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        let p = window::point(lp);
        match msg {
            WM_PAINT => unsafe {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(w, &mut ps);
                self.paint(dc, ps.rcPaint);
                let _ = EndPaint(w, &ps);
            },
            WM_ERASEBKGND => return Some(1),
            WM_SETCURSOR => unsafe {
                let shape = match self.button_at(self.cursor()) {
                    _ if self.reading.is_some() => IDC_WAIT,
                    Some(_) if self.selection.is_none() => IDC_ARROW,
                    _ => IDC_CROSS,
                };
                SetCursor(LoadCursorW(None, shape).ok());
                return Some(1);
            },
            WM_LBUTTONDOWN if self.reading.is_none() => match self.button_at(p) {
                Some(b) => b.into_iter().for_each(|b| self.press(b)),
                None => {
                    let i = self.monitors.iter().position(|m| contains(m, p))?;
                    let mut clip = self.monitors[i];
                    self.selection = Some((Selection::new(clip, p), i));
                    unsafe {
                        SetCapture(w);
                        MapWindowPoints(Some(w), None, std::slice::from_raw_parts_mut(&mut clip as *mut RECT as *mut POINT, 2));
                        let _ = ClipCursor(Some(&clip));
                    }
                    self.redraw();
                }
            },
            WM_MOUSEMOVE => self.track(p, wp.0 & 4 != 0),
            WM_LBUTTONUP => {
                self.track(p, wp.0 & 4 != 0);
                if let Some((s, monitor)) = self.end_drag() {
                    self.read(s, monitor);
                }
            }
            WM_CAPTURECHANGED | WM_CANCELMODE | WM_KILLFOCUS => {
                self.end_drag();
            }
            WM_CONTEXTMENU if self.reading.is_none() && self.selection.is_none() => {
                let at = if lp.0 == -1 { self.monitors.first().map(|m| self.toolbar(m).1).map(|r| POINT { x: r.left, y: r.bottom }) } else { None };
                self.menu(at, true);
            }
            WM_KEYDOWN => match VIRTUAL_KEY(wp.0 as u16) {
                VK_ESCAPE => self.close(),
                VK_S => self.press(Button::Single),
                VK_T => self.press(Button::Table),
                VIRTUAL_KEY(k @ 0x31..=0x39) if usize::from(k - 0x31) < self.languages.len() => {
                    self.language = usize::from(k - 0x31);
                    self.redraw();
                }
                _ => return None,
            },
            READ => {
                if let Some(r) = self.reading.take().and_then(|r| r.recv().ok()) {
                    self.finish(r);
                }
            }
            WM_CLOSE | WM_DISPLAYCHANGE => self.close(),
            // Always as big as the screens, whatever their scales are.
            WM_DPICHANGED => {}
            _ => return None,
        }
        Some(0)
    }
}

unsafe extern "system" fn add_monitor(_: HMONITOR, _: HDC, r: *mut RECT, list: LPARAM) -> BOOL {
    unsafe { (*(list.0 as *mut Vec<RECT>)).push(*r) };
    true.into()
}

fn show(link: window::Link, o: Options) -> Result<()> {
    ocr::start();
    let m = |i| unsafe { GetSystemMetrics(i) };
    let (x, y, width, height) = (m(SM_XVIRTUALSCREEN), m(SM_YVIRTUALSCREEN), m(SM_CXVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN));
    let mut monitors: Vec<RECT> = vec![];
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add_monitor), LPARAM(&mut monitors as *mut _ as isize)) };
    monitors.iter_mut().for_each(|r| *r = RECT { left: r.left - x, top: r.top - y, right: r.right - x, bottom: r.bottom - y });
    let screen = Canvas::new(width, height)?;
    let captured = screen.grab(x, y);
    let w = window::create("Text Extractor", WS_POPUP, WS_EX_TOPMOST | WS_EX_TOOLWINDOW, (x, y), (width, height))?;
    let mut overlay = Overlay::new(w, screen, monitors, o)?;
    if !captured {
        overlay.message = Some(tr("Text Extractor could not capture this display.", "No se ha podido capturar la pantalla."));
    }
    window::handle(w, overlay);
    if link.set(w) {
        let _ = unsafe { ShowWindow(w, SW_SHOW) };
        win::activate(w);
        window::run();
    }
    Ok(())
}

pub struct TextExtractor {
    hotkey: Hotkey,
    options: Options,
    session: Option<window::Worker>,
}

impl TextExtractor {
    pub fn new(_: Cx) -> Self {
        Self { hotkey: Hotkey::default(), options: Options::default(), session: None }
    }
}

impl Module for TextExtractor {
    fn configure(&mut self, p: &Props) {
        self.hotkey = p.hotkey("ActivationShortcut", keys(true, false, true, false, 0x54));
        let mode = p.int("DefaultCaptureMode", 0, 0..=3); // 3: any other value, a normal capture
        self.options = Options { language: p.str("PreferredLanguage").unwrap_or_default().into(), single: mode == 1, table: mode == 2 };
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false)]
    }
    fn event(&mut self, ev: &Event) {
        if matches!(ev, Event::Hotkey { .. }) && !self.session.as_ref().is_some_and(|s| s.alive()) {
            let o = self.options.clone();
            self.session = Some(window::Worker::spawn(move |link| log_err("Text Extractor", show(link, o))));
        }
    }
}

impl Drop for TextExtractor {
    fn drop(&mut self) {
        if let Some(s) = &self.session {
            s.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two monitors with some text in the first one, drawn in memory.
    fn picture() -> (Canvas, Vec<RECT>) {
        let c = Canvas::new(1500, 600).unwrap();
        c.fill(RECT { left: 0, top: 0, right: 1500, bottom: 600 }, 0xF0E0D0);
        let font = Font::new("Segoe UI", 20, 400);
        for (i, row) in [["Apples", "12", "red"], ["Pears", "340", "green"], ["Plums", "5", "blue"]].iter().enumerate() {
            for (j, text) in row.iter().enumerate() {
                let (x, y) = (100 + 200 * j as i32, 200 + 40 * i as i32);
                c.text(text, RECT { left: x, top: y, right: x + 200, bottom: y + 40 }, &font, 0, DT_LEFT);
            }
        }
        (c, vec![RECT { left: 0, top: 0, right: 900, bottom: 600 }, RECT { left: 900, top: 0, right: 1500, bottom: 500 }])
    }

    #[test]
    fn reads_the_selection() {
        // As a session does: each reading on its own thread, and COM ends with it.
        let read = |rect: RECT, single: bool, table: bool| {
            std::thread::spawn(move || {
                ocr::start();
                let (c, monitors) = picture();
                let mut o = Overlay::new(HWND::default(), c, monitors, Options { single, table, ..Default::default() }).unwrap();
                let mut s = Selection::new(o.monitors[0], POINT { x: rect.left, y: rect.top });
                s.resize(POINT { x: rect.right, y: rect.bottom });
                o.read(s, 0);
                o.reading.map(|r| r.recv().unwrap().unwrap())
            })
            .join()
            .unwrap()
        };
        let all = RECT { left: 80, top: 190, right: 700, bottom: 330 };
        // The engine sometimes splits a word.
        let Some(table) = read(all, false, true) else { return println!("skipped: no OCR language") };
        assert_eq!(table.lines().map(|l| l.split('\t').map(|w| w.replace(' ', "")).collect::<Vec<_>>()).collect::<Vec<_>>(), [["Apples", "12", "red"], ["Pears", "340", "green"], ["Plums", "5", "blue"]]);
        let single = read(all, true, false).unwrap();
        assert!(single.contains("Pears") && !single.contains('\n'), "{single}");
        assert_eq!(read(RECT { left: 120, top: 262, right: 121, bottom: 263 }, false, false).unwrap(), "Pears");
    }
}