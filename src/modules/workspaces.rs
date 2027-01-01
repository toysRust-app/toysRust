//! Workspaces in the resident process: its shortcut and PowerToys' events open the editor, which
//! runs on its own.
use super::{Cx, Module, keys};
use crate::{editors::{self, Editor}, settings::{Hotkey, Props}, sys::Event};
use windows::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

pub struct Workspaces {
    cx: Cx,
    hotkey: Hotkey,
}

impl Workspaces {
    pub fn new(cx: Cx) -> Self {
        Self { cx, hotkey: keys(true, true, false, false, 0xC0) }
    }

    fn editor(&self) -> Option<HWND> {
        unsafe { FindWindowW(Editor::Workspaces.class(self.cx.private), None) }.ok()
    }

    fn close(&self) {
        if let Some(w) = self.editor() {
            let _ = unsafe { PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }
}

impl Module for Workspaces {
    fn configure(&mut self, p: &Props) {
        self.hotkey = p.hotkey("hotkey", keys(true, true, false, false, 0xC0));
    }

    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(1, self.hotkey, false)]
    }

    /// 0 shows the editor, as Settings do; 1 is the shortcut, which also closes it.
    fn event(&mut self, ev: &Event) {
        let Event::Hotkey { id, .. } = *ev else { return };
        let in_front = self.editor().is_some_and(|w| unsafe { GetForegroundWindow() } == w);
        if id == 1 && in_front {
            self.close();
        } else {
            editors::open(Editor::Workspaces, &self.cx.store.root, self.cx.private, Some(false));
        }
    }
}

/// Turning it off takes the editor with it.
impl Drop for Workspaces {
    fn drop(&mut self) {
        self.close();
    }
}
