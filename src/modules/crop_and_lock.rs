use super::*;
use crate::{app::{log_err, tr}, gdi::Canvas, selection::{Selection, contains}, sys::{self, Event}, win, window};
use std::{cell::Cell, time::{Duration, Instant}};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        Storage::Xps::*,
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};

#[derive(Clone, Copy)]
enum Mode {
    /// The window itself, moved into ours.
    Reparent,
    /// A live copy.
    Thumbnail,
    /// A still copy.
    Screenshot,
}

/// Thickness of the frame around the selection.
const BORDER: i32 = 5;
/// Not fully transparent, or the clicks would go to the window below.
const CLEAR: u32 = 0x0100_0000;
const SHADE: u32 = 0x9900_0000;
const RED: u32 = 0xFFFF_0000;

/// Darkens everything but the target, where the user selects the part to crop.
struct Picker {
    w: HWND,
    canvas: Canvas,
    /// Client area of the target, in our coordinates, as all the rest.
    area: RECT,
    selection: Option<Selection>,
    picked: Rc<Cell<Option<RECT>>>,
}

fn grow(r: RECT, by: i32) -> RECT {
    RECT { left: r.left - by, top: r.top - by, right: r.right + by, bottom: r.bottom + by }
}
fn size(r: &RECT) -> (i32, i32) {
    (r.right - r.left, r.bottom - r.top)
}
fn offset(r: RECT, x: i32, y: i32) -> RECT {
    RECT { left: r.left + x, top: r.top + y, right: r.right + x, bottom: r.bottom + y }
}

fn shade(at: POINT, area: &RECT, selection: Option<&RECT>) -> u32 {
    match selection {
        Some(s) if !contains(s, at) && contains(&grow(*s, BORDER), at) => RED,
        _ if contains(area, at) => CLEAR,
        _ => SHADE,
    }
}

impl Picker {
    fn draw(&mut self, dirty: RECT) {
        let (w, h) = (self.canvas.w, self.canvas.h);
        let dirty = RECT { left: dirty.left.max(0), top: dirty.top.max(0), right: dirty.right.min(w), bottom: dirty.bottom.min(h) };
        let (area, selection) = (self.area, self.selection.map(|s| s.rect));
        let pixels = self.canvas.pixels_mut();
        for y in dirty.top..dirty.bottom {
            for x in dirty.left..dirty.right {
                pixels[(y * w + x) as usize] = shade(POINT { x, y }, &area, selection.as_ref());
            }
        }
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
        let info = UPDATELAYEREDWINDOWINFO {
            cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            psize: &SIZE { cx: w, cy: h },
            hdcSrc: self.canvas.dc,
            pptSrc: &POINT::default(),
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            prcDirty: &dirty,
            ..Default::default()
        };
        log_err("crop overlay", unsafe { UpdateLayeredWindowIndirect(self.w, &info) }.ok());
    }
    fn track(&mut self, p: POINT) {
        let Some(s) = &mut self.selection else { return };
        let old = s.rect;
        s.resize(p);
        let (new, mut dirty) = (s.rect, RECT::default());
        let _ = unsafe { UnionRect(&mut dirty, &grow(old, BORDER), &grow(new, BORDER)) };
        self.draw(dirty);
    }
}

impl window::Handler for Picker {
    fn message(&mut self, w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize> {
        let p = window::point(lp);
        let close = || {
            let _ = unsafe { DestroyWindow(w) };
        };
        match msg {
            WM_SETCURSOR => unsafe {
                let mut at = sys::cursor();
                let _ = ScreenToClient(w, &mut at);
                SetCursor(LoadCursorW(None, if contains(&self.area, at) { IDC_CROSS } else { IDC_ARROW }).ok());
                return Some(1);
            },
            WM_KEYUP if wp.0 == VK_ESCAPE.0 as usize => close(),
            WM_LBUTTONDOWN if contains(&self.area, p) => self.selection = Some(Selection::new(self.area, p)),
            WM_LBUTTONDOWN => close(),
            WM_MOUSEMOVE => self.track(p),
            WM_LBUTTONUP if self.selection.is_some() => {
                self.track(p);
                let picked = self.selection.take().filter(|s| s.size().0 > 0 && s.size().1 > 0);
                self.picked.set(picked.map(|s| offset(s.rect, -self.area.left, -self.area.top)));
                close();
            }
            WM_DPICHANGED => {}
            _ => return None,
        }
        Some(0)
    }
}

/// Client area of a window, on the screen.
fn client_area(w: HWND) -> Result<RECT> {
    let (mut r, mut origin) = (RECT::default(), POINT::default());
    unsafe {
        GetClientRect(w, &mut r)?;
        ClientToScreen(w, &mut origin).ok()?;
    }
    Ok(offset(r, origin.x, origin.y))
}

/// Lets the user select part of the client area. None if cancelled.
fn pick(link: &window::Link, target: HWND) -> Result<Option<RECT>> {
    let m = |i| unsafe { GetSystemMetrics(i) };
    let (x, y, width, height) = (m(SM_XVIRTUALSCREEN), m(SM_YVIRTUALSCREEN), m(SM_CXVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN));
    let area = offset(client_area(target)?, -x, -y);
    let w = window::create("", WS_POPUP, WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TOPMOST, (x, y), (width, height))?;
    let picked = Rc::new(Cell::new(None));
    let mut picker = Picker { w, canvas: Canvas::new(width, height)?, area, selection: None, picked: picked.clone() };
    picker.draw(RECT { left: 0, top: 0, right: width, bottom: height });
    window::handle(w, picker);
    if link.set(w) {
        let _ = unsafe { ShowWindow(w, SW_SHOW) };
        win::activate(w);
        window::run();
    }
    Ok(picked.get())
}

/// How a window was before we took it.
struct Taken {
    target: HWND,
    placement: WINDOWPLACEMENT,
    rect: RECT,
    style: isize,
    ex_style: isize,
}
impl Taken {
    fn new(target: HWND) -> Result<Self> {
        let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let mut rect = RECT::default();
        unsafe {
            GetWindowPlacement(target, &mut placement)?;
            GetWindowRect(target, &mut rect)?;
            Ok(Self { target, placement, rect, style: GetWindowLongPtrW(target, GWL_STYLE), ex_style: GetWindowLongPtrW(target, GWL_EXSTYLE) })
        }
    }
    fn maximized(&self) -> bool {
        self.placement.showCmd == SW_SHOWMAXIMIZED.0 as u32
    }
    /// Puts the window inside ours, which already has the size of the crop.
    fn take(&self, w: HWND, crop: RECT) -> Result<()> {
        unsafe {
            SetParent(self.target, Some(w))?;
            SetWindowLongPtrW(self.target, GWL_STYLE, self.style | WS_CHILD.0 as isize);
            SetWindowPos(self.target, None, -crop.left, -crop.top, 0, 0, SWP_NOSIZE | SWP_FRAMECHANGED | SWP_NOZORDER)
        }
    }
    fn give_back(&mut self) {
        let (t, r) = (self.target, self.rect);
        if !unsafe { IsWindow(Some(t)) }.as_bool() {
            return;
        }
        if !self.maximized() {
            self.placement.showCmd = SW_RESTORE.0 as u32;
        }
        unsafe {
            log_err("window position", SetWindowPos(t, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED));
            log_err("window parent", SetParent(t, None).map(|_| ()));
            log_err("window placement", SetWindowPlacement(t, &self.placement));
            SetWindowLongPtrW(t, GWL_EXSTYLE, self.ex_style);
            SetWindowLongPtrW(t, GWL_STYLE, self.style & !(WS_CHILD.0 as isize));
        }
    }
}

enum Crop {
    Reparent(Taken),
    Thumbnail { id: isize, source: RECT },
    Screenshot(Canvas),
}

/// Largest rectangle with the proportions of the content, centred.
fn fit((w, h): (i32, i32), content: (i32, i32)) -> RECT {
    let (w, h, cw, ch) = (w as f32, h as f32, content.0 as f32, content.1 as f32);
    let scale = if w / h > cw / ch { h / ch } else { w / cw };
    let (cw, ch) = (cw * scale, ch * scale);
    let (left, top) = (((w - cw) / 2.0) as i32, ((h - ch) / 2.0) as i32);
    RECT { left, top, right: left + cw as i32, bottom: top + ch as i32 }
}

fn client_size(w: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    let _ = unsafe { GetClientRect(w, &mut r) };
    size(&r)
}

/// The title bar follows the theme of the apps.
fn apply_theme(w: HWND) {
    let dark = BOOL::from(win::light_theme(w!("AppsUseLightTheme")) == Some(false));
    let _ = unsafe { DwmSetWindowAttribute(w, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, size_of::<BOOL>() as u32) };
}

impl Crop {
    fn draw(&self, w: HWND) {
        let to = |content| fit(client_size(w), content);
        match self {
            Self::Reparent(_) => {}
            Self::Thumbnail { id, source } => {
                let p = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_SOURCECLIENTAREAONLY | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE,
                    rcDestination: to(size(source)),
                    rcSource: *source,
                    opacity: 255,
                    fVisible: true.into(),
                    fSourceClientAreaOnly: false.into(),
                };
                log_err("thumbnail", unsafe { DwmUpdateThumbnailProperties(*id, &p) });
            }
            Self::Screenshot(image) => unsafe {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(w, &mut ps);
                let r = to((image.w, image.h));
                SetStretchBltMode(dc, HALFTONE);
                let _ = StretchBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, Some(image.dc), 0, 0, image.w, image.h, SRCCOPY);
                let _ = EndPaint(w, &ps);
            },
        }
    }
}

impl window::Handler for Crop {
    fn message(&mut self, w: HWND, msg: u32, wp: WPARAM, _: LPARAM) -> Option<isize> {
        match (msg, &mut *self) {
            (WM_DESTROY, Self::Reparent(t)) => t.give_back(),
            (WM_DESTROY, Self::Thumbnail { id, .. }) => {
                let _ = unsafe { DwmUnregisterThumbnail(*id) };
            }
            // The one that has to be active is the window inside.
            (WM_MOUSEACTIVATE, Self::Reparent(t)) => unsafe {
                if GetForegroundWindow() != t.target {
                    let _ = SetForegroundWindow(t.target);
                }
                return Some(MA_NOACTIVATE as isize);
            },
            (WM_ACTIVATE, Self::Reparent(t)) => {
                if wp.0 == WA_ACTIVE as usize {
                    let _ = unsafe { SetForegroundWindow(t.target) };
                }
            }
            (WM_DPICHANGED, Self::Reparent(_)) => {}
            (WM_SIZE, Self::Thumbnail { .. }) | (WM_PAINT, Self::Screenshot(_)) => self.draw(w),
            (WM_SETTINGCHANGE, _) => apply_theme(w),
            _ => return None,
        }
        Some(0)
    }
}

/// Creates the window with the crop, which is relative to the client area of the target. The caller shows it.
fn create(mode: Mode, target: HWND, crop: RECT) -> Result<HWND> {
    let title = format!("{} {}", sys::window_text(target), tr("(Cropped)", "(recortada)"));
    let before = Taken::new(target)?;
    let mut origin = client_area(target)?;
    let mut style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
    if let Mode::Reparent = mode {
        style &= !(WS_MAXIMIZEBOX | WS_THICKFRAME);
        if before.maximized() {
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            unsafe { GetMonitorInfoW(MonitorFromWindow(target, MONITOR_DEFAULTTONEAREST), &mut mi) }.ok()?;
            origin = mi.rcWork;
        }
    }
    // From here on it is relative to the whole window.
    let crop = offset(crop, origin.left - before.rect.left, origin.top - before.rect.top);
    let (width, height) = size(&crop);
    // The reparented window goes right over what has been cropped.
    let at = if let Mode::Reparent = mode { (before.rect.left + crop.left, before.rect.top + crop.top) } else { (CW_USEDEFAULT, 0) };
    let w = window::create(&title, style, WINDOW_EX_STYLE(0), at, (width, height))?;
    let made = (|| unsafe {
        let mut content = match mode {
            Mode::Reparent => Crop::Reparent(before),
            Mode::Thumbnail => Crop::Thumbnail { id: DwmRegisterThumbnail(w, target)?, source: crop },
            Mode::Screenshot => {
                let (full, part) = (Canvas::new(before.rect.right - before.rect.left, before.rect.bottom - before.rect.top)?, Canvas::new(width, height)?);
                PrintWindow(target, full.dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).ok()?;
                let _ = BitBlt(part.dc, 0, 0, width, height, Some(full.dc), crop.left, crop.top, SRCCOPY);
                Crop::Screenshot(part)
            }
        };
        let (mut frame, mut dpi) = (RECT { left: 0, top: 0, right: width, bottom: height }, (96, 96));
        GetDpiForMonitor(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut dpi.0, &mut dpi.1)?;
        AdjustWindowRectExForDpi(&mut frame, style, false, WINDOW_EX_STYLE(0), dpi.0)?;
        let (total, stay) = (size(&frame), if let Mode::Reparent = mode { SWP_NOACTIVATE } else { SWP_NOACTIVATE | SWP_NOMOVE });
        SetWindowPos(w, Some(HWND_TOPMOST), at.0.wrapping_add(frame.left), at.1 + frame.top, total.0, total.1, stay)?;
        apply_theme(w);
        match &mut content {
            Crop::Reparent(t) => t.take(w, crop).inspect_err(|_| t.give_back())?,
            _ => content.draw(w),
        }
        window::handle(w, content);
        Ok(w)
    })();
    if made.is_err() {
        let _ = unsafe { DestroyWindow(w) };
    }
    made
}

fn crop(link: window::Link, mode: Mode, target: HWND) -> Result<()> {
    let Some(area) = pick(&link, target)? else { return Ok(()) };
    let made = create(mode, target, area);
    if let (Mode::Reparent, Err(_)) = (mode, &made) {
        let text = tr("That window cannot be put inside another one.", "Esa ventana no se puede meter dentro de otra.");
        unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Crop And Lock"), crate::sys::reading() | MB_ICONERROR) };
    }
    let w = made?;
    if link.set(w) {
        let _ = unsafe { ShowWindow(w, if let Mode::Reparent = mode { SW_SHOWNOACTIVATE } else { SW_SHOW }) };
        window::run();
    } else {
        let _ = unsafe { DestroyWindow(w) };
    }
    Ok(())
}

/// One selection or cropped window, on its own thread.
struct Job {
    worker: window::Worker,
    target: HWND,
}
impl Job {
    fn picking(&self) -> bool {
        let w = self.worker.window();
        // At first it has no window yet.
        w.is_invalid() || win::style(w).contains(WS_POPUP)
    }
}

pub struct CropAndLock {
    cx: Cx,
    hotkeys: [Hotkey; 3],
    jobs: Vec<Job>,
}

impl CropAndLock {
    pub fn new(cx: Cx) -> Self {
        Self { cx, hotkeys: [Hotkey::default(); 3], jobs: vec![] }
    }
    fn start(&mut self, mode: Mode) {
        self.jobs.retain(|j| j.worker.alive());
        let mut target = unsafe { GetForegroundWindow() };
        if let Some(i) = self.jobs.iter().position(Job::picking) {
            // Pressed again while selecting: starts over, perhaps in another mode.
            let old = self.jobs.swap_remove(i);
            old.worker.close();
            target = old.target;
        }
        let ours = win::thread_and_process(target).1 == std::process::id();
        let desktop = matches!(mode, Mode::Reparent) && target == unsafe { GetShellWindow() };
        if target.is_invalid() || ours || desktop || self.cx.private && win::class(target).starts_with("CropAndLock.") {
            return;
        }
        let id = target.0 as isize;
        let worker = window::Worker::spawn(move |link| log_err("Crop And Lock", crop(link, mode, HWND(id as _))));
        self.jobs.push(Job { worker, target });
    }
    fn close_all(&mut self) {
        self.jobs.iter().for_each(|j| j.worker.close());
        // The cropped windows go back to their place before we end.
        let end = Instant::now() + Duration::from_secs(2);
        self.jobs.drain(..).for_each(|j| j.worker.wait(end));
    }
}

impl Module for CropAndLock {
    fn configure(&mut self, p: &Props) {
        let key = |name, letter| p.hotkey(name, keys(true, true, true, false, letter));
        self.hotkeys = [key("reparent-hotkey", b'R'), key("thumbnail-hotkey", b'T'), key("screenshot-hotkey", b'S')];
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        self.hotkeys.iter().enumerate().map(|(i, h)| (i as u8, *h, false)).collect()
    }
    fn event(&mut self, ev: &Event) {
        match ev {
            Event::Hotkey { id: 0, .. } => self.start(Mode::Reparent),
            Event::Hotkey { id: 1, .. } => self.start(Mode::Thumbnail),
            Event::Hotkey { id: 2, .. } => self.start(Mode::Screenshot),
            // Only by its named event.
            Event::Hotkey { id: 3, .. } => self.close_all(),
            _ => {}
        }
    }
}

impl Drop for CropAndLock {
    fn drop(&mut self) {
        self.close_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::StationsAndDesktops::*;

    #[test]
    fn keeps_the_proportions() {
        let r = fit((200, 200), (100, 50));
        assert_eq!((r.left, r.top, size(&r)), (0, 50, (200, 100)));
    }

    #[test]
    fn a_reparented_window_goes_back_as_it_was() {
        // On a desktop of its own: nothing reaches the screen or takes the focus of the user's.
        std::thread::spawn(|| unsafe {
            let desktop = CreateDesktopW(w!("ToysRust.Test"), None, None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None).unwrap();
            SetThreadDesktop(desktop).unwrap();
            let target = window::create("target", WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0), (100, 120), (600, 400)).unwrap();
            let _ = ShowWindow(target, SW_SHOW);
            let state = || (GetAncestor(target, GA_PARENT), win::rect(target), win::style(target), win::ex_style(target));
            let before = state();
            let w = create(Mode::Reparent, target, RECT { left: 10, top: 20, right: 210, bottom: 120 }).unwrap();
            assert_eq!(GetAncestor(target, GA_PARENT), w);
            assert_eq!(client_size(w), (200, 100));
            DestroyWindow(w).unwrap();
            assert_eq!(state(), before);
            DestroyWindow(target).unwrap();
        })
        .join()
        .unwrap();
    }
}
