use super::*;
use crate::{app::log_err, input::auto_hide::AutoHide, sys, win};
use windows::{Win32::UI::WindowsAndMessaging::*, core::Result};

const T_IDLE: usize = 0;

pub struct HideCursor {
    cx: Cx,
    state: AutoHide,
    /// Only while hidden: Windows does not tell us about the mouse over windows of administrators.
    foreground: Option<sys::WinEventHook>,
}

/// Loads the user's pointers again.
pub(super) fn restore() {
    log_err("restore the pointer", unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, None, Default::default()) });
}

/// Replaces every system pointer with a transparent one: the only way that works across programs.
pub(super) fn hide() -> Result<()> {
    let ids = [OCR_NORMAL, OCR_IBEAM, OCR_WAIT, OCR_CROSS, OCR_UP, OCR_SIZENWSE, OCR_SIZENESW, OCR_SIZEWE, OCR_SIZENS, OCR_SIZEALL, OCR_NO, OCR_HAND, OCR_APPSTARTING];
    unsafe {
        let (w, h) = (GetSystemMetrics(SM_CXCURSOR), GetSystemMetrics(SM_CYCURSOR));
        let bytes = (w as usize).div_ceil(16) * 2 * h as usize;
        let (keep, none) = (vec![0xFFu8; bytes], vec![0u8; bytes]);
        for id in ids {
            // The system takes ownership of each one.
            let c = CreateCursor(None, 0, 0, w, h, keep.as_ptr() as *const _, none.as_ptr() as *const _)?;
            SetSystemCursor(c, id).inspect_err(|_| {
                let _ = DestroyCursor(c);
            })?;
        }
    }
    Ok(())
}

impl HideCursor {
    pub fn new(cx: Cx) -> Self {
        sys::on_crash(cx.index, Some(restore));
        // In case an earlier run was killed with the pointer hidden.
        restore();
        Self { cx, state: AutoHide::default(), foreground: None }
    }
    fn hide(&mut self) {
        if let Err(e) = hide() {
            log_err("hide the pointer", Err(e));
            return self.show();
        }
        self.foreground = sys::WinEventHook::new(EVENT_SYSTEM_FOREGROUND, 0);
        self.watch_mouse();
    }
    fn show(&mut self) {
        self.state.show();
        restore();
        self.foreground = None;
        self.watch_mouse();
    }
    fn watch_mouse(&self) {
        sys::use_raw_mouse(self.cx.index, self.state.hidden() || self.state.idle.is_some());
        if self.state.idle.is_some() && !self.state.hidden() {
            // It finds out how long is left, so moving the mouse never has to touch the timer.
            sys::set_timer(self.cx.timer(T_IDLE), 1000);
        } else {
            sys::kill_timer(self.cx.timer(T_IDLE));
        }
    }
}

impl Module for HideCursor {
    fn configure(&mut self, p: &Props) {
        if self.state.hidden() {
            self.show();
        }
        let idle = p.bool("hide_on_idle", false).then(|| p.int("idle_delay_ms", 5000, 1000..=60_000) as u64);
        self.state = AutoHide::new(p.bool("hide_on_typing", true), idle, sys::now());
        self.watch_mouse();
    }
    fn watches_keys(&self) -> bool {
        self.state.on_typing
    }
    fn event(&mut self, ev: &Event) {
        let at = || (sys::cursor().x, sys::cursor().y);
        match *ev {
            Event::Key { vk, down: true } if self.state.key(vk, at()) => self.hide(),
            Event::RawMouse { buttons, .. } if self.state.mouse(sys::now(), at(), buttons != 0) => self.show(),
            Event::Win { event: EVENT_SYSTEM_FOREGROUND, hwnd, .. } if self.state.hidden() && win::out_of_reach(hwnd) => self.show(),
            Event::Timer(t) if t == self.cx.timer(T_IDLE) && !self.state.hidden() => match self.state.timer(sys::now(), at()) {
                // Over an administrator's window we would not see the mouse move to show it again.
                Ok(()) if win::out_of_reach(unsafe { GetForegroundWindow() }) => {
                    self.state.show();
                    sys::set_timer(t, 1000);
                }
                Ok(()) => self.hide(),
                Err(ms) => sys::set_timer(t, ms as u32),
            },
            _ => {}
        }
    }
}

impl Drop for HideCursor {
    fn drop(&mut self) {
        if self.state.hidden() {
            self.show();
        }
        sys::use_raw_mouse(self.cx.index, false);
        sys::kill_timer(self.cx.timer(T_IDLE));
        sys::on_crash(self.cx.index, None);
    }
}
