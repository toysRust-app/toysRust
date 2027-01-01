use super::*;
use crate::{app::log_err, comp::*, settings::Argb, sys};
use windows::{
    UI::Composition::*,
    Win32::{Foundation::POINT, UI::WindowsAndMessaging::*},
    core::{Interface, Result, h},
};

/// Presses shorter than this are clicks (one ripple); longer ones show a held ring.
const HOLD_MS: u32 = 180;
const T_HOLD: usize = 0; // and 1, one per button
const T_RAISE: usize = 2;
const T_CLEAN: usize = 3;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Dots,
    Ripple,
    Spotlight,
}

struct Dot {
    shape: CompositionSpriteShape,
    geometry: CompositionEllipseGeometry,
    brush: CompositionColorBrush,
}

#[derive(Default)]
struct Button {
    down: bool,
    at: POINT,
    time: u32,
    held: Vec<Dot>,
}

struct View {
    overlay: Overlay,
    shapes: CompositionShapeCollection,
    hole: Option<Hole>,
    always: Option<Dot>,
    /// Shapes that finished animating at the given time and must be removed.
    expiring: Vec<(u64, CompositionSpriteShape)>,
}

pub struct Highlighter {
    cx: Cx,
    hotkey: Hotkey,
    mode: Mode,
    colors: [Argb; 2],
    always: Argb,
    radius: f32,
    fade: (u32, u32),
    ripple_size: f32,
    intensity: f32,
    ripple_ms: u32,
    drag_trail: bool,
    release_cross: bool,
    started: bool,
    buttons: [Button; 2],
    view: Option<View>,
}

fn alpha(c: Argb, factor: f32) -> Argb {
    Argb { a: (c.a as f32 * factor).clamp(0., 255.) as u8, ..c }
}

impl View {
    fn add(&self, geometry: &CompositionGeometry, at: (f32, f32), c: Argb, stroke: Option<f32>) -> Result<(CompositionSpriteShape, CompositionColorBrush)> {
        let shape = self.overlay.c.CreateSpriteShapeWithGeometry(geometry)?;
        let brush = self.overlay.c.CreateColorBrushWithColor(color(c))?;
        shape.SetOffset(v2(at.0, at.1))?;
        match stroke {
            Some(w) => {
                shape.SetStrokeBrush(&brush)?;
                shape.SetStrokeThickness(w)?;
            }
            None => shape.SetFillBrush(&brush)?,
        }
        self.shapes.Append(&shape)?;
        Ok((shape, brush))
    }
    fn dot(&self, at: (f32, f32), r: f32, c: Argb, stroke: Option<f32>) -> Result<Dot> {
        let geometry = self.overlay.c.CreateEllipseGeometry()?;
        geometry.SetRadius(v2(r, r))?;
        let (shape, brush) = self.add(&geometry.cast()?, at, c, stroke)?;
        Ok(Dot { shape, geometry, brush })
    }
    fn remove(&self, shape: &CompositionSpriteShape) {
        let mut i = 0;
        if self.shapes.IndexOf(shape, &mut i).unwrap_or(false) {
            let _ = self.shapes.RemoveAt(i);
        }
    }
}

impl Highlighter {
    pub fn new(cx: Cx) -> Self {
        let none = Argb { a: 0, r: 0, g: 0, b: 0 };
        Self {
            cx, hotkey: Hotkey::default(), mode: Mode::Ripple, colors: [none; 2], always: none, radius: 30., fade: (400, 400), ripple_size: 60., intensity: 0.7,
            ripple_ms: 480, drag_trail: true, release_cross: true, started: false, buttons: Default::default(), view: None,
        }
    }
    fn open(&mut self) -> Result<()> {
        let overlay = Overlay::full_screen()?;
        let shape = overlay.c.CreateShapeVisual()?;
        shape.SetRelativeSizeAdjustment(v2(1., 1.))?;
        overlay.root.Children()?.InsertAtTop(&shape)?;
        let hole = if self.mode == Mode::Spotlight {
            let hole = Hole::new(&overlay.c, self.always)?;
            hole.radius(self.radius)?;
            overlay.root.Children()?.InsertAtTop(&hole.visual)?;
            Some(hole)
        } else {
            None
        };
        self.view = Some(View { shapes: shape.Shapes()?, overlay, hole, always: None, expiring: vec![] });
        self.show_always(sys::cursor())?;
        let v = self.view.as_ref().unwrap();
        v.overlay.raise();
        v.overlay.show(true);
        sys::use_mouse_hook(self.cx.index, true);
        Ok(())
    }
    fn close(&mut self) {
        sys::use_mouse_hook(self.cx.index, false);
        (0..4).for_each(|n| sys::kill_timer(self.cx.timer(n)));
        self.buttons = Default::default();
        self.view = None;
    }
    /// The dot (or spotlight) that follows the pointer while no button is down.
    fn show_always(&mut self, pt: POINT) -> Result<()> {
        let Some(v) = &mut self.view else { return Ok(()) };
        let at = v.overlay.to_client(pt);
        if let Some(hole) = &v.hole {
            return hole.center(at);
        }
        if self.mode == Mode::Ripple || self.always.a == 0 {
            return Ok(());
        }
        match &v.always {
            Some(d) => d.shape.SetOffset(v2(at.0, at.1)),
            None => {
                v.always = Some(v.dot(at, self.radius, self.always, None)?);
                Ok(())
            }
        }
    }
    fn line_width(&self) -> f32 {
        (self.ripple_size * (0.035 + self.intensity * 0.045)).max(2.25)
    }
    fn ring_and_glow(&self, i: usize) -> (Argb, Argb) {
        (alpha(self.colors[i], 0.18 + self.intensity * 0.78), alpha(self.colors[i], 0.30 * self.intensity))
    }
    /// Ring shown while a button stays down. It fades in without growing.
    fn hold(&mut self, i: usize, pt: POINT) -> Result<()> {
        let Some(v) = &self.view else { return Ok(()) };
        let (at, clear) = (v.overlay.to_client(pt), alpha(self.colors[i], 0.));
        let ease = v.overlay.ease((0.215, 0.61), (0.355, 1.))?;
        let (ring, glow) = self.ring_and_glow(i);
        for (scale, c, stroke) in [(0.65, glow, None), (0.55, ring, Some(self.line_width()))] {
            let d = v.dot(at, self.ripple_size * scale, clear, stroke)?;
            v.overlay.animate_color(&d.brush, c, 0, 120, Some(&ease))?;
            self.buttons[i].held.push(d);
        }
        Ok(())
    }
    /// Expanding, fading ring. After a hold it starts from the held size.
    fn ripple(&mut self, i: usize, pt: POINT, after_hold: bool) -> Result<()> {
        let held = std::mem::take(&mut self.buttons[i].held);
        let (ring, glow) = self.ring_and_glow(i);
        let (size, width) = (self.ripple_size, self.line_width());
        let Some(v) = &mut self.view else { return Ok(()) };
        held.iter().for_each(|d| v.remove(&d.shape));
        let dur = self.ripple_ms;
        let (at, clear, done) = (v.overlay.to_client(pt), alpha(self.colors[i], 0.), sys::now() + dur as u64);
        let ease = v.overlay.ease((0.215, 0.61), (0.355, 1.))?;
        let (glow_from, ring_from) = if after_hold { (0.65, 0.55) } else { (0.30, 0.20) };
        for (from, to, c, stroke) in [(glow_from, 1.40, glow, None), (ring_from, 1.05, ring, Some(width))] {
            let d = v.dot(at, size * from, c, stroke)?;
            v.overlay.animate_v2(&d.geometry.cast()?, h!("Radius"), v2(size * from, size * from), v2(size * to, size * to), 0, dur, &ease)?;
            v.overlay.animate_color(&d.brush, clear, 0, dur, Some(&ease))?;
            v.expiring.push((done, d.shape));
        }
        if i == 1 && self.release_cross {
            let (from, to) = (size * 0.55 * 0.85, size * 1.05 * 0.85);
            for (dx, dy) in [(-1., 0.), (1., 0.), (0., -1.), (0., 1.)] {
                let line = v.overlay.c.CreateLineGeometry()?;
                let p = |span: f32| v2(dx * span, dy * span);
                let (shape, brush) = v.add(&line.cast()?, at, ring, Some((size * (0.025 + self.intensity * 0.03)).max(1.25)))?;
                v.overlay.animate_v2(&line.cast()?, h!("Start"), p(from * 0.3), p(to * 0.3), 0, dur, &ease)?;
                v.overlay.animate_v2(&line.cast()?, h!("End"), p(from), p(to), 0, dur, &ease)?;
                v.overlay.animate_color(&brush, clear, 0, dur, Some(&ease))?;
                v.expiring.push((done, shape));
            }
        }
        sys::set_timer(self.cx.timer(T_CLEAN), dur + 50);
        Ok(())
    }
    fn press(&mut self, i: usize, pt: POINT, time: u32) -> Result<()> {
        if self.mode == Mode::Spotlight {
            let Some(View { overlay, hole: Some(hole), .. }) = &self.view else { return Ok(()) };
            let (r, ease) = (self.radius, overlay.ease((0.2, 0.), (0.4, 1.))?);
            return overlay.animate_v2(&hole.gradient.cast()?, h!("EllipseRadius"), v2(r, r), v2(r * 0.85, r * 0.85), 0, 120, &ease);
        }
        if self.colors[i].a == 0 {
            return Ok(());
        }
        (self.buttons[i].down, self.buttons[i].at, self.buttons[i].time) = (true, pt, time);
        sys::set_timer(self.cx.timer(T_RAISE), 50);
        let v = self.view.as_mut().unwrap();
        v.overlay.raise();
        if self.mode == Mode::Ripple {
            sys::set_timer(self.cx.timer(T_HOLD + i), HOLD_MS);
            return Ok(());
        }
        if let Some(d) = v.always.take() {
            v.remove(&d.shape);
        }
        let d = v.dot(v.overlay.to_client(pt), self.radius, self.colors[i], None)?;
        let (r, ease) = (self.radius, v.overlay.ease((0.2, 0.), (0.4, 1.))?);
        // The delay keeps quick clicks at full size.
        v.overlay.animate_v2(&d.geometry.cast()?, h!("Radius"), v2(r, r), v2(r * 0.7, r * 0.7), 150, 180, &ease)?;
        self.buttons[i].held.push(d);
        Ok(())
    }
    fn release(&mut self, i: usize, pt: POINT, time: u32) -> Result<()> {
        if self.mode == Mode::Spotlight {
            let Some(View { overlay, hole: Some(hole), .. }) = &self.view else { return Ok(()) };
            let (r, ease) = (self.radius, overlay.ease((0.215, 0.61), (0.355, 1.))?);
            return overlay.animate_v2(&hole.gradient.cast()?, h!("EllipseRadius"), v2(r * 0.85, r * 0.85), v2(r, r), 0, 200, &ease);
        }
        if !std::mem::take(&mut self.buttons[i].down) {
            return Ok(());
        }
        sys::kill_timer(self.cx.timer(T_HOLD + i));
        if self.mode == Mode::Ripple {
            let quick = time.wrapping_sub(self.buttons[i].time) < HOLD_MS;
            let at = if quick || self.drag_trail { pt } else { self.buttons[i].at };
            return self.ripple(i, at, !quick);
        }
        let (delay, dur) = self.fade;
        let v = self.view.as_mut().unwrap();
        for d in self.buttons[i].held.drain(..) {
            d.geometry.StopAnimation(h!("Radius"))?;
            v.overlay.animate_color(&d.brush, alpha(self.colors[i], 0.), delay, dur, None)?;
            v.expiring.push((sys::now() + (delay + dur) as u64, d.shape));
        }
        sys::set_timer(self.cx.timer(T_CLEAN), delay + dur + 50);
        if self.buttons.iter().any(|b| b.down) { Ok(()) } else { self.show_always(pt) }
    }
    fn moved(&mut self, pt: POINT) -> Result<()> {
        let Some(v) = &self.view else { return Ok(()) };
        let (x, y) = v.overlay.to_client(pt);
        if self.mode != Mode::Ripple || self.drag_trail {
            for d in self.buttons.iter().flat_map(|b| &b.held) {
                d.shape.SetOffset(v2(x, y))?;
            }
        }
        if self.buttons.iter().any(|b| b.down) { Ok(()) } else { self.show_always(pt) }
    }
    fn timer(&mut self, n: usize) -> Result<()> {
        match n {
            0 | 1 => {
                sys::kill_timer(self.cx.timer(n));
                let at = if self.drag_trail { sys::cursor() } else { self.buttons[n].at };
                if self.buttons[n].down { self.hold(n, at) } else { Ok(()) }
            }
            T_RAISE => {
                // A window that was just clicked may have been raised above us.
                sys::kill_timer(self.cx.timer(n));
                self.view.iter().for_each(|v| v.overlay.raise());
                Ok(())
            }
            _ => {
                let Some(v) = &mut self.view else { return Ok(()) };
                let now = sys::now();
                let (gone, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut v.expiring).into_iter().partition(|(t, _)| *t <= now);
                gone.iter().for_each(|(_, s)| v.remove(s));
                v.expiring = keep;
                if v.expiring.is_empty() {
                    sys::kill_timer(self.cx.timer(n));
                }
                Ok(())
            }
        }
    }
}

impl Module for Highlighter {
    fn configure(&mut self, p: &Props) {
        self.hotkey = p.hotkey("activation_shortcut", keys(true, false, true, false, b'H'));
        self.colors = [p.color("left_button_click_color", "#a6BFFF00"), p.color("right_button_click_color", "#a600BFFF")];
        self.always = p.color("always_color", "#00FF0000");
        self.radius = p.int("highlight_radius", 30, 1..=2000) as f32;
        self.fade = (p.int("highlight_fade_delay_ms", 400, 1..=60_000) as u32, p.int("highlight_fade_duration_ms", 400, 1..=60_000) as u32);
        self.mode = if p.bool("spotlight_mode", false) && self.always.a != 0 {
            Mode::Spotlight
        } else if p.bool("ripple_mode", true) {
            Mode::Ripple
        } else {
            Mode::Dots
        };
        self.ripple_size = p.int("ripple_size", 60, 1..=2000) as f32;
        self.intensity = p.float("ripple_intensity", 0.7).clamp(0.15, 1.35);
        self.ripple_ms = p.int("ripple_duration_ms", 480, 60..=2000) as u32;
        self.drag_trail = p.bool("ripple_show_drag_trail", true);
        self.release_cross = p.bool("ripple_show_release_pulse", true);
        let auto_start = !std::mem::replace(&mut self.started, true) && p.bool("auto_activate", false);
        if self.view.is_some() || auto_start {
            self.close();
            log_err("mouse highlighter", self.open());
        }
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false)]
    }
    fn event(&mut self, ev: &Event) {
        let result = match *ev {
            Event::Hotkey { .. } if self.view.is_some() => {
                self.close();
                Ok(())
            }
            Event::Hotkey { .. } => self.open(),
            Event::Mouse { msg, pt, time, .. } if self.view.is_some() => match msg {
                WM_MOUSEMOVE => self.moved(pt),
                WM_LBUTTONDOWN => self.press(0, pt, time),
                WM_RBUTTONDOWN => self.press(1, pt, time),
                WM_LBUTTONUP => self.release(0, pt, time),
                WM_RBUTTONUP => self.release(1, pt, time),
                _ => Ok(()),
            },
            Event::Timer(t) if t >> 8 == self.cx.index => self.timer(t & 0xFF),
            _ => Ok(()),
        };
        log_err("mouse highlighter", result);
    }
}

impl Drop for Highlighter {
    fn drop(&mut self) {
        self.close();
    }
}
