//! Keyboard Manager: keys and shortcuts that do something else. The editor is a window of its own
//! (`editor.rs`) that writes the same files as PowerToys' one.
use super::{Cx, Module};
use crate::{app::log_err, settings::{Hotkey, Props, Store}, settings_ui::{self, Window}, sys::{self, Event, HookKey, KeyRemap, wide}};
use engine::{Engine, Input, Press};
use keys::{Key, with_origin};
use launch::Launch;
use serde_json::Value;
use std::{cell::{Cell, RefCell}, rc::Rc, sync::Arc};
use windows::{
    Win32::{
        Foundation::*,
        System::Threading::*,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::PCWSTR,
};

mod config;
mod engine;
mod editor;
mod keys;
mod launch;
pub use launch::processes;
mod names;
mod store;
#[cfg(test)]
mod store_tests;
#[cfg(test)]
mod editor_tests;
#[cfg(test)]
mod tests;

pub use editor::Editor;

pub const KEY: &str = "Keyboard Manager";
pub const EDITOR_SHORTCUT: Hotkey = Hotkey { win: true, ctrl: false, shift: true, alt: false, key: b'Q' };

/// While this event is set, the engine leaves the keys alone.
fn editor_event(private: bool) -> String {
    format!("PowerToys_KeyboardManager_Event_EditorWindow{}", if private { "-private" } else { "" })
}

#[derive(Default)]
struct Windows {
    /// The active window, its process and the name of its program.
    active: RefCell<(isize, u32, String)>,
}

fn to_input(k: &Key) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS::default();
    for (on, flag) in [(k.up, KEYEVENTF_KEYUP), (k.extended, KEYEVENTF_EXTENDEDKEY), (k.unicode != 0, KEYEVENTF_UNICODE)] {
        if on {
            flags |= flag;
        }
    }
    // Some programs only look at the scan code.
    let scan = if k.unicode != 0 { k.unicode } else { unsafe { MapVirtualKeyW(k.vk as u32, MAPVK_VK_TO_VSC) as u16 } };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(k.vk), wScan: scan, dwFlags: flags, dwExtraInfo: k.tag, ..Default::default() } } }
}

impl Input for Windows {
    fn down(&self, vk: u32) -> bool {
        sys::is_down(VIRTUAL_KEY(vk as u16))
    }
    fn send(&self, keys: &[Key]) -> bool {
        let inputs: Vec<_> = keys.iter().map(to_input).collect();
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) != 0 }
    }
    fn foreground(&self) -> String {
        const FRAME: &str = "ApplicationFrameHost.exe";
        let name = |w: HWND| sys::process_path(w).rsplit('\\').next().unwrap_or("").to_string();
        let mut pid = 0;
        let hwnd = unsafe { GetForegroundWindow() };
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        let mut active = self.active.borrow_mut();
        if (active.0, active.1) != (hwnd.0 as isize, pid) || active.2.is_empty() || active.2 == FRAME {
            *active = (hwnd.0 as isize, pid, name(hwnd));
            if active.2 == FRAME {
                // Store apps in full screen.
                let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
                if unsafe { GetGUIThreadInfo(0, &mut info) }.is_ok() {
                    active.2 = name(if info.hwndFocus.is_invalid() { info.hwndActive } else { info.hwndFocus });
                }
            }
        }
        active.2.clone()
    }
    fn launch(&self, what: &Arc<Launch>) {
        launch::start(what.clone(), sys::host());
    }
    fn now(&self) -> u64 {
        sys::now()
    }
}

struct Filter {
    index: usize,
    engine: Engine<Windows>,
    /// Set while PowerToys' editor needs to see the real keys.
    editor: HANDLE,
    suspended: Cell<bool>,
}

impl Filter {
    fn is_suspended(&self) -> bool {
        let suspended = !self.editor.is_invalid() && unsafe { WaitForSingleObject(self.editor, 0) } == WAIT_OBJECT_0;
        if suspended && !self.suspended.replace(suspended) {
            self.engine.release();
        }
        self.suspended.set(suspended);
        suspended
    }
}

impl KeyRemap for Filter {
    fn key(&self, k: &HookKey) -> bool {
        // What we send while suspended is only to release keys.
        if self.is_suspended() {
            return false;
        }
        let swallow = self.engine.key(Press { code: with_origin(k.vk, k.extended), down: k.down, tag: k.tag });
        sys::use_mouse_hook(self.index, self.engine.has_pending());
        swallow
    }
    fn click(&self) {
        if !self.is_suspended() {
            self.engine.click();
        }
    }
}

pub struct KeyboardManager {
    cx: Cx,
    filter: Rc<Filter>,
    /// Name and contents of the configuration in use.
    name: String,
    loaded: Value,
    approvals: config::Approvals,
    open_editor: Hotkey,
}

impl KeyboardManager {
    pub fn new(cx: Cx) -> Self {
        let name = wide(&editor_event(cx.private));
        let editor = unsafe { CreateEventW(None, true, false, PCWSTR(name.as_ptr())) }.unwrap_or_default();
        let filter = Rc::new(Filter { index: cx.index, engine: Engine::new(Windows::default()), editor, suspended: Cell::new(false) });
        Self { cx, filter, name: String::new(), loaded: Value::Null, approvals: Default::default(), open_editor: EDITOR_SHORTCUT }
    }
}

impl Module for KeyboardManager {
    fn configure(&mut self, p: &Props) {
        self.name = p.str("activeConfiguration").unwrap_or("default").to_string();
        self.open_editor = p.hotkey("EditorShortcut", EDITOR_SHORTCUT);
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.open_editor, false)]
    }
    fn files_changed(&mut self) {
        let path = self.cx.store.root.join(KEY).join(format!("{}.json", self.name));
        let file = match Store::read(&path) {
            Ok(file) => file,
            // Being written right now, or broken: keep what we have.
            Err(e) => {
                log_err("read the keyboard configuration", Err(e));
                return sys::set_timer(self.cx.timer(0), 500);
            }
        };
        sys::kill_timer(self.cx.timer(0));
        if file != self.loaded {
            let config = config::parse(&file, &mut self.approvals);
            let used = !config.is_empty();
            self.filter.engine.set_config(config);
            sys::use_mouse_hook(self.cx.index, false);
            sys::set_remap(self.cx.index, used.then(|| self.filter.clone() as _));
            self.loaded = file;
        }
    }
    fn event(&mut self, ev: &Event) {
        match ev {
            Event::Timer(_) => self.files_changed(),
            Event::Hotkey { .. } => settings_ui::open_window(Window::Keyboard, &self.cx.store.root, self.cx.private, sys::host()),
            // We will not see the keys that are released on the lock screen.
            Event::SessionLock(true) => self.filter.engine.release(),
            _ => {}
        }
    }
}

impl Drop for KeyboardManager {
    fn drop(&mut self) {
        self.filter.engine.release();
        sys::set_remap(self.cx.index, None);
        sys::use_mouse_hook(self.cx.index, false);
        sys::kill_timer(self.cx.timer(0));
        if !self.filter.editor.is_invalid() {
            let _ = unsafe { CloseHandle(self.filter.editor) };
        }
    }
}
