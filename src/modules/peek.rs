//! Peek: the shortcut that previews the file selected in Explorer or on the desktop. The preview is
//! a window of its own process (`crate::peek`); here there is only the key.
use super::{Cx, Module};
use crate::{app::log_err, peek, settings::{Hotkey, Props}, sys::{self, Event}, win};
use std::{os::windows::process::CommandExt, process::{Child, Command}};
use windows::Win32::{
    Foundation::*,
    System::DataExchange::COPYDATASTRUCT,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const CTRL_SPACE: Hotkey = super::keys(false, true, false, false, 0x20);
const SPACE: Hotkey = super::keys(false, false, false, false, 0x20);

pub struct Peek {
    cx: Cx,
    /// The window process just started, which may not have its window yet.
    starting: Option<Child>,
}

/// The keys that open it, from the two settings, as PowerToys' module reads them.
fn shortcut(p: &Props) -> Hotkey {
    let keys = p.hotkey("ActivationShortcut", CTRL_SPACE);
    // New users get the space bar; a file from before the option keeps its shortcut.
    let old = !p.0["properties"]["ActivationShortcut"].is_null() && p.0["version"] == "0.0.1";
    if p.bool("EnableSpaceToActivate", !old) {
        SPACE
    } else if keys == SPACE || keys.key == 0 {
        CTRL_SPACE
    } else {
        keys
    }
}

/// Explorer, the desktop or our own window.
fn previewable(window: HWND) -> bool {
    let class = win::class(window);
    matches!(class.as_str(), "CabinetWClass" | "ExploreWClass") || class.starts_with("ToysRust.Peek")
        || matches!(class.as_str(), "Progman" | "WorkerW") && unsafe { FindWindowExW(Some(window), None, windows::core::w!("SHELLDLL_DefView"), None) }.is_ok()
}

/// Renaming, searching, typing an address or walking a menu: the keys belong there.
fn typing_in(focus_class: &str, flags: GUITHREADINFO_FLAGS) -> bool {
    let busy = GUI_CARETBLINKING | GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE;
    let class = focus_class.to_ascii_lowercase();
    flags.0 & busy.0 != 0 || class.contains("edit") || class.contains("input")
}

fn typing(window: HWND) -> bool {
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    let thread = unsafe { GetWindowThreadProcessId(window, None) };
    unsafe { GetGUIThreadInfo(thread, &mut info) }.is_ok() && typing_in(&if info.hwndFocus.is_invalid() { String::new() } else { win::class(info.hwndFocus) }, info.flags)
}

/// Typing a name in Explorer to jump to it: a space soon after a letter belongs to the name.
#[derive(Default)]
struct Naming(Option<u32>);

impl Naming {
    fn letter(&mut self, time: u32) {
        self.0 = Some(time);
    }
    /// Something else was done: the name is no longer being typed.
    fn end(&mut self) {
        self.0 = None;
    }
    /// Whether the space pressed at `time` is one more letter.
    fn takes_space(&mut self, time: u32) -> bool {
        let typing = self.0.is_some_and(|last| time.wrapping_sub(last) < 1000);
        self.0 = typing.then_some(time);
        typing
    }
}

impl Peek {
    pub fn new(cx: Cx) -> Self {
        Self { cx, starting: None }
    }

    fn window(&self) -> Option<HWND> {
        unsafe { FindWindowW(peek::class(self.cx.private), None) }.ok()
    }

    fn activate(&mut self) {
        // The key was kept without sending anything: without input of ours, Windows would leave the
        // preview behind Explorer.
        sys::empty_input();
        let front = unsafe { GetForegroundWindow() };
        let from = format!("@{}", front.0 as usize);
        if let Some(window) = self.window() {
            let data = COPYDATASTRUCT { dwData: 0, cbData: from.len() as u32, lpData: from.as_ptr() as *mut _ };
            unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(window, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                // Not waiting: the other process may be busy, and this one holds the keyboard hook.
                SendMessageTimeoutW(window, WM_COPYDATA, WPARAM(0), LPARAM(&data as *const _ as isize), SMTO_ABORTIFHUNG, 100, None);
            }
            return;
        }
        // Pressed again before its window appeared.
        if self.starting.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))) {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let mut command = Command::new(exe);
        if self.cx.private {
            command.arg("--settings-dir").arg(&self.cx.store.root);
        }
        // Everything after `--peek` belongs to it.
        match command.creation_flags(0).args(["--peek", &from]).spawn() {
            Ok(child) => {
                let _ = unsafe { AllowSetForegroundWindow(child.id()) };
                self.starting = Some(child);
            }
            Err(e) => log_err("open Peek", Err(e)),
        }
    }
}

impl Module for Peek {
    fn configure(&mut self, p: &Props) {
        let keys = shortcut(p);
        let (module, mut held, mut naming) = (self.cx.index, false, Naming::default());
        // Not an ordinary binding: elsewhere than Explorer the keys must go on to where they were typed.
        sys::filter_keys(module, Some(Box::new(move |k, down| {
            if k.vkCode != keys.key as u32 {
                let writes = || unsafe { MapVirtualKeyW(k.vkCode, MAPVK_VK_TO_CHAR) } & 0xFFFF >= 0x20;
                if down && keys == SPACE && writes() && !sys::win_down() && !sys::is_down(VK_CONTROL) && !sys::is_down(VK_MENU) {
                    naming.letter(k.time);
                } else if down && [VK_LEFT, VK_UP, VK_RIGHT, VK_DOWN, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_RETURN, VK_ESCAPE, VK_TAB].iter().any(|v| v.0 as u32 == k.vkCode) {
                    naming.end();
                }
                return false;
            }
            if !down {
                held = false;
                return false;
            }
            let pressed = |vk: VIRTUAL_KEY| sys::is_down(vk);
            let now = Hotkey { win: sys::win_down(), ctrl: pressed(VK_CONTROL), shift: pressed(VK_SHIFT), alt: pressed(VK_MENU), key: keys.key };
            let front = unsafe { GetForegroundWindow() };
            if now != keys || !previewable(front) || sys::shortcuts_off() || typing(front) || (!held && naming.takes_space(k.time)) {
                return false;
            }
            if !std::mem::replace(&mut held, true) {
                sys::push(Event::Hotkey { module, id: 0 });
                if keys.win {
                    sys::mask_win_key();
                }
            }
            true
        })));
    }

    fn event(&mut self, ev: &Event) {
        if matches!(ev, Event::Hotkey { .. }) {
            self.activate();
        }
    }
}

impl Drop for Peek {
    fn drop(&mut self) {
        sys::filter_keys(self.cx.index, None);
        if let Some(window) = self.window() {
            let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_shortcut_as_powertoys_does() {
        let read = |v: serde_json::Value| shortcut(&Props(&v));
        let f4 = json!({"win": true, "ctrl": false, "alt": false, "shift": false, "code": 115});
        assert_eq!(read(json!(null)), SPACE);
        assert_eq!(read(json!({"properties": {"EnableSpaceToActivate": {"value": false}}})), CTRL_SPACE);
        assert_eq!(read(json!({"properties": {"ActivationShortcut": f4.clone(), "EnableSpaceToActivate": {"value": false}}})).key, 115);
        assert_eq!(read(json!({"version": "0.0.1", "properties": {"ActivationShortcut": f4.clone()}})).key, 115);
        assert_eq!(read(json!({"version": "0.0.2", "properties": {"ActivationShortcut": f4}})), SPACE);
    }

    #[test]
    fn a_space_soon_after_a_letter_is_part_of_the_name() {
        let mut n = Naming::default();
        assert!(!n.takes_space(5000));
        n.letter(5000);
        assert!(n.takes_space(5400) && n.takes_space(6300));
        assert!(!n.takes_space(7400) && !n.takes_space(7500));
        n.letter(8000);
        n.end();
        assert!(!n.takes_space(8100));
        // The clock starts again after 49 days.
        n.letter(u32::MAX - 100);
        assert!(n.takes_space(200));
    }

    #[test]
    fn leaves_the_keys_to_whoever_is_typing() {
        let none = GUITHREADINFO_FLAGS(0);
        assert!(typing_in("Edit", none));
        assert!(typing_in("Windows.UI.Input.InputSite.WindowClass", none));
        assert!(typing_in("DirectUIHWND", GUI_CARETBLINKING));
        assert!(typing_in("", GUI_INMENUMODE));
        assert!(!typing_in("DirectUIHWND", none));
        assert!(!typing_in("SysListView32", none));
    }
}
