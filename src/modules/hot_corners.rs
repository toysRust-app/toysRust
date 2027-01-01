//! Hot Corners: resting the pointer in a corner of the screen does something.
use super::*;
use crate::{app::log_err, sys::Input};
use windows::Win32::{
    Foundation::*,
    System::Shutdown::LockWorkStation,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// The settings, in the order of `corner`.
pub const CORNERS: [&str; 4] = ["top_left", "top_right", "bottom_left", "bottom_right"];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Nothing,
    TaskView,
    Desktop,
    Start,
    Notifications,
    QuickSettings,
    Lock,
    ScreenOff,
    CommandPalette,
}
use Action::*;
/// As the settings number them.
const ACTIONS: [Action; 9] = [Nothing, TaskView, Desktop, Start, Notifications, QuickSettings, Lock, ScreenOff, CommandPalette];

/// The corner the point is in. Where two screens touch there is none: the pointer is only passing by.
fn corner(screens: &[RECT], p: POINT) -> Option<usize> {
    let r = screens.iter().find(|r| sys::inside(r, p))?;
    let (left, right, top, bottom) = (p.x == r.left, p.x == r.right - 1, p.y == r.top, p.y == r.bottom - 1);
    if !(left || right) || !(top || bottom) {
        return None;
    }
    let beside = POINT { x: if left { p.x - 1 } else { p.x + 1 }, y: p.y };
    let beyond = POINT { x: p.x, y: if top { p.y - 1 } else { p.y + 1 } };
    let free = !screens.iter().any(|r| sys::inside(r, beside) || sys::inside(r, beyond));
    free.then_some(bottom as usize * 2 + right as usize)
}

/// The left, right and middle buttons.
fn dragging() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|b| sys::is_down(*b))
}

pub struct HotCorners {
    cx: Cx,
    actions: [Action; 4],
    delay: u32,
    skip_full_screen: bool,
    screens: Vec<RECT>,
    /// The corner the pointer is in. It acts once, until the pointer leaves it.
    at: Option<usize>,
}

impl HotCorners {
    pub fn new(cx: Cx) -> Self {
        Self { cx, actions: [Nothing; 4], delay: 300, skip_full_screen: true, screens: vec![], at: None }
    }
    fn moved(&mut self) {
        let at = corner(&self.screens, sys::cursor());
        if at == self.at {
            return;
        }
        self.at = at;
        match at {
            Some(c) if self.actions[c] != Nothing => sys::set_timer(self.cx.timer(0), self.delay.max(10)),
            _ => sys::kill_timer(self.cx.timer(0)),
        }
    }
    fn act(&mut self) {
        self.moved();
        let Some(c) = self.at else { return };
        // Dragging something into a corner, or playing: it was not meant for us.
        if dragging() || (self.skip_full_screen && sys::full_screen()) {
            return;
        }
        let with_win = |key| {
            let press = |vk, flags| Input::Key(vk, 0, flags);
            let up = KEYEVENTF_KEYUP;
            sys::send_all(&[press(VK_LWIN, KEYEVENTF_EXTENDEDKEY), press(key, Default::default()), press(key, up), press(VK_LWIN, up | KEYEVENTF_EXTENDEDKEY)]);
        };
        match self.actions[c] {
            Nothing => {}
            TaskView => with_win(VK_TAB),
            Desktop => with_win(VK_D),
            Start => sys::tap_key(VK_LWIN),
            Notifications => with_win(VK_N),
            QuickSettings => with_win(VK_A),
            Lock => log_err("lock", unsafe { LockWorkStation() }),
            // 2: off, not only saving power.
            ScreenOff => log_err("turn off the screen", unsafe { PostMessageW(Some(sys::host()), WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2)) }),
            // As its shortcut does; nothing if it is off.
            CommandPalette => {
                // Counts as input, which lets its window come to the front.
                sys::empty_input();
                sys::push(Event::Hotkey { module: index_of(crate::cmdpal::KEY), id: 0 });
            }
        }
    }
}

impl Module for HotCorners {
    fn configure(&mut self, p: &Props) {
        self.actions = CORNERS.map(|key| ACTIONS[p.int(key, 0, 0..=ACTIONS.len() as i32 - 1) as usize]);
        self.delay = p.int("delay_ms", 300, 0..=5000) as u32;
        self.skip_full_screen = p.bool("skip_full_screen", true);
        self.screens = sys::Monitor::all().iter().map(|m| m.area).collect();
        self.at = corner(&self.screens, sys::cursor());
        sys::kill_timer(self.cx.timer(0));
        sys::use_raw_mouse(self.cx.index, self.actions != [Nothing; 4]);
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::RawMouse { buttons, .. } => {
                self.moved();
                // It went there to press something, such as the button that closes a window.
                if buttons != 0 {
                    sys::kill_timer(self.cx.timer(0));
                }
            }
            Event::Timer(t) if t == self.cx.timer(0) => {
                sys::kill_timer(t);
                self.act();
            }
            Event::DisplayChange => self.screens = sys::Monitor::all().iter().map(|m| m.area).collect(),
            _ => {}
        }
    }
}

impl Drop for HotCorners {
    fn drop(&mut self) {
        sys::kill_timer(self.cx.timer(0));
        sys::use_raw_mouse(self.cx.index, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_corners_where_the_desktop_ends_count() {
        let screen = |left, top, right, bottom| RECT { left, top, right, bottom };
        let at = |s: &[RECT], x, y| corner(s, POINT { x, y });
        let one = [screen(0, 0, 1920, 1080)];
        assert_eq!([at(&one, 0, 0), at(&one, 1919, 0), at(&one, 0, 1079), at(&one, 1919, 1079)], [Some(0), Some(1), Some(2), Some(3)]);
        assert_eq!([at(&one, 1, 0), at(&one, 0, 500), at(&one, 900, 1079), at(&one, 1920, 0)], [None; 4]);
        // A second one on the right, lower: the first keeps its top right corner, and its bottom right one is a way through.
        let two = [one[0], screen(1920, 300, 3840, 1380)];
        assert_eq!([at(&two, 1919, 0), at(&two, 1919, 1079), at(&two, 1920, 300), at(&two, 1920, 1379), at(&two, 3839, 300)], [Some(1), None, None, Some(2), Some(1)]);
    }
}
