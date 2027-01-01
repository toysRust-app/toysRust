//! Power Display in the resident process: the shortcut and PowerToys' events tell the flyout's
//! process (`crate::power_display::process`), which runs while the module is on.
use super::{Cx, Module};
use crate::{power_display::{data, process}, settings::{Hotkey, Props}, sys::{self, Event}};

/// PowerToys' events; their place is the id they arrive with.
pub const SIGNALS: &[&str] = &[
    "PowerToysPowerDisplay-ToggleEvent-5f1a9c3e-7d2b-4e8f-9a6c-3b5d7e9f1a2c",
    "PowerToysLightSwitch-LightThemeEvent-50077121-2ffc-4841-9c86-ab1bd3f9baca",
    "PowerToysLightSwitch-DarkThemeEvent-b3a835c0-eaa2-49b0-b8eb-f793e3df3368",
    "PowerToysPowerDisplay-SettingsUpdatedEvent-2e4d6f8a-1c3b-5e7f-9a1d-4c6e8f0b2d3e",
    "PowerToysPowerDisplay-RescanMonitorsEvent-7f3e8c5a-1d4b-4a9e-bc6f-5d8a2b9e3c4f",
];
const SHORTCUT: u8 = 5;
const BRIGHTER: u8 = 6;
const DARKER: u8 = 7;

pub struct PowerDisplay {
    cx: Cx,
    hotkey: Hotkey,
    /// Brightness up and down. Not set until the user does.
    steps: [Hotkey; 2],
    started: bool,
    /// A change of theme that came before the process was ready, and how many times to try again.
    theme: Option<(&'static str, u8)>,
}

impl PowerDisplay {
    pub fn new(cx: Cx) -> Self {
        Self { cx, hotkey: data::DEFAULT_HOTKEY, steps: Default::default(), started: false, theme: None }
    }
    /// When Windows starts, the theme may change before the process exists.
    fn tell_theme(&mut self, theme: &'static str, tries: u8) {
        self.theme = (!process::send(self.cx.private, theme) && tries > 0).then(|| (theme, tries - 1));
        match self.theme {
            Some(_) => sys::set_timer(self.cx.timer(0), 2000),
            None => sys::kill_timer(self.cx.timer(0)),
        }
    }
    fn toggle(&self) {
        if !process::send(self.cx.private, "toggle") {
            process::spawn(&self.cx.store.root, self.cx.private, true);
        }
    }
}

impl Module for PowerDisplay {
    fn configure(&mut self, p: &Props) {
        self.hotkey = p.hotkey("activation_shortcut", data::DEFAULT_HOTKEY);
        self.steps = ["brightness_up_shortcut", "brightness_down_shortcut"].map(|key| p.hotkey(key, Hotkey::default()));
        if std::mem::replace(&mut self.started, true) {
            process::send(self.cx.private, "settings");
        } else {
            process::spawn(&self.cx.store.root, self.cx.private, false);
        }
    }

    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(SHORTCUT, self.hotkey, false), (BRIGHTER, self.steps[0], true), (DARKER, self.steps[1], true)]
    }

    fn event(&mut self, ev: &Event) {
        let message = match ev {
            Event::Hotkey { id: SHORTCUT | 0, .. } => return self.toggle(),
            Event::Hotkey { id: 1, .. } => return self.tell_theme("light", 15),
            Event::Hotkey { id: 2, .. } => return self.tell_theme("dark", 15),
            Event::Timer(t) if *t == self.cx.timer(0) => {
                if let Some((theme, tries)) = self.theme {
                    self.tell_theme(theme, tries);
                }
                return;
            }
            Event::Hotkey { id: BRIGHTER, .. } => "brighter",
            Event::Hotkey { id: DARKER, .. } => "darker",
            Event::Hotkey { id: 3, .. } => "settings",
            // A monitor was plugged in or out, or the machine woke up.
            Event::Hotkey { id: 4, .. } | Event::DisplayChange | Event::PowerResume => "rescan",
            _ => return,
        };
        process::send(self.cx.private, message);
    }
}

impl Drop for PowerDisplay {
    fn drop(&mut self) {
        sys::kill_timer(self.cx.timer(0));
        process::send(self.cx.private, "exit");
    }
}
