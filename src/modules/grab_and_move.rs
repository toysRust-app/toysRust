use super::{Event, grab_fingers::{Catcher, Reader, follow_touchpads, touch_screen}, *};
use crate::{app::log_err, comp::*, input::{grab::*, touch::{self, Gestures, Host, How, Screen, Slide}}, settings::Argb, sys::{self, WinEventHook}, win::{self, dwm}, zones::Rect};
use std::{cell::RefCell, time::{Duration, Instant}};
use windows::{
    UI::Composition::*,
    Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        System::Threading::*,
        UI::{HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::*,
};
use windows_numerics::Vector3;

const T_WAKE: usize = 0;
const T_STEP: usize = 1;
const T_TOUCH: usize = 2;
const T_TOUCHPAD: usize = 3;
const T_SLIDE: usize = 4;
const WASH: Argb = Argb { a: 0x66, r: 255, g: 255, b: 255 };
const GOLD: Argb = Argb { a: 255, r: 255, g: 185, b: 0 };
const BLACK: Argb = Argb { a: 255, r: 0, g: 0, b: 0 };
const WHITE: Argb = Argb { a: 255, r: 255, g: 255, b: 255 };

fn from(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}
fn rect(w: HWND) -> Option<Rect> {
    win::rect(w).map(from)
}
fn remote() -> bool {
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

/// What covers the window while it is dragged. Windows draws it, so moving it costs next to nothing.
struct Frame {
    overlay: Overlay,
    shape: ShapeVisual,
    geometry: CompositionRoundedRectangleGeometry,
    info: Option<ContainerVisual>,
    scale: f32,
    /// From the window's rectangle, which has invisible edges, to what is seen of it.
    margins: Rect,
    drawn: Option<Rect>,
}

impl Frame {
    fn new(w: HWND, info: bool) -> Result<Self> {
        let overlay = Overlay::full_screen()?;
        let c = overlay.c.clone();
        let geometry = c.CreateRoundedRectangleGeometry()?;
        let sprite = c.CreateSpriteShapeWithGeometry(&geometry)?;
        sprite.SetFillBrush(&c.CreateColorBrushWithColor(color(WASH))?)?;
        sprite.SetStrokeBrush(&c.CreateColorBrushWithColor(color(GOLD))?)?;
        let shape = c.CreateShapeVisual()?;
        shape.Shapes()?.Append(&sprite)?;
        overlay.root.Children()?.InsertAtTop(&shape)?;
        let info = if info { Some(c.CreateContainerVisual()?) } else { None };
        if let Some(i) = &info {
            overlay.root.Children()?.InsertAtTop(i)?;
        }
        let mut me = Self { overlay, shape, geometry, info, scale: 1., margins: Rect::default(), drawn: None };
        me.measure(w)?;
        sprite.SetStrokeThickness(me.stroke())?;
        Ok(me)
    }
    fn stroke(&self) -> f32 {
        (4. * self.scale).trunc()
    }
    fn measure(&mut self, w: HWND) -> Result<()> {
        self.scale = unsafe { GetDpiForWindow(w) }.max(96) as f32 / 96.;
        self.margins = match (rect(w), dwm::<RECT>(w, DWMWA_EXTENDED_FRAME_BOUNDS)) {
            (Some(r), Some(f)) => Rect::new((f.left - r.left).max(0), (f.top - r.top).max(0), (r.right - f.right).max(0), (r.bottom - f.bottom).max(0)),
            _ => Rect::default(),
        };
        let corner = if remote() { 0. } else { win::corner_radius(w) as f32 * self.scale };
        let radius = (corner - self.stroke() / 2.).max(0.);
        self.drawn = None;
        self.geometry.SetCornerRadius(v2(radius, radius))
    }
    fn place(&mut self, r: Rect) -> Result<()> {
        let Some(old) = self.drawn.replace(r).map_or(Some(None), |old| (old != r).then_some(Some(old))) else { return Ok(()) };
        let m = self.margins;
        let (w, h) = ((r.width() - m.left - m.right).max(0) as f32, (r.height() - m.top - m.bottom).max(0) as f32);
        let (x, y) = self.overlay.to_client(POINT { x: r.left + m.left, y: r.top + m.top });
        self.shape.SetOffset(Vector3 { x, y, z: 0. })?;
        if old.is_none_or(|o| (o.width(), o.height()) != (r.width(), r.height())) {
            let line = self.stroke();
            self.shape.SetSize(v2(w, h))?;
            self.geometry.SetOffset(v2(line / 2., line / 2.))?;
            self.geometry.SetSize(v2((w - line).max(0.), (h - line).max(0.)))?;
        }
        if let Some(info) = &self.info {
            let c = &self.overlay.c;
            let line = |t: String| Text::new(c, &t, (11. * self.scale).round(), 400, WHITE, 1000.);
            let lines = [line(format!("X: {}  Y: {}", r.left, r.top))?, line(format!("W: {}  H: {}", r.width(), r.height()))?];
            let pad = 10. * self.scale;
            let box_w = lines[0].width.max(lines[1].width) + 2. * pad;
            let children = info.Children()?;
            children.RemoveAll()?;
            let back = c.CreateSpriteVisual()?;
            back.SetBrush(&c.CreateColorBrushWithColor(color(BLACK))?)?;
            children.InsertAtTop(&back)?;
            let mut top = pad;
            for l in &lines {
                l.visual.SetOffset(Vector3 { x: ((box_w - l.width) / 2.).round(), y: top, z: 0. })?;
                children.InsertAtTop(&l.visual)?;
                top += l.height.round();
            }
            back.SetSize(v2(box_w, top + pad))?;
            info.SetOffset(Vector3 { x: (x + (w - box_w) / 2.).round(), y: (y + (h - top - pad) / 2.).round(), z: 0. })?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum By {
    Mouse,
    Touchpad,
    Screen,
}

/// A window being moved or resized. Windows are asked to change without waiting for them, and not
/// asked again until they did.
struct Drag {
    w: HWND,
    press: Press,
    by: By,
    handle: Handle,
    /// At the start when moving, at the last step when resizing.
    from: (i32, i32),
    rect: Rect,
    seen: (i32, i32),
    stepped: Option<Instant>,
    sent: Option<(Rect, Rect, Instant)>,
    want: Option<Rect>,
    frame: Option<Frame>,
    /// It was maximized, so its invisible edges are changing.
    restoring: bool,
    /// How it was when two fingers began to pinch it.
    pinched: Option<Rect>,
}

/// Programs lay out faster when they know that more sizes are coming.
fn tell_sizes(w: HWND, coming: bool) {
    let _ = unsafe { PostMessageW(Some(w), if coming { WM_ENTERSIZEMOVE } else { WM_EXITSIZEMOVE }, WPARAM(0), LPARAM(0)) };
}

impl Drag {
    fn new(w: HWND, press: Press, by: By, info: bool) -> Option<Self> {
        let rect = rect(w)?;
        let handle = Handle::closest(press.at, rect);
        let handle = if press.opposite { handle.across() } else { handle };
        if press.resizes() {
            tell_sizes(w, true);
        }
        let mut me = Self { w, press, by, handle, from: press.at, rect, seen: press.at, stepped: None, sent: None, want: None, frame: None, restoring: false, pinched: None };
        match Frame::new(w, info) {
            Ok(mut f) => {
                log_err("grab and move frame", f.place(rect));
                let _ = unsafe { SetLayeredWindowAttributes(f.overlay.hwnd, COLORREF(0), 255, LWA_ALPHA) };
                f.overlay.show(true);
                me.frame = Some(f);
                me.shape();
            }
            Err(e) => log_err("grab and move frame", Err(e)),
        }
        Some(me)
    }
    fn sizes(&self) -> bool {
        self.press.resizes() || self.pinched.is_some()
    }
    /// The frame catches the pointer to give it the right shape. Not from the fingers on the screen: one more
    /// may come.
    fn shape(&self) {
        if self.by == By::Screen {
            return;
        }
        let shape = match (self.press.resizes() && self.pinched.is_none(), self.handle) {
            (false, _) => IDC_SIZEALL,
            (_, Handle { x: 0, .. }) => IDC_SIZENS,
            (_, Handle { y: 0, .. }) => IDC_SIZEWE,
            (_, Handle { x, y }) if x == y => IDC_SIZENWSE,
            _ => IDC_SIZENESW,
        };
        if let Some(f) = &self.frame {
            sys::catch_pointer(f.overlay.hwnd, shape);
        }
    }
    fn place(&mut self, r: Rect) {
        if let Some(f) = &mut self.frame {
            log_err("grab and move frame", f.place(r));
        }
    }
    fn moved(&mut self, at: (i32, i32)) {
        self.seen = at;
        if self.stepped.is_none_or(|t| t.elapsed() >= Duration::from_millis(16)) {
            self.step(false);
        }
    }
    /// Brings the window to the last position of the pointer.
    fn step(&mut self, last: bool) {
        self.observe();
        if self.pinched.is_some() {
            if last {
                self.request(self.rect, true);
            }
            return;
        }
        let (at, resizes) = (self.seen, self.press.resizes());
        if at == self.from && self.stepped.is_none() {
            return;
        }
        let first = self.stepped.replace(Instant::now()).is_none();
        if first && unsafe { IsZoomed(self.w) }.as_bool() {
            self.unmaximize(at);
        }
        let (dx, dy) = (at.0 - self.from.0, at.1 - self.from.1);
        if !resizes {
            let to = self.rect.offset(dx, dy);
            self.request(to, last);
            return self.place(to);
        }
        self.from = at;
        if self.press.opposite {
            self.rect = self.handle.drag(self.rect, -dx, -dy);
        } else if self.by != By::Mouse {
            self.rect = self.handle.drag(self.rect, dx, dy);
        } else {
            let handle = Handle::closest(at, self.rect);
            if std::mem::replace(&mut self.handle, handle) != handle {
                self.shape();
            }
            self.rect = handle.drag(self.rect, dx, dy);
        }
        self.request(self.rect, last);
    }
    fn pinch(&mut self) {
        self.step(false);
        if !self.press.resizes() {
            self.rect = self.rect.offset(self.seen.0 - self.from.0, self.seen.1 - self.from.1);
            tell_sizes(self.w, true);
        }
        if unsafe { IsZoomed(self.w) }.as_bool() {
            self.unmaximize(self.seen);
        }
        (self.from, self.stepped, self.pinched) = (self.seen, Some(Instant::now()), Some(self.rect));
        self.shape();
    }
    fn spread(&mut self, around: (f64, f64), by: (i32, i32)) {
        let Some(from) = self.pinched else { return };
        let limit = |x, y| unsafe { (GetSystemMetrics(x), GetSystemMetrics(y)) };
        self.rect = touch::resize_around(from, around, by, limit(SM_CXMINTRACK, SM_CYMINTRACK), limit(SM_CXMAXTRACK, SM_CYMAXTRACK));
        self.observe();
        self.request(self.rect, false);
    }
    /// One of the two fingers was lifted and the other goes on moving the window.
    fn move_again(&mut self, at: (i32, i32)) {
        self.step(true);
        self.pinched = None;
        tell_sizes(self.w, false);
        (self.from, self.seen) = (at, at);
    }
    fn unmaximize(&mut self, at: (i32, i32)) {
        let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if unsafe { GetWindowPlacement(self.w, &mut p) }.is_err() {
            return;
        }
        let normal = from(p.rcNormalPosition);
        let grabbed = if self.press.resizes() { at } else { self.from };
        self.rect = restored(grabbed, self.rect, (normal.width(), normal.height()));
        self.from = at;
        self.restoring = true;
        let _ = unsafe { ShowWindowAsync(self.w, SW_RESTORE) };
        self.submit(self.rect, true);
        if self.press.resizes() && !self.press.opposite {
            self.handle = Handle::closest(at, self.rect);
            self.shape();
        }
    }
    fn request(&mut self, to: Rect, now: bool) {
        self.want = None;
        match self.sent {
            Some((_, sent, _)) if sent == to => {}
            Some(_) if !now => self.want = Some(to),
            None if rect(self.w) == Some(to) => {}
            _ => self.submit(to, self.sizes()),
        }
    }
    fn submit(&mut self, to: Rect, size: bool) {
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS | if size { Default::default() } else { SWP_NOSIZE };
        let before = rect(self.w).unwrap_or(to);
        if unsafe { SetWindowPos(self.w, None, to.left, to.top, to.width(), to.height(), flags) }.is_ok() {
            self.sent = Some((before, to, Instant::now()));
        }
    }
    fn observe(&mut self) {
        let Some(now) = rect(self.w) else { return };
        if let Some((before, to, at)) = self.sent
            && (now == to || now != before || at.elapsed() >= Duration::from_millis(100))
        {
            self.sent = None;
            if self.restoring && !unsafe { IsZoomed(self.w) }.as_bool() {
                self.restoring = false;
                let w = self.w;
                self.frame.iter_mut().for_each(|f| log_err("grab and move frame", f.measure(w)));
            }
            if let Some(want) = self.want.take() {
                self.submit(want, self.sizes());
            }
        }
        // The frame goes with the window, not with the pointer: some programs take a while.
        if self.sizes() {
            self.place(now);
        }
    }
}

impl Drop for Drag {
    fn drop(&mut self) {
        if self.sizes() {
            tell_sizes(self.w, false);
        }
    }
}

/// The keyboard filter notices the modifier; only then is the mouse hooked.
pub struct GrabAndMove {
    cx: Cx,
    engine: Rc<RefCell<Engine>>,
    skip_games: bool,
    show_info: bool,
    excluded: Vec<String>,
    target: HWND,
    drag: Option<Drag>,
    pointer: (i32, i32),
    hooked: bool,
    foreground: Option<WinEventHook>,
    gestures: Gestures,
    screen: Screen,
    slide: Slide,
    catcher: Rc<Catcher>,
    touchpads: Rc<RefCell<Reader>>,
    following: bool,
}

fn send(e: &mut Engine) {
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let input: Vec<_> = e.send.drain(..).map(|s| {
        let key = |k: Key, up| {
            let mut flags = if up { KEYEVENTF_KEYUP } else { Default::default() };
            if k.extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            sys::Input::Key(VIRTUAL_KEY(k.vk as u16), k.scan as u16, flags)
        };
        // Injected buttons are the physical ones.
        let button = |b, up| sys::Input::Mouse(match ((b == Button::Right) != swapped, up) {
            (false, false) => MOUSEEVENTF_LEFTDOWN,
            (false, true) => MOUSEEVENTF_LEFTUP,
            (true, false) => MOUSEEVENTF_RIGHTDOWN,
            (true, true) => MOUSEEVENTF_RIGHTUP,
        });
        match s {
            Send::KeyDown(k) => key(k, false),
            Send::KeyUp(k) => key(k, true),
            Send::Down(b) => button(b, false),
            Send::Up(b) => button(b, true),
            Send::Nothing => sys::Input::Key(VIRTUAL_KEY(0xFF), 0, KEYEVENTF_KEYUP),
        }
    }).collect();
    sys::send_all(&input);
}

fn in_game(skip: bool) -> bool {
    // Remote sessions may look like full-screen games.
    skip && !remote() && sys::game_mode()
}

/// Something else is pressed, so this is some other shortcut.
fn busy_keys(e: &Engine) -> bool {
    let buttons_and_modifiers = |k: u16| matches!(k, 0..=6 | 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5 | 0xFF..);
    let other = if e.win { sys::is_down(VK_MENU) } else { sys::win_down() };
    other || [VK_CONTROL, VK_SHIFT].iter().any(|k| sys::is_down(*k) && !e.is_opposite(k.0 as u32))
        || (0..256).any(|k| !buttons_and_modifiers(k) && sys::is_down(VIRTUAL_KEY(k)))
}

/// Parts of Windows itself, by class and program.
fn is_system(w: HWND) -> bool {
    match win::class(w).as_str() {
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "NotifyIconOverflowWindow" | "TopLevelWindowForOverflowXamlIsland" | "tooltips_class32" | "#32768"
        | "MultitaskingViewFrame" | "XamlExplorerHostIslandWindow" | "Windows.UI.Composition.DesktopWindowContentBridge" | "Shell_InputSwitchTopLevelWindow" => true,
        class @ ("Windows.UI.Core.CoreWindow" | "ControlCenterWindow" | "WindowsDashboard") => {
            let hosts: &[&str] = match class {
                "ControlCenterWindow" => &["SHELLHOST.EXE"],
                "WindowsDashboard" => &["WIDGETBOARD.EXE"],
                _ => &["STARTMENUEXPERIENCEHOST.EXE", "SHELLEXPERIENCEHOST.EXE", "SEARCHHOST.EXE"],
            };
            let path = sys::process_path(w).to_uppercase();
            hosts.iter().any(|h| path.contains(h))
        }
        _ => false,
    }
}

fn window_at(at: (i32, i32)) -> Option<HWND> {
    let pt = POINT { x: at.0, y: at.1 };
    let usable = |w: HWND| {
        let root = unsafe { GetAncestor(w, GA_ROOT) };
        let w = if root.is_invalid() { w } else { root };
        (!w.is_invalid() && win::thread_and_process(w).1 != unsafe { GetCurrentProcessId() } && !is_system(w)).then_some(w)
    };
    let front = || usable(unsafe { GetForegroundWindow() });
    // Remote sessions do not always tell the right window.
    if remote() && let Some(w) = front() {
        return Some(w);
    }
    let inside = |w: &HWND| rect(*w).is_some_and(|r| (r.left..r.right).contains(&pt.x) && (r.top..r.bottom).contains(&pt.y));
    usable(unsafe { WindowFromPoint(pt) }).or_else(|| front().filter(inside))
}

impl GrabAndMove {
    pub fn new(cx: Cx) -> Self {
        Self { cx, engine: Default::default(), skip_games: true, show_info: false, excluded: vec![], target: HWND::default(), drag: None, pointer: (0, 0), hooked: false, foreground: None,
            gestures: Gestures::default(), screen: Screen::default(), slide: Slide::default(), catcher: Default::default(), touchpads: Default::default(), following: false }
    }
    fn ask(&mut self, press: Press) -> Answer {
        if in_game(self.skip_games) {
            return Answer::NotNow;
        }
        match self.window(press.at, press.resizes()) {
            Some(w) => {
                self.target = w;
                Answer::Yes
            }
            _ => Answer::NotHere,
        }
    }
    fn window(&self, at: (i32, i32), resize: bool) -> Option<HWND> {
        let w = self.catcher.below(|| window_at(at))?;
        (!sys::is_excluded(w, &self.excluded) && (!resize || win::style(w).contains(WS_THICKFRAME))).then_some(w)
    }
    /// The engine and the window, for `Screen` and `Slide`.
    fn fingers(&mut self, by: By, f: impl FnOnce(&mut Fingers, &mut Screen, &mut Slide, &Gestures)) {
        let (mut screen, mut slide, gestures) = (std::mem::take(&mut self.screen), std::mem::take(&mut self.slide), self.gestures);
        f(&mut Fingers { module: self, by }, &mut screen, &mut slide, &gestures);
        (self.screen, self.slide) = (screen, slide);
        if self.slide.busy() {
            sys::set_timer(self.cx.timer(T_SLIDE), 15);
        } else {
            sys::kill_timer(self.cx.timer(T_SLIDE));
        }
        self.look_for_fingers();
    }
    /// They are looked for only while the modifier is held.
    fn look_for_fingers(&mut self) {
        let e = self.engine.borrow();
        let (session, waiting) = (e.in_session(), e.armed() && e.phase() == Phase::Idle);
        drop(e);
        if !session {
            self.catcher.come_back();
        }
        self.catcher.show(self.screen.busy() || (waiting && self.gestures.any() && touch_screen()), self.cx.timer(T_TOUCH));
        let follow = self.gestures.any() && (session || self.slide.busy());
        if std::mem::replace(&mut self.following, follow) != follow {
            follow_touchpads(&self.touchpads, follow, self.cx.timer(T_TOUCHPAD));
        }
    }
    /// Does what the engine decided inside the hooks.
    fn settle(&mut self) {
        let asked = self.engine.borrow().phase();
        if let Phase::Asking { press, .. } = asked {
            let answer = self.ask(press);
            let mut e = self.engine.borrow_mut();
            e.decide(answer);
            send(&mut e);
        }
        let e = self.engine.borrow();
        let (phase, mouse, session) = (e.phase(), e.needs_mouse(), e.in_session());
        drop(e);
        self.hook(mouse);
        if session != self.foreground.is_some() {
            self.foreground = session.then(|| WinEventHook::new(EVENT_SYSTEM_FOREGROUND, 0)).flatten();
        }
        let press = if let Phase::Dragging(p) | Phase::Gesture(p) = phase { Some(p) } else { None };
        if self.drag.as_ref().is_some_and(|d| press != Some(d.press)) {
            sys::kill_timer(self.cx.timer(T_STEP));
            if let Some(mut d) = self.drag.take() {
                if d.by == By::Mouse {
                    d.seen = self.pointer;
                }
                d.step(true);
            }
        }
        if self.drag.is_none()
            && let Some(p) = press
        {
            self.drag = Drag::new(self.target, p, By::Mouse, self.show_info);
            if self.drag.is_some() {
                sys::set_timer(self.cx.timer(T_STEP), 10);
            }
        }
    }
    fn hook(&mut self, on: bool) {
        if std::mem::replace(&mut self.hooked, on) == on {
            return;
        }
        let (engine, catcher) = (self.engine.clone(), self.catcher.clone());
        sys::filter_mouse(self.cx.index, on.then(|| Box::new(move |msg: u32, info: &MSLLHOOKSTRUCT| {
            if info.flags & LLMHF_INJECTED != 0 {
                return false;
            }
            if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN) {
                catcher.step_aside();
            }
            let (Ok(mut e), at) = (engine.try_borrow_mut(), (info.pt.x, info.pt.y)) else { return false };
            let taken = match msg {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                    let opposite = [VK_CONTROL, VK_SHIFT].iter().any(|k| e.is_opposite(k.0 as u32) && sys::is_down(*k));
                    e.press(if msg == WM_LBUTTONDOWN { Button::Left } else { Button::Right }, at, opposite)
                }
                WM_LBUTTONUP => e.release(Button::Left),
                WM_RBUTTONUP => e.release(Button::Right),
                _ => {
                    e.moved(at);
                    false
                }
            };
            send(&mut e);
            taken
        }) as sys::MouseFilter));
    }
    fn abandon(&mut self) {
        let mut e = self.engine.borrow_mut();
        e.abandon();
        send(&mut e);
        drop(e);
        self.settle();
        (self.screen, self.slide) = Default::default();
        sys::kill_timer(self.cx.timer(T_SLIDE));
        self.look_for_fingers();
    }
}

/// What the fingers ask of the window below them, or of the one below the pointer.
struct Fingers<'a> {
    module: &'a mut GrabAndMove,
    by: By,
}

impl Host for Fingers<'_> {
    fn held(&self) -> bool {
        self.module.engine.borrow().armed()
    }
    fn idle(&self) -> bool {
        self.module.engine.borrow().phase() == Phase::Idle && self.module.drag.is_none()
    }
    fn active(&self) -> bool {
        matches!(self.module.engine.borrow().phase(), Phase::Gesture(_)) && self.module.drag.as_ref().is_some_and(|d| d.by == self.by)
    }
    fn can_move(&mut self, at: touch::At) -> bool {
        !in_game(self.module.skip_games) && self.module.window(at, false).is_some()
    }
    fn begin(&mut self, how: How, at: touch::At) -> bool {
        let m = &mut *self.module;
        if m.drag.is_some() || in_game(m.skip_games) {
            return false;
        }
        if self.by == By::Touchpad {
            m.catcher.step_aside();
        }
        let resize = how != How::Move;
        let Some(w) = m.window(at, resize) else { return false };
        if how == How::Drag && rect(w).is_none_or(|r| touch::in_dead_zone(at, r)) {
            return false;
        }
        let press = Press { button: if resize { Button::Right } else { Button::Left }, at, opposite: false };
        if !m.engine.borrow_mut().gesture(press) {
            return false;
        }
        m.drag = Drag::new(w, press, self.by, m.show_info);
        let Some(d) = &mut m.drag else {
            m.engine.borrow_mut().end_gesture();
            return false;
        };
        if how == How::Pinch {
            d.pinch();
        }
        sys::set_timer(m.cx.timer(T_STEP), 10);
        true
    }
    fn to(&mut self, at: touch::At) {
        self.module.drag.iter_mut().for_each(|d| d.moved(at));
    }
    fn pinch(&mut self) -> bool {
        let Some(d) = self.module.drag.as_mut().filter(|d| win::style(d.w).contains(WS_THICKFRAME)) else { return false };
        d.pinch();
        true
    }
    fn spread(&mut self, around: (f64, f64), by: touch::At) {
        self.module.drag.iter_mut().for_each(|d| d.spread(around, by));
    }
    fn move_again(&mut self, at: touch::At) {
        self.module.drag.iter_mut().for_each(|d| d.move_again(at));
    }
    fn finish(&mut self) {
        self.module.engine.borrow_mut().end_gesture();
        self.module.settle();
    }
    fn cursor(&self) -> touch::At {
        let p = sys::cursor();
        (p.x, p.y)
    }
    fn lead(&mut self, at: touch::At) -> touch::At {
        // Windows keeps it on the screens.
        if unsafe { SetCursorPos(at.0, at.1) }.is_ok() { self.cursor() } else { at }
    }
    fn screen_width(&self, at: touch::At) -> i32 {
        let r = sys::monitor_rect(POINT { x: at.0, y: at.1 });
        r.right - r.left
    }
}

impl Module for GrabAndMove {
    fn configure(&mut self, p: &Props) {
        self.abandon();
        self.skip_games = p.bool("doNotActivateOnGameMode", true);
        self.show_info = p.bool("showGeometry", false);
        self.excluded = p.apps(&["excluded_apps"]);
        let mut e = self.engine.borrow_mut();
        e.win = p.int("modifierKey", 0, 0..=i32::MAX) == 1;
        e.absorb_alt = p.bool("shouldAbsorbAlt", true);
        e.resize = p.bool("useAltResize", true);
        e.opposite = match p.int("oppositeResizeModifier", 0, 0..=3) {
            1 => Opposite::Shift,
            2 => Opposite::Disabled,
            _ => Opposite::Ctrl,
        };
        e.threshold = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
        self.gestures = Gestures { one_moves: p.bool("separateMove", false), two_resize: p.bool("separateResize", false), pinch: p.bool("separatePinch", false), threshold: e.threshold };
        drop(e);

        let (engine, wake) = (self.engine.clone(), self.cx.timer(T_WAKE));
        let (skip_games, excluded) = (self.skip_games, p.apps(&["excluded_apps_for_modifier"]));
        sys::filter_keys(self.cx.index, Some(Box::new(move |info, down| {
            if info.flags.contains(LLKHF_INJECTED) {
                return false;
            }
            let Ok(mut e) = engine.try_borrow_mut() else { return false };
            let before = (e.in_session(), e.phase());
            let key = Key { vk: info.vkCode, scan: info.scanCode, extended: info.flags.contains(LLKHF_EXTENDED) };
            let busy = !e.in_session() && down && busy_keys(&e);
            let taken = e.key(key, down, || !busy && !sys::is_excluded(unsafe { GetForegroundWindow() }, &excluded) && !in_game(skip_games));
            send(&mut e);
            if before != (e.in_session(), e.phase()) {
                sys::push(Event::Timer(wake));
            }
            taken
        })));
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Timer(t) if t == self.cx.timer(T_WAKE) => {
                self.settle();
                self.look_for_fingers();
            }
            Event::Timer(t) if t == self.cx.timer(T_TOUCH) => {
                let (moments, other) = Catcher::read();
                self.fingers(By::Screen, |h, screen, _, o| {
                    // All of them, whatever the first ones say.
                    let ours = moments.iter().fold(!other, |ours, down| screen.contacts(h, o, down) & ours);
                    if !ours {
                        h.module.catcher.step_aside();
                    }
                });
            }
            Event::Timer(t) if t == self.cx.timer(T_TOUCHPAD) => {
                let touch = self.touchpads.borrow().pad.touch(sys::now());
                self.fingers(By::Touchpad, |h, _, slide, o| slide.report(h, &touch, o));
            }
            Event::Timer(t) if t == self.cx.timer(T_SLIDE) => {
                let touch = self.touchpads.borrow().pad.touch(sys::now());
                self.fingers(By::Touchpad, |h, _, slide, o| slide.tick(h, &touch, o));
            }
            Event::Timer(t) if t == self.cx.timer(T_STEP) => self.drag.iter_mut().for_each(|d| d.step(false)),
            Event::Mouse { pt, .. } if self.hooked => {
                self.pointer = (pt.x, pt.y);
                self.settle();
                self.drag.iter_mut().filter(|d| d.by == By::Mouse).for_each(|d| d.moved((pt.x, pt.y)));
            }
            // The release of a key goes unnoticed over an administrator's window or the lock screen.
            Event::Win { event: EVENT_SYSTEM_FOREGROUND, hwnd, .. } if self.foreground.is_some() && self.drag.as_ref().is_none_or(|d| d.w != hwnd) => {
                let held = if self.engine.borrow().win { sys::win_down() } else { sys::is_down(VK_MENU) };
                if !held {
                    self.abandon();
                }
            }
            Event::SessionLock(true) => self.abandon(),
            _ => {}
        }
    }
}

impl Drop for GrabAndMove {
    fn drop(&mut self) {
        sys::filter_keys(self.cx.index, None);
        self.abandon();
        self.hook(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use windows::Win32::UI::Input::Pointer::*;

    const TITLE: PCWSTR = w!("ToysRust touch test");
    type Moment<'a> = (&'a [(i32, i32)], &'a [POINTER_FLAGS]);

    fn pump(ms: u64, mut each: impl FnMut(&Event)) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            let mut msg = MSG::default();
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&msg) };
            }
            while let Some(e) = sys::pop() {
                each(&e);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The window that `fingers_on_a_real_screen` touches: those of the same program are left alone.
    #[test]
    #[ignore = "started by another test"]
    fn a_window_to_touch() {
        // Or it would be larger than asked on a scaled screen.
        unsafe { windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }.unwrap();
        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
        unsafe { CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE, w!("STATIC"), TITLE, style, 200, 200, 600, 400, None, None, None, None) }.unwrap();
        pump(8000, |_| {});
    }

    /// Windows makes the touches, so it says whether they arrive as from a real screen. The transparent window
    /// is over everything meanwhile, and gets them all.
    #[test]
    #[ignore = "needs a desktop: touches a window of its own for a second"]
    fn fingers_on_a_real_screen() {
        unsafe { windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }.unwrap();
        unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) }.unwrap();
        // Never in the middle of someone's work.
        let idle = || {
            let mut l = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
            unsafe { GetLastInputInfo(&mut l) }.unwrap();
            (sys::now() as u32).wrapping_sub(l.dwTime)
        };
        while idle() < 20_000 {
            std::thread::sleep(Duration::from_millis(500));
        }
        let mut child = Command::new(std::env::current_exe().unwrap()).args(["--exact", "modules::grab_and_move::tests::a_window_to_touch", "--ignored"]).stdout(Stdio::null()).spawn().unwrap();
        sys::create_host().unwrap();
        let mut found = Err(Error::empty());
        for _ in 0..100 {
            found = unsafe { FindWindowW(None, TITLE) };
            if found.is_ok() {
                break;
            }
            pump(20, |_| {});
        }
        let w = found.unwrap();
        pump(300, |_| {});
        unsafe { InitializeTouchInjection(2, TOUCH_FEEDBACK_NONE) }.unwrap();
        let root = std::env::temp_dir().join(format!("toysrust-touch-{}", std::process::id()));
        let mut m = GrabAndMove::new(Cx { index: 0, store: Rc::new(Store { root }), private: true });
        m.skip_games = false;
        let touch = |points: &[(i32, i32)], flags: &[POINTER_FLAGS]| {
            let contact = |(i, (&(x, y), &flags)): (usize, (&(i32, i32), &POINTER_FLAGS))| POINTER_TOUCH_INFO {
                pointerInfo: POINTER_INFO { pointerType: PT_TOUCH, pointerId: i as u32, pointerFlags: flags, ptPixelLocation: POINT { x, y }, ..Default::default() },
                ..Default::default()
            };
            let all: Vec<_> = points.iter().zip(flags).enumerate().map(contact).collect();
            unsafe { InjectTouchInput(&all) }.unwrap();
        };
        let down = POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
        let on = POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
        let up = POINTER_FLAG_UP;
        let mut gone = |pinch: bool, moments: &[Moment]| {
            let start = rect(w).unwrap();
            m.gestures = Gestures { one_moves: true, two_resize: true, pinch, threshold: (4, 4) };
            assert!(m.engine.borrow_mut().key(Key { vk: 0xA4, scan: 0x38, extended: false }, true, || true));
            m.catcher.show(true, m.cx.timer(T_TOUCH));
            pump(50, |_| {});
            for p in moments[0].0 {
                assert_eq!(win::class(unsafe { WindowFromPoint(POINT { x: p.0, y: p.1 }) }), "ToysRust.Touch", "nothing else may be touched");
            }
            for (points, flags) in moments {
                touch(points, flags);
                pump(60, |e| m.event(e));
            }
            pump(150, |e| m.event(e));
            assert!(m.drag.is_none() && !m.screen.busy());
            m.engine.borrow_mut().key(Key { vk: 0xA4, scan: 0x38, extended: false }, false, || true);
            m.look_for_fingers();
            assert!(!unsafe { IsWindowVisible(FindWindowW(w!("ToysRust.Touch"), None).unwrap()) }.as_bool());
            let r = rect(w).unwrap();
            (r.left - start.left, r.top - start.top, r.width() - start.width(), r.height() - start.height())
        };
        let moved = gone(false, &[(&[(500, 400)], &[down]), (&[(520, 410)], &[on]), (&[(540, 430)], &[on]), (&[(540, 430)], &[up])]);
        // Near the right edge, both fingers together. Two fingers count from their first movement.
        let resized = gone(false, &[(&[(800, 380)], &[down]), (&[(800, 380), (800, 460)], &[on, down]), (&[(830, 380), (830, 460)], &[on, on]), (&[(860, 380), (860, 460)], &[on, on]), (&[(860, 380), (860, 460)], &[up, up])]);
        let pinched = gone(true, &[(&[(500, 400)], &[down]), (&[(500, 400), (600, 400)], &[on, down]), (&[(480, 400), (620, 400)], &[on, on]), (&[(460, 380), (640, 420)], &[on, on]), (&[(460, 380), (640, 420)], &[up, up])]);
        let _ = child.kill().and_then(|()| child.wait());
        assert_eq!((moved, resized), ((40, 30, 0, 0), (0, 0, 30, 0)));
        assert_eq!((pinched.2, pinched.3), (40, 40));
    }
}
