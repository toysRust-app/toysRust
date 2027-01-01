use super::*;
use crate::{app::log_err, comp::*, glide::{Glide, Press, Stage}, logic::Crosshair, settings::Argb, sys};
use windows::{UI::Composition::SpriteVisual, Win32::{Foundation::POINT, UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*}}, core::Result};

const T_HIDE: usize = 0;
const T_GLIDE: usize = 1;

struct View {
    overlay: Overlay,
    arms: Vec<(SpriteVisual, SpriteVisual)>,
    hidden: bool,
}

pub struct Crosshairs {
    cx: Cx,
    hotkey: Hotkey,
    glide_key: Hotkey,
    speeds: (i32, i32),
    /// With the time of the last step.
    glide: Option<(Glide, u64)>,
    shape: Crosshair,
    line: Argb,
    outline: Argb,
    opacity: f32,
    auto_hide: bool,
    started: bool,
    view: Option<View>,
}

impl Crosshairs {
    pub fn new(cx: Cx) -> Self {
        let black = Argb { a: 255, r: 0, g: 0, b: 0 };
        let shape = Crosshair { radius: 0., thickness: 1, border: 0., fixed_length: None, orientation: 0 };
        Self { cx, hotkey: Hotkey::default(), glide_key: Hotkey::default(), speeds: (25, 5), glide: None, shape, line: black, outline: black, opacity: 1., auto_hide: false, started: false, view: None }
    }
    fn open(&mut self) -> Result<()> {
        let overlay = Overlay::full_screen()?;
        overlay.root.SetOpacity(self.opacity)?;
        // One layer, so where outlines and lines overlap the opacity is not applied twice.
        let layer = overlay.c.CreateLayerVisual()?;
        layer.SetRelativeSizeAdjustment(v2(1., 1.))?;
        overlay.root.Children()?.InsertAtTop(&layer)?;
        let sprite = |c: Argb| -> Result<SpriteVisual> {
            let s = overlay.c.CreateSpriteVisual()?;
            s.SetBrush(&overlay.c.CreateColorBrushWithColor(color(c))?)?;
            layer.Children()?.InsertAtTop(&s)?;
            Ok(s)
        };
        let outlines = (0..4).map(|_| sprite(self.outline)).collect::<Result<Vec<_>>>()?;
        let lines = (0..4).map(|_| sprite(self.line)).collect::<Result<Vec<_>>>()?;
        self.view = Some(View { overlay, arms: outlines.into_iter().zip(lines).collect(), hidden: false });
        self.place(sys::cursor())?;
        self.view.as_ref().unwrap().overlay.raise();
        self.view.as_ref().unwrap().overlay.show(true);
        sys::use_mouse_hook(self.cx.index, true);
        if self.auto_hide {
            sys::set_timer(self.cx.timer(T_HIDE), 1000);
        }
        Ok(())
    }
    fn close(&mut self) {
        sys::use_mouse_hook(self.cx.index, false);
        sys::kill_timer(self.cx.timer(T_HIDE));
        self.view = None;
    }
    /// `pt` comes from the event: inside a hook the cursor has not moved yet.
    fn place(&self, pt: POINT) -> Result<()> {
        let Some(v) = &self.view else { return Ok(()) };
        let m = sys::monitor_rect(pt);
        let pt = POINT { x: pt.x.clamp(m.left, m.right - 1), y: pt.y.clamp(m.top, m.bottom - 1) };
        let (l, t) = v.overlay.to_client(POINT { x: m.left, y: m.top });
        let (r, b) = v.overlay.to_client(POINT { x: m.right, y: m.bottom });
        // Both lines while gliding, whatever the setting.
        let shape = Crosshair { orientation: if self.glide.is_some() { 0 } else { self.shape.orientation }, ..self.shape.clone() };
        for ((o, i), (vo, vi)) in shape.layout(v.overlay.to_client(pt), (l, t, r, b)).iter().zip(&v.arms) {
            v.overlay.fill(vo, o.x, o.y, o.w, o.h)?;
            v.overlay.fill(vi, i.x, i.y, i.w, i.h)?;
        }
        Ok(())
    }

    // ---- gliding cursor ----

    fn screen() -> (i32, i32, i32, i32) {
        let m = |i| unsafe { GetSystemMetrics(i) };
        (m(SM_XVIRTUALSCREEN), m(SM_YVIRTUALSCREEN), m(SM_CXVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN))
    }
    fn put_cursor(&self) {
        let Some((g, _)) = &self.glide else { return };
        let (x, y, ..) = Self::screen();
        let pt = POINT { x: x + g.x, y: y + g.y };
        let _ = unsafe { SetCursorPos(pt.x, pt.y) };
        log_err("crosshairs", self.place(pt));
    }
    fn glide_key(&mut self) {
        let Some((g, _)) = &mut self.glide else {
            let (.., h) = Self::screen();
            self.glide = Some((Glide::new(self.speeds.0, self.speeds.1, h), sys::now()));
            if self.view.is_none() {
                log_err("crosshairs", self.open());
            }
            self.put_cursor();
            sys::set_timer(self.cx.timer(T_GLIDE), 10);
            sys::watch_keys_for(self.cx.index, true);
            return;
        };
        let before = g.stage;
        if g.press() == Press::Click {
            self.stop_glide(false);
            let click = |flags| INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, ..Default::default() } } };
            unsafe { SendInput(&[click(MOUSEEVENTF_LEFTDOWN), click(MOUSEEVENTF_LEFTUP)], size_of::<INPUT>() as i32) };
        } else if before == Stage::SlowAcross {
            self.put_cursor();
        }
    }
    fn glide_step(&mut self) {
        let Some((g, last)) = &mut self.glide else { return };
        let (.., w, h) = Self::screen();
        let now = sys::now();
        g.tick(now - std::mem::replace(last, now), w, h);
        self.put_cursor();
    }
    /// `keep`: the crosshairs stay, with the user's settings.
    fn stop_glide(&mut self, keep: bool) {
        if self.glide.take().is_none() {
            return;
        }
        sys::kill_timer(self.cx.timer(T_GLIDE));
        sys::watch_keys_for(self.cx.index, false);
        if keep {
            log_err("crosshairs", self.place(sys::cursor()));
        } else {
            self.close();
        }
    }
}

impl Module for Crosshairs {
    fn configure(&mut self, p: &Props) {
        self.hotkey = p.hotkey("activation_shortcut", keys(true, false, false, true, b'P'));
        self.glide_key = p.hotkey("gliding_cursor_activation_shortcut", keys(true, false, false, true, 0xBE));
        self.speeds = (p.int("gliding_travel_speed", 25, 5..=60), p.int("gliding_delay_speed", 5, 5..=60));
        self.stop_glide(false);
        self.shape = Crosshair {
            radius: p.int("crosshairs_radius", 20, 0..=500) as f32,
            thickness: p.int("crosshairs_thickness", 5, 1..=50),
            border: p.int("crosshairs_border_size", 1, 0..=50) as f32,
            fixed_length: p.bool("crosshairs_is_fixed_length_enabled", false).then(|| p.int("crosshairs_fixed_length", 1, 1..=10_000) as f32),
            orientation: p.int("crosshairs_orientation", 0, 0..=2),
        };
        self.line = p.color("crosshairs_color", "#FF0000");
        self.outline = p.color("crosshairs_border_color", "#FFFFFF");
        self.opacity = p.int("crosshairs_opacity", 75, 0..=100) as f32 / 100.;
        self.auto_hide = p.bool("crosshairs_auto_hide", false);
        let auto_start = !std::mem::replace(&mut self.started, true) && p.bool("auto_activate", false);
        if self.view.is_some() || auto_start {
            self.close();
            log_err("crosshairs", self.open());
        }
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false), (1, self.glide_key, false)]
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Hotkey { id: 1, .. } => self.glide_key(),
            Event::Hotkey { .. } if self.glide.is_some() => self.stop_glide(true),
            Event::Hotkey { .. } if self.view.is_some() => self.close(),
            Event::Hotkey { .. } => log_err("crosshairs", self.open()),
            Event::Key { vk, down: true } if vk == VK_ESCAPE.0 as u32 => self.stop_glide(false),
            Event::Timer(t) if t == self.cx.timer(T_GLIDE) => self.glide_step(),
            Event::Mouse { msg: WM_MOUSEMOVE, pt, .. } if self.glide.is_none() => log_err("crosshairs", self.place(pt)),
            Event::Timer(t) if t == self.cx.timer(T_HIDE) => {
                let mut ci = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
                if let (Some(v), Ok(())) = (&mut self.view, unsafe { GetCursorInfo(&mut ci) }) {
                    let hidden = ci.flags.0 & CURSOR_SHOWING.0 == 0;
                    if std::mem::replace(&mut v.hidden, hidden) != hidden {
                        v.overlay.show(!hidden);
                    }
                }
            }
            _ => {}
        }
    }
}

impl Drop for Crosshairs {
    fn drop(&mut self) {
        self.stop_glide(false);
        self.close();
    }
}
