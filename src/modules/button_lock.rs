use super::*;
use crate::{input::click_lock::*, sys};
use std::{cell::RefCell, sync::atomic::{AtomicU8, Ordering::Relaxed}};
use windows::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

/// Timers 0 to 2: the button has been down long enough. 3 to 5: did the injected release work?
const T_CHECK: usize = 3;
const DOWN: [u32; 3] = [WM_LBUTTONDOWN, WM_RBUTTONDOWN, WM_MBUTTONDOWN];
const UP: [u32; 3] = [WM_LBUTTONUP, WM_RBUTTONUP, WM_MBUTTONUP];

/// Raw input only watches for long presses. The hook, needed to swallow the release, appears when
/// one is ready to lock and goes away when the lock ends.
pub struct ButtonLock {
    cx: Cx,
    engine: Rc<RefCell<Engine>>,
    hooked: bool,
}

/// Raw input, injected input and key states talk about physical buttons; the rest, about their role.
fn physical(b: Button) -> usize {
    match b {
        Button::Middle => 2,
        b => b as usize ^ (unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0) as usize,
    }
}
fn is_down(b: Button) -> bool {
    sys::is_down([VK_LBUTTON, VK_RBUTTON, VK_MBUTTON][physical(b)])
}
fn inject_release(b: Button) -> bool {
    sys::send_all(&[sys::Input::Mouse([MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_MIDDLEUP][physical(b)])])
}

/// One bit per locked button, for the crash handler.
static LOCKED: AtomicU8 = AtomicU8::new(0);
fn release_after_crash() {
    for b in BUTTONS {
        if LOCKED.load(Relaxed) & 1 << b as u8 != 0 {
            inject_release(b);
        }
    }
}

impl ButtonLock {
    pub fn new(cx: Cx) -> Self {
        sys::on_crash(cx.index, Some(release_after_crash));
        Self { cx, engine: Default::default(), hooked: false }
    }
    /// Does what the engine decided inside the hook.
    fn settle(&mut self) {
        let mut e = self.engine.borrow_mut();
        let releases = std::mem::take(&mut e.releases);
        LOCKED.store(BUTTONS.iter().map(|b| (e.locked(*b) as u8) << *b as u8).sum(), Relaxed);
        let hook = e.needs_hook() && (self.hooked || BUTTONS.iter().any(|b| e.locked(*b)));
        drop(e);
        self.hook(hook);
        for (b, menu) in releases {
            inject_release(b);
            // It lands right behind the release, when the menu opens.
            if menu && b == Button::Right {
                sys::tap_key(VK_ESCAPE);
            }
            sys::set_timer(self.cx.timer(T_CHECK + b as usize), 50);
        }
    }
    fn hook(&mut self, on: bool) {
        if std::mem::replace(&mut self.hooked, on) == on {
            return;
        }
        let engine = self.engine.clone();
        sys::filter_mouse(self.cx.index, on.then(|| Box::new(move |msg: u32, info: &MSLLHOOKSTRUCT| {
            let Ok(mut e) = engine.try_borrow_mut() else { return false };
            let at = (info.pt.x, info.pt.y);
            let button = |of: [u32; 3]| of.iter().position(|m| *m == msg).map(|i| BUTTONS[i]);
            if msg == WM_MOUSEMOVE {
                e.moved(at);
            }
            button(DOWN).is_some_and(|b| e.press(b, sys::now(), at)) || button(UP).is_some_and(|b| e.release(b, sys::now()))
        }) as sys::MouseFilter));
    }
    fn raw(&mut self, buttons: u32) {
        let (at, mut e) = (sys::cursor(), self.engine.borrow_mut());
        e.moved((at.x, at.y));
        for b in BUTTONS {
            let (id, bits) = (self.cx.timer(b as usize), buttons >> (physical(b) * 2));
            if bits & RI_MOUSE_BUTTON_1_DOWN != 0 {
                e.press(b, sys::now(), (at.x, at.y));
                if e.may_lock(b) {
                    sys::set_timer(id, e.hold_ms as u32);
                }
            }
            if bits & RI_MOUSE_BUTTON_1_UP != 0 {
                e.forget(b);
                sys::kill_timer(id);
            }
        }
    }
}

impl Module for ButtonLock {
    fn configure(&mut self, p: &Props) {
        let mut e = self.engine.borrow_mut();
        e.enabled = [p.bool("lmb_lock_enabled", false), p.bool("rmb_lock_enabled", true), p.bool("mmb_lock_enabled", false)];
        e.hold_ms = p.int("hold_duration_ms", 1200, 200..=60_000) as u64;
        e.slack = p.int("move_cancel_pixels", 5, 0..=10_000);
        e.unlock_disabled();
        sys::use_raw_mouse(self.cx.index, e.enabled.contains(&true));
        drop(e);
        self.settle();
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::RawMouse { buttons, .. } if !self.hooked => self.raw(buttons),
            Event::Mouse { .. } if self.hooked => self.settle(),
            Event::Timer(t) => {
                sys::kill_timer(t);
                let n = t & 0xFF;
                let b = BUTTONS[n % T_CHECK];
                if n >= T_CHECK {
                    if is_down(b) {
                        self.engine.borrow_mut().failed(b);
                        self.settle();
                    }
                } else if !self.hooked && self.engine.borrow().may_lock(b) {
                    self.hook(true);
                    // Released before the hook was there to see it.
                    if !is_down(b) {
                        self.engine.borrow_mut().forget(b);
                        self.settle();
                    }
                }
            }
            _ => {}
        }
    }
}

impl Drop for ButtonLock {
    fn drop(&mut self) {
        self.engine.borrow_mut().unlock(|_| true, true);
        self.settle();
        self.hook(false);
        sys::use_raw_mouse(self.cx.index, false);
        sys::on_crash(self.cx.index, None);
        (0..2 * T_CHECK).for_each(|n| sys::kill_timer(self.cx.timer(n)));
    }
}
