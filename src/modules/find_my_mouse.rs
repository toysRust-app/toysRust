use super::*;
use crate::{app::log_err, comp::*, logic::{DoubleTap, Shake, Tap}, settings::Argb, sys};
use windows::{
    UI::Composition::ShapeVisual,
    Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    core::{HSTRING, Interface, Result, h},
};
use windows_numerics::Vector3;

const DOUBLE_LEFT_CTRL: i32 = 0;
const DOUBLE_RIGHT_CTRL: i32 = 1;
const SHAKE: i32 = 2;
/// The spotlight goes away after the pointer has been still this long.
const IDLE_MS: u32 = 1000;

struct View {
    overlay: Overlay,
    hole: Hole,
    spot: ShapeVisual,
    /// None until the pointer first moves: the spotlight waits for you to find it.
    last_move: Option<u64>,
    pos: (i32, i32),
    closing: bool,
}

pub struct FindMyMouse {
    cx: Cx,
    hotkey: Hotkey,
    method: i32,
    need_win: bool,
    skip_games: bool,
    dim: Argb,
    light: Argb,
    radius: f32,
    zoom: f32,
    fade: u32,
    excluded: Vec<String>,
    tap: DoubleTap,
    shake: Shake,
    view: Option<View>,
}

impl FindMyMouse {
    pub fn new(cx: Cx) -> Self {
        let none = Argb { a: 0, r: 0, g: 0, b: 0 };
        Self {
            cx, hotkey: Hotkey::default(), method: 0, need_win: false, skip_games: true, dim: none, light: none, radius: 100., zoom: 9., fade: 500,
            excluded: vec![], tap: DoubleTap::default(), shake: Shake::new(1000, 1000, 400), view: None,
        }
    }
    fn active(&self) -> bool {
        self.view.as_ref().is_some_and(|v| !v.closing)
    }
    fn update_raw_mouse(&self) {
        sys::use_raw_mouse(self.cx.index, self.active() || !self.tap.is_idle() || self.method == SHAKE);
    }
    fn start(&mut self) {
        if (self.skip_games && sys::game_mode()) || sys::is_excluded(unsafe { GetForegroundWindow() }, &self.excluded) {
            return;
        }
        if self.view.is_none() {
            match self.build() {
                Ok(v) => self.view = Some(v),
                Err(e) => return log_err("find my mouse", Err(e)),
            }
        }
        let v = self.view.as_mut().unwrap();
        v.closing = false;
        v.last_move = None;
        sys::kill_timer(self.cx.timer(1));
        sys::set_timer(self.cx.timer(0), IDLE_MS);
        v.overlay.raise();
        v.overlay.show(true);
        log_err("find my mouse", self.fade_to(1.));
        self.track(true);
        self.update_raw_mouse();
    }
    fn stop(&mut self) {
        self.tap.reset();
        if self.active() {
            self.view.as_mut().unwrap().closing = true;
            sys::kill_timer(self.cx.timer(0));
            log_err("find my mouse", self.fade_to(0.));
            sys::set_timer(self.cx.timer(1), self.fade_ms() + 50);
        }
        self.update_raw_mouse();
    }
    fn fade_ms(&self) -> u32 {
        if crate::comp::animations() { self.fade } else { 1 }
    }
    fn fade_to(&self, opacity: f32) -> Result<()> {
        let Some(v) = &self.view else { return Ok(()) };
        let a = v.overlay.c.CreateScalarKeyFrameAnimation()?;
        a.InsertKeyFrame(1., opacity)?;
        a.SetDuration(ms(self.fade_ms()))?;
        v.overlay.root.StartAnimation(h!("Opacity"), &a)
    }
    fn build(&self) -> Result<View> {
        let overlay = Overlay::full_screen()?;
        let c = &overlay.c;
        overlay.root.SetOpacity(0.)?;
        let big = self.radius * self.zoom;

        let circle = c.CreateEllipseGeometry()?;
        let shape = c.CreateSpriteShapeWithGeometry(&circle)?;
        shape.SetFillBrush(&c.CreateColorBrushWithColor(color(self.light))?)?;
        shape.SetOffset(v2(big, big))?;
        let spot = c.CreateShapeVisual()?;
        spot.SetSize(v2(big * 2., big * 2.))?;
        spot.SetAnchorPoint(v2(0.5, 0.5))?;
        spot.Shapes()?.Append(&shape)?;
        let hole = Hole::new(c, self.dim)?;
        overlay.root.Children()?.InsertAtTop(&spot)?;
        overlay.root.Children()?.InsertAtTop(&hole.visual)?;

        // Both radii follow the fade: the circle closes in on the pointer as it appears.
        let bind = |on: &windows::UI::Composition::CompositionObject, prop: &HSTRING, expr: String| -> Result<()> {
            let e = c.CreateExpressionAnimationWithExpression(&HSTRING::from(expr))?;
            e.SetReferenceParameter(h!("Root"), &overlay.root)?;
            on.StartAnimation(prop, &e)
        };
        let r = self.radius;
        let radius = format!("Lerp(Vector2({big:.1}, {big:.1}), Vector2({r:.1}, {r:.1}), Root.Opacity)");
        bind(&circle.cast()?, h!("Radius"), radius.clone())?;
        bind(&hole.gradient.cast()?, h!("EllipseRadius"), radius)?;
        bind(&hole.inner.cast()?, h!("Offset"), format!("1.0 - 1.0 / Lerp({big:.1}, {r:.1}, Root.Opacity)"))?;
        Ok(View { overlay, hole, spot, last_move: None, pos: (0, 0), closing: false })
    }
    fn track(&mut self, first: bool) {
        let Some(v) = &mut self.view else { return };
        let pt = sys::cursor();
        if !first && v.pos == (pt.x, pt.y) {
            if v.last_move.is_some_and(|t| sys::now() - t >= IDLE_MS as u64) {
                self.stop();
            }
            return;
        }
        v.pos = (pt.x, pt.y);
        if !first {
            v.last_move = Some(sys::now());
            sys::set_timer(self.cx.timer(0), IDLE_MS);
        }
        let (x, y) = v.overlay.to_client(pt);
        let _ = v.hole.center((x, y));
        let _ = v.spot.SetOffset(Vector3 { x, y, z: 0. });
    }
    fn key(&mut self, vk: u32, down: bool) {
        let wanted = match self.method {
            DOUBLE_LEFT_CTRL => VK_LCONTROL,
            DOUBLE_RIGHT_CTRL => VK_RCONTROL,
            // Letting go of the shortcut must not close what it just opened.
            _ if !down => return,
            _ => return self.stop(),
        };
        if vk != wanted.0 as u32 {
            return self.stop();
        }
        let pt = sys::cursor();
        let allowed = !self.need_win || sys::win_down();
        match self.tap.ctrl(down, sys::now(), (pt.x, pt.y), unsafe { GetDoubleClickTime() } as u64, allowed) {
            Tap::Start => self.start(),
            Tap::Stop => self.stop(),
            Tap::Nothing => self.update_raw_mouse(),
        }
    }
}

impl Module for FindMyMouse {
    fn configure(&mut self, p: &Props) {
        self.view = None;
        self.tap.reset();
        self.hotkey = p.hotkey("activation_shortcut", keys(true, false, true, false, b'F'));
        self.method = p.int("activation_method", 0, 0..=3);
        self.need_win = p.bool("include_win_key", false);
        self.skip_games = p.bool("do_not_activate_on_game_mode", true);
        self.dim = p.color("background_color", "#80000000");
        self.light = p.color("spotlight_color", "#80FFFFFF");
        self.radius = p.int("spotlight_radius", 100, 1..=2000) as f32;
        self.zoom = p.int("spotlight_initial_zoom", 9, 1..=50) as f32;
        self.fade = p.int("animation_duration_ms", 500, 1..=10_000) as u32;
        self.excluded = p.excluded_apps();
        self.shake = Shake::new(p.int("shaking_minimum_distance", 1000, 1..=100_000), p.int("shaking_interval_ms", 1000, 1..=60_000), p.int("shaking_factor", 400, 1..=100_000));
        self.update_raw_mouse();
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        if self.method == 3 { vec![(0, self.hotkey, false)] } else { vec![] }
    }
    fn watches_keys(&self) -> bool {
        true
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Hotkey { .. } if self.active() => self.stop(),
            Event::Hotkey { .. } => self.start(),
            Event::Key { vk, down } => self.key(vk, down),
            Event::RawMouse { buttons: 1.., .. } => self.stop(),
            Event::RawMouse { dx, dy, .. } => {
                if self.method == SHAKE && self.shake.moved(dx, dy, sys::now()) {
                    self.start();
                } else if self.active() {
                    self.track(false);
                }
            }
            Event::Timer(t) if t == self.cx.timer(0) && self.active() => self.track(false),
            Event::Timer(t) if t == self.cx.timer(1) => {
                sys::kill_timer(t);
                self.view = None;
            }
            _ => {}
        }
    }
}

impl Drop for FindMyMouse {
    fn drop(&mut self) {
        sys::use_raw_mouse(self.cx.index, false);
        sys::kill_timer(self.cx.timer(0));
        sys::kill_timer(self.cx.timer(1));
    }
}
