use super::*;
use crate::{app::tr, logic, sys};
use serde_json::json;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::System::Power::*;

pub(super) const PASSIVE: i32 = 0;
pub(super) const INDEFINITE: i32 = 1;
pub(super) const TIMED: i32 = 2;
pub(super) const EXPIRABLE: i32 = 3;

pub struct Awake {
    cx: Cx,
    mode: i32,
    display: bool,
    display_off_when_locked: bool,
    locked: bool,
    /// Unix time at which a timed or expirable session ends.
    until: i64,
    /// Settings that started the current session, to ignore unrelated file changes.
    applied: Option<(i32, bool, i64)>,
    /// Off for a session asked in the command line, which leaves the settings file alone.
    pub persist: bool,
}

pub(super) fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl Awake {
    pub fn new(cx: Cx) -> Self {
        Self { cx, mode: PASSIVE, display: false, display_off_when_locked: true, locked: false, until: 0, applied: None, persist: true }
    }
    fn apply(&self) {
        let mut state = ES_CONTINUOUS;
        if self.mode != PASSIVE {
            state |= ES_SYSTEM_REQUIRED;
            if self.display && !(self.locked && self.display_off_when_locked) {
                state |= ES_DISPLAY_REQUIRED;
            }
        }
        unsafe { SetThreadExecutionState(state) };
    }
    /// `span` is the length of a timed session in seconds, or when an expirable one ends.
    pub fn start(&mut self, mode: i32, display: bool, span: i64) {
        if self.applied.replace((mode, display, span)) == Some((mode, display, span)) && mode == self.mode {
            return self.apply();
        }
        (self.mode, self.display) = (mode, display);
        sys::kill_timer(self.cx.timer(0));
        match mode {
            TIMED => self.until = unix_now() + span,
            EXPIRABLE if span <= unix_now() => {
                // Same as PowerToys: a date in the past becomes "five minutes from now".
                self.until = unix_now() + 300;
                self.applied = Some((mode, display, self.until));
                self.save("expirationDateTime", json!(logic::format_iso(self.until)));
            }
            EXPIRABLE => self.until = span,
            _ => {}
        }
        if matches!(mode, TIMED | EXPIRABLE) {
            self.arm();
        }
        self.apply();
    }
    fn arm(&self) {
        let left = self.until - unix_now();
        // Long waits are split: SetTimer takes 32-bit milliseconds and does not count sleep time.
        sys::set_timer(self.cx.timer(0), (left.clamp(0, 60) * 1000).max(10) as u32);
    }
    fn finish(&mut self) {
        self.mode = PASSIVE;
        self.apply();
        sys::kill_timer(self.cx.timer(0));
        self.save("mode", json!(PASSIVE));
    }
    pub fn passive(&self) -> bool {
        self.mode == PASSIVE
    }
    fn save(&self, key: &str, v: serde_json::Value) {
        if !self.persist {
            return;
        }
        let path = self.cx.store.module_path("Awake");
        crate::app::log_err("save Awake settings", Store::update(&path, |s| s["properties"][key] = v));
    }
}

impl Module for Awake {
    fn configure(&mut self, p: &Props) {
        self.display_off_when_locked = p.bool("allowDisplayOffWhileLocked", true);
        let (mode, display) = (p.int("mode", PASSIVE, 0..=3), p.bool("keepDisplayOn", false));
        let span = match mode {
            TIMED => p.int("intervalHours", 0, 0..=100_000) as i64 * 3600 + p.int("intervalMinutes", 1, 0..=100_000) as i64 * 60,
            EXPIRABLE => p.str("expirationDateTime").and_then(logic::parse_iso).unwrap_or(0),
            _ => 0,
        };
        self.start(mode, display, span);
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Timer(t) if t == self.cx.timer(0) => {
                if unix_now() >= self.until { self.finish() } else { self.arm() }
            }
            Event::SessionLock(locked) => {
                self.locked = locked;
                self.apply();
            }
            Event::PowerResume if self.mode != PASSIVE => {
                if matches!(self.mode, TIMED | EXPIRABLE) {
                    self.arm();
                }
                self.apply();
            }
            _ => {}
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        sys::kill_timer(self.cx.timer(0));
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

/// Tray menu entry: writes the settings file, which then takes effect like any other change.
pub fn set_mode(store: &Store, mode: i32, minutes: i32) -> std::io::Result<()> {
    Store::update(&store.module_path("Awake"), |s| {
        s["properties"]["mode"] = json!(mode);
        if mode == TIMED {
            s["properties"]["intervalHours"] = json!(minutes / 60);
            s["properties"]["intervalMinutes"] = json!(minutes % 60);
        }
    })
}
pub fn toggle_display(store: &Store) -> std::io::Result<()> {
    Store::update(&store.module_path("Awake"), |s| {
        let on = s["properties"]["keepDisplayOn"].as_bool().unwrap_or(false);
        s["properties"]["keepDisplayOn"] = json!(!on);
    })
}
/// Tray entries: mode, minutes and text. The times come from `customTrayTimes` (name -> seconds), as in PowerToys.
pub fn menu(p: &Props) -> Vec<(i32, i32, String)> {
    let mut items = vec![
        (PASSIVE, 0, tr("Off (use the power plan)", "Desactivado (según el plan de energía)").to_string()),
        (INDEFINITE, 0, tr("Keep awake indefinitely", "Mantener activo indefinidamente").to_string()),
    ];
    let custom: Vec<(String, i32)> = p.0["properties"]["customTrayTimes"].as_object().into_iter().flatten().filter_map(|(name, s)| Some((name.clone(), s.as_u64()?.div_ceil(60).min(i32::MAX as u64) as i32))).filter(|t| t.1 > 0).collect();
    let times = if custom.is_empty() {
        [(30, tr("Keep awake for 30 minutes", "Mantener activo 30 minutos")), (60, tr("Keep awake for 1 hour", "Mantener activo 1 hora")), (120, tr("Keep awake for 2 hours", "Mantener activo 2 horas"))].map(|(m, t)| (t.to_string(), m)).to_vec()
    } else {
        custom
    };
    items.extend(times.into_iter().map(|(name, minutes)| (TIMED, minutes, name)));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_times_from_settings() {
        let none = json!({"properties": {}});
        let times: Vec<i32> = menu(&Props(&none)).iter().map(|m| m.1).collect();
        assert_eq!(times, [0, 0, 30, 60, 120]);
        let custom = json!({"properties": {"customTrayTimes": {"Meeting": 2700, "Lunch break": 61, "Never": 0}}});
        let items = menu(&Props(&custom));
        assert_eq!(items[2..], [(TIMED, 45, "Meeting".to_string()), (TIMED, 2, "Lunch break".to_string())]);
    }
}
