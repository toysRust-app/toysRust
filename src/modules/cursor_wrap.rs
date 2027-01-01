use super::*;
use crate::{input::wrap::*, sys, zones::Rect};
use windows::Win32::{Graphics::Gdi::*, UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::SetCursorPos}};

/// Raw input tells when the pointer moves, so no program ever waits for us as it would with a hook.
pub struct CursorWrap {
    cx: Cx,
    hotkey: Hotkey,
    mode: Mode,
    /// Wraps only while this key is held.
    held: Option<VIRTUAL_KEY>,
    skip_drag: bool,
    skip_single: bool,
    skip_games: bool,
    started: bool,
    /// When it was last checked and whether a game was running.
    game: (u64, bool),
    wrap: Wrap,
    /// Read again after the monitors change. Handles in the same order.
    desktop: Option<(Vec<HMONITOR>, Desktop)>,
    on: bool,
}

impl CursorWrap {
    pub fn new(cx: Cx) -> Self {
        Self {
            cx, hotkey: Hotkey::default(), mode: Mode::Both, held: None, skip_drag: true, skip_single: false, skip_games: false, started: false,
            game: (0, false), wrap: Wrap::default(), desktop: None, on: false,
        }
    }
    fn turn(&mut self, on: bool) {
        self.on = on;
        self.game = (0, false);
        self.desktop = None;
        sys::use_raw_mouse(self.cx.index, on);
    }
    fn moved(&mut self, delta: (i32, i32)) {
        if self.skip_games {
            let now = sys::now();
            if now - self.game.0 >= 1000 {
                self.game = (now, sys::game_mode());
            }
            if self.game.1 {
                return;
            }
        }
        if self.held.is_some_and(|k| !sys::is_down(k)) || (self.skip_drag && sys::is_down(VK_LBUTTON)) {
            return;
        }
        let (handles, desktop) = self.desktop.get_or_insert_with(|| {
            let all = sys::monitors();
            let rect = |m: &MONITORINFO| Rect::new(m.rcMonitor.left, m.rcMonitor.top, m.rcMonitor.right, m.rcMonitor.bottom);
            (all.iter().map(|m| m.0).collect(), Desktop::new(all.iter().map(|m| rect(&m.1)).collect()))
        });
        if self.skip_single && handles.len() <= 1 {
            return;
        }
        let at = sys::cursor();
        let on = unsafe { MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST) };
        let Some(monitor) = handles.iter().position(|h| *h == on) else {
            // Changed just now.
            self.desktop = None;
            return;
        };
        if let Some((x, y)) = self.wrap.moved(desktop, monitor, (at.x, at.y), delta, self.mode) {
            let _ = unsafe { SetCursorPos(x, y) };
        }
    }
}

impl Module for CursorWrap {
    fn configure(&mut self, p: &Props) {
        let default = keys(true, false, false, true, b'U');
        self.hotkey = Some(p.hotkey("activation_shortcut", default)).filter(|k| k.key != 0).unwrap_or(default);
        self.mode = [Mode::Both, Mode::Vertical, Mode::Horizontal][p.int("wrap_mode", 0, 0..=2) as usize];
        self.held = [None, Some(VK_CONTROL), Some(VK_SHIFT)][p.int("activation_mode", 0, 0..=2) as usize];
        self.skip_drag = p.bool("disable_wrap_during_drag", true);
        self.skip_single = p.bool("disable_cursor_wrap_on_single_monitor", false);
        self.skip_games = p.bool("disable_cursor_wrap_in_game_mode", false);
        if !std::mem::replace(&mut self.started, true) && p.bool("auto_activate", false) {
            self.turn(true);
        }
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false)]
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Hotkey { .. } => self.turn(!self.on),
            Event::RawMouse { dx, dy, .. } if self.on && (dx, dy) != (0, 0) => self.moved((dx, dy)),
            Event::DisplayChange => self.desktop = None,
            _ => {}
        }
    }
}

impl Drop for CursorWrap {
    fn drop(&mut self) {
        self.turn(false);
    }
}
