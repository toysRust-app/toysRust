use super::*;
use crate::{app::log_err, power_display::hw, schedule::{self, Config, Mode, Schedule, World}, sys::{self, Event}, win::{self, THEME_KEY}};
use serde_json::json;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Dwm::DwmGetColorizationColor,
        System::{Registry::*, SystemInformation::{GetLocalTime, GetSystemTime}, Threading::*, Time::*},
        UI::WindowsAndMessaging::*,
    },
    core::*,
};

const THEMES: [PCWSTR; 2] = [w!("SystemUsesLightTheme"), w!("AppsUseLightTheme")];
const NIGHT_LIGHT: PCWSTR = w!(
    r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate"
);
/// `FILETIME` units in a minute.
const MINUTE: i64 = 600_000_000;

fn filetime(t: &SYSTEMTIME) -> i64 {
    let mut f = FILETIME::default();
    let _ = unsafe { SystemTimeToFileTime(t, &mut f) };
    (f.dwHighDateTime as i64) << 32 | f.dwLowDateTime as i64
}
fn systemtime(t: i64) -> SYSTEMTIME {
    let mut s = SYSTEMTIME::default();
    let _ = unsafe { FileTimeToSystemTime(&FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 }, &mut s) };
    s
}
/// Local minutes.
fn now() -> i64 {
    filetime(&unsafe { GetLocalTime() }) / MINUTE
}
/// Takes daylight saving time into account.
fn to_utc(local: i64) -> i64 {
    let mut utc = SYSTEMTIME::default();
    let _ = unsafe { TzSpecificLocalTimeToSystemTime(None, &systemtime(local), &mut utc) };
    filetime(&utc)
}

/// Sunrise and sunset of a place on a day counted from 1601, in local minutes since midnight.
fn sun_of_day(place: (f64, f64), day: i64) -> (i32, i32) {
    // At noon, so it is right even on the day that daylight saving time starts or ends.
    let noon = (day * 24 + 12) * 60 * MINUTE;
    let date = systemtime(noon);
    schedule::sun_times(place, (date.wYear as i32, date.wMonth as i32, date.wDay as i32), ((to_utc(noon) - noon) / MINUTE) as i32)
}

/// Today's, for the settings window.
pub fn today_sun(place: (f64, f64)) -> (i32, i32) {
    sun_of_day(place, now() / (24 * 60))
}

/// Fires our timer 1 whenever Night Light changes.
struct NightWatch {
    key: HKEY,
    event: HANDLE,
}
impl NightWatch {
    fn new(cx: &Cx) -> Result<Self> {
        let mut key = HKEY::default();
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, NIGHT_LIGHT, None, KEY_NOTIFY, &mut key) }.ok()?;
        let event = match unsafe { CreateEventW(None, false, false, None) } {
            Ok(e) => e,
            Err(e) => {
                let _ = unsafe { RegCloseKey(key) };
                return Err(e);
            }
        };
        sys::watch_handle(event, cx.timer(1));
        let watch = Self { key, event };
        watch.arm()?;
        Ok(watch)
    }
    /// Each notification is for one change only.
    fn arm(&self) -> Result<()> {
        unsafe { RegNotifyChangeKeyValue(self.key, false, REG_NOTIFY_CHANGE_LAST_SET, Some(self.event), true) }.ok()
    }
}
impl Drop for NightWatch {
    fn drop(&mut self) {
        sys::unwatch_handle(self.event);
        unsafe {
            let _ = RegCloseKey(self.key);
            let _ = CloseHandle(self.event);
        }
    }
}

struct Windows {
    store: Rc<Store>,
    private: bool,
    wait_full_screen: bool,
    wait_apps: Vec<String>,
    keep_accent: bool,
    /// The monitors are changing: what they are now does not count yet.
    settling: bool,
}

fn write(name: PCWSTR, on: bool) -> Result<()> {
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, THEME_KEY, name, REG_DWORD.0, Some(&(on as u32) as *const _ as *const _), 4) }.ok()
}

/// The light taskbar cannot show the accent color. Given whether it is shown now and whether we took it away: what to write,
/// if anything, and whether it is to be given back with the dark theme.
fn accent(light: bool, shown: bool, taken: bool) -> (Option<bool>, bool) {
    if light { (shown.then_some(false), shown || taken) } else { (taken.then_some(true), false) }
}

/// Tells every window. It takes a while, as each of them repaints before answering.
/// Those told before Windows has renewed its own colors take the old ones, so all are told again a
/// moment later (PowerToys does it by announcing the theme of Windows and that of the apps apart).
fn announce() {
    static LAST: AtomicU32 = AtomicU32::new(0);
    let mine = LAST.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        for wait in [0, 500] {
            std::thread::sleep(std::time::Duration::from_millis(wait));
            let (mut accent, mut opaque) = (0, BOOL(0));
            let _ = unsafe { DwmGetColorizationColor(&mut accent, &mut opaque) };
            let messages = [
                (WM_SETTINGCHANGE, WPARAM(0), LPARAM(w!("ImmersiveColorSet").0 as isize)),
                (WM_THEMECHANGED, WPARAM(0), LPARAM(0)),
                (WM_DWMCOLORIZATIONCOLORCHANGED, WPARAM(accent as usize), LPARAM(opaque.0 as isize)),
            ];
            for (msg, wp, lp) in messages {
                // Changed again meanwhile: that announcement is the one that counts.
                if LAST.load(Ordering::SeqCst) != mine {
                    return;
                }
                unsafe { SendMessageTimeoutW(HWND_BROADCAST, msg, wp, lp, SMTO_ABORTIFHUNG, 5000, None) };
            }
        }
    });
}

impl Windows {
    fn accent(&self, light: bool) {
        const SHOWN: PCWSTR = w!("ColorPrevalence");
        const TAKEN: &str = "accent_on_taskbar";
        let root = &self.store.root;
        let taken = Store::read(&crate::prefs::path(root)).is_ok_and(|v| v[TAKEN] == true);
        let (change, keep) = accent(light, win::light_theme(SHOWN) == Some(true), taken);
        if keep != taken {
            log_err("save the accent of the taskbar", crate::prefs::update(root, |d| d[TAKEN] = json!(keep)));
        }
        if let Some(on) = change {
            log_err("change the accent of the taskbar", write(SHOWN, on));
        }
    }
}

impl World for Windows {
    fn themes(&self) -> [Option<bool>; 2] {
        THEMES.map(win::light_theme)
    }
    fn set_themes(&mut self, light: [Option<bool>; 2]) {
        for (theme, light) in light.iter().enumerate().filter_map(|(i, l)| Some((i, (*l)?))) {
            log_err("change theme", write(THEMES[theme], light));
        }
        // After both themes: browsers watch the registry and would paint once with only one of them changed.
        if let Some(light) = light[schedule::SYSTEM].filter(|_| !self.keep_accent) {
            self.accent(light);
        }
        announce();
    }
    fn night_light(&self) -> Option<bool> {
        let mut data = [0u8; 4096];
        let mut size = data.len() as u32;
        unsafe { RegGetValueW(HKEY_CURRENT_USER, NIGHT_LIGHT, w!("Data"), RRF_RT_REG_BINARY, None, Some(data.as_mut_ptr() as *mut _), Some(&mut size)) }.ok().ok()?;
        schedule::night_light_on(&data[..size as usize])
    }
    fn external_monitor(&self) -> Option<bool> {
        if self.settling { None } else { hw::external() }
    }
    fn busy(&self) -> bool {
        self.wait_full_screen && sys::full_screen() || sys::is_excluded(unsafe { GetForegroundWindow() }, &self.wait_apps)
    }
    fn sun(&mut self, place: (f64, f64), day: i64) -> (i32, i32) {
        let (light, dark) = sun_of_day(place, day);
        // PowerToys' settings window shows them.
        let path = self.store.module_path("LightSwitch");
        let saved = Store::read(&path).is_ok_and(|v| (Props(&v).int("lightTime", -1, -1..=1439), Props(&v).int("darkTime", -1, -1..=1439)) == (light, dark));
        if !saved {
            log_err("save sun times", Store::update(&path, |s| {
                s["properties"]["lightTime"] = json!({ "value": light });
                s["properties"]["darkTime"] = json!({ "value": dark });
            }));
        }
        (light, dark)
    }
    fn applied(&mut self, light: bool) {
        if self.private {
            return;
        }
        let name = if light {
            w!("Local\\PowerToysLightSwitch-LightThemeEvent-50077121-2ffc-4841-9c86-ab1bd3f9baca")
        } else {
            w!("Local\\PowerToysLightSwitch-DarkThemeEvent-b3a835c0-eaa2-49b0-b8eb-f793e3df3368")
        };
        unsafe {
            // It only exists while Power Display is running.
            if let Ok(e) = OpenEventW(EVENT_MODIFY_STATE, false, name) {
                let _ = SetEvent(e);
                let _ = CloseHandle(e);
            }
        }
    }
}

pub struct LightSwitch {
    cx: Cx,
    hotkey: Hotkey,
    config: Config,
    schedule: Schedule,
    world: Windows,
    night: Option<NightWatch>,
}

const T_MONITORS: usize = 2;

impl LightSwitch {
    pub fn new(cx: Cx) -> Self {
        let world = Windows { store: cx.store.clone(), private: cx.private, wait_full_screen: false, wait_apps: vec![], keep_accent: false, settling: false };
        Self { cx, hotkey: Hotkey::default(), config: Config::default(), schedule: Schedule::default(), world, night: None }
    }
    fn settled(&mut self) {
        sys::kill_timer(self.cx.timer(T_MONITORS));
        self.world.settling = false;
    }
    /// Sleeps until the next scheduled change.
    fn arm(&self) {
        let timer = self.cx.timer(0);
        if self.schedule.waiting {
            return sys::set_timer(timer, 30_000);
        }
        let now = now();
        let Some(minutes) = self.schedule.next(now) else { return sys::kill_timer(timer) };
        let left = (to_utc((now + minutes) * MINUTE) - filetime(&unsafe { GetSystemTime() })) / 10_000;
        // At least a moment, in case the target falls in the hour that daylight saving time skips.
        sys::set_timer(timer, left.clamp(1000, i32::MAX as i64) as u32);
    }
}

impl Module for LightSwitch {
    fn configure(&mut self, p: &Props) {
        self.hotkey = p.hotkey("toggle-theme-hotkey", keys(true, true, true, false, b'D'));
        let mode = match p.str("scheduleMode") {
            Some("FixedHours") => Mode::FixedHours,
            Some("SunsetToSunrise") => Mode::SunsetToSunrise,
            Some("FollowNightLight") => Mode::FollowNightLight,
            Some("ExternalMonitor") => Mode::ExternalMonitor,
            _ => Mode::Off,
        };
        // We write the sun times ourselves: that is not a change of settings.
        let time = |key, default| if mode == Mode::SunsetToSunrise { 0 } else { p.int(key, default, 0..=1439) };
        self.config = Config {
            mode,
            place: Config::parse_place(p.str("latitude").unwrap_or(""), p.str("longitude").unwrap_or("")),
            light: time("lightTime", 480),
            dark: time("darkTime", 1200),
            sunrise_offset: p.int("sunrise_offset", 0, -1439..=1439),
            sunset_offset: p.int("sunset_offset", 0, -1439..=1439),
            system: p.bool("changeSystem", true),
            apps: p.bool("changeApps", true),
            monitor_dark: p.str("monitor_theme") == Some("Dark"),
        };
        self.world.wait_full_screen = p.bool("wait_full_screen", false);
        self.world.wait_apps = p.excluded_apps();
        self.world.keep_accent = p.bool("keep_accent", false);
        if mode != Mode::FollowNightLight {
            self.night = None;
        } else if self.night.is_none() {
            self.night = NightWatch::new(&self.cx).map_err(|e| log_err("watch Night Light", Err(e))).ok();
        }
        if mode != Mode::ExternalMonitor {
            self.settled();
        }
        self.schedule.update(self.config, now(), &mut self.world);
        self.arm();
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false)]
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Hotkey { .. } => self.schedule.toggle(now(), &mut self.world),
            Event::Timer(t) if t == self.cx.timer(1) => {
                if let Some(n) = &self.night {
                    log_err("watch Night Light", n.arm());
                }
                self.schedule.signal_changed(now(), &mut self.world);
            }
            // Windows sends several in a row: the theme changes once, when it is quiet.
            Event::DisplayChange | Event::PowerResume if self.config.mode == Mode::ExternalMonitor => {
                self.world.settling = true;
                sys::set_timer(self.cx.timer(T_MONITORS), 1500);
            }
            Event::Timer(t) if t == self.cx.timer(T_MONITORS) => {
                self.settled();
                self.schedule.signal_changed(now(), &mut self.world);
            }
            Event::ClockChange => {
                self.schedule.forget_sun();
                self.schedule.update(self.config, now(), &mut self.world);
            }
            Event::Timer(_) | Event::PowerResume | Event::ThemeChange => self.schedule.update(self.config, now(), &mut self.world),
            _ => return,
        }
        self.arm();
    }
}

impl Drop for LightSwitch {
    fn drop(&mut self) {
        sys::kill_timer(self.cx.timer(0));
        self.settled();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accent_comes_back_with_the_dark_theme() {
        assert_eq!(accent(true, true, false), (Some(false), true));
        assert_eq!(accent(true, false, true), (None, true));
        assert_eq!(accent(false, false, true), (Some(true), false));
        // Nobody had it: it is left alone.
        assert_eq!(accent(true, false, false), (None, false));
        assert_eq!(accent(false, false, false), (None, false));
    }
}
