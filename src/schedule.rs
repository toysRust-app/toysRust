//! When Light Switch changes the theme. Pure logic: Windows is behind `World`.

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Mode {
    #[default]
    Off,
    FixedHours,
    SunsetToSunrise,
    FollowNightLight,
    ExternalMonitor,
}

impl Mode {
    /// Follows something that is on or off, not the clock.
    fn follows(self) -> bool {
        matches!(self, Mode::FollowNightLight | Mode::ExternalMonitor)
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Config {
    pub mode: Mode,
    /// Latitude and longitude.
    pub place: Option<(f64, f64)>,
    /// Minutes since midnight.
    pub light: i32,
    pub dark: i32,
    pub sunrise_offset: i32,
    pub sunset_offset: i32,
    pub system: bool,
    pub apps: bool,
    /// The theme with an external monitor; without one, the other.
    pub monitor_dark: bool,
}

impl Config {
    /// PowerToys' default of 0,0 means that no place was chosen.
    pub fn parse_place(latitude: &str, longitude: &str) -> Option<(f64, f64)> {
        let (lat, lon): (f64, f64) = (latitude.trim().parse().ok()?, longitude.trim().parse().ok()?);
        ((lat, lon) != (0., 0.) && (-90. ..=90.).contains(&lat) && (-180. ..=180.).contains(&lon)).then_some((lat, lon))
    }
    /// The theme that goes with Night Light, or an external monitor, being there or not.
    fn light_when(&self, on: bool) -> bool {
        if self.mode == Mode::ExternalMonitor { on != self.monitor_dark } else { !on }
    }
    fn themes(&self) -> impl Iterator<Item = usize> + use<> {
        [self.system, self.apps].into_iter().enumerate().filter_map(|(i, on)| on.then_some(i))
    }
}

pub const SYSTEM: usize = 0;
pub const APPS: usize = 1;
/// Whether each theme (`SYSTEM`, `APPS`) is light, if it could be read.
type Themes = [Option<bool>; 2];

pub trait World {
    fn themes(&self) -> Themes;
    /// Changes the given themes together, as announcing the change is slow.
    fn set_themes(&mut self, light: Themes);
    fn night_light(&self) -> Option<bool>;
    /// None if the displays cannot be read now.
    fn external_monitor(&self) -> Option<bool>;
    /// Something is in front that the schedule must not disturb.
    fn busy(&self) -> bool {
        false
    }
    /// Sunrise and sunset of a day, in minutes since midnight.
    fn sun(&mut self, place: (f64, f64), day: i64) -> (i32, i32);
    /// The theme changed; Power Display may want to know.
    fn applied(&mut self, light: bool);
}

const DAY: i64 = 24 * 60;

/// What a mode that does not go by the clock follows.
fn signal(mode: Mode, w: &impl World) -> Option<bool> {
    if mode == Mode::ExternalMonitor { w.external_monitor() } else { w.night_light() }
}

fn is_light(minute: i32, light: i32, dark: i32) -> bool {
    if light < dark { (light..dark).contains(&minute) } else { minute >= light || minute < dark }
}

/// All times are local minutes counted from any midnight.
#[derive(Default)]
pub struct Schedule {
    config: Option<Config>,
    /// The user chose another theme by hand; it stays until the next scheduled change.
    pub manual: bool,
    signal: Option<bool>,
    /// Day of the current sun times.
    day: Option<i64>,
    pub light: i32,
    pub dark: i32,
    /// Time, light and dark at the last evaluation.
    last: Option<(i64, i32, i32)>,
    /// Themes we last saw, to recognise changes made by others.
    seen: Themes,
    unannounced: Option<bool>,
    /// The theme is to change as soon as `World::busy` is over.
    pub waiting: bool,
}

impl Schedule {
    /// Applies the settings. Call it with the same ones whenever something may have changed.
    pub fn update(&mut self, config: Config, now: i64, w: &mut impl World) {
        if self.config.is_none() {
            self.see(w.themes());
        }
        if self.config == Some(config) {
            self.notice_changes(now, w);
        } else {
            self.signal = self.signal.filter(|_| self.config.is_some_and(|c| c.mode == config.mode));
            (self.config, self.manual, self.day, self.unannounced) = (Some(config), false, None, None);
        }
        if config.mode.follows() && self.read_signal(config.mode, w).is_none() {
            return;
        }
        self.apply(now, w);
    }
    /// Night Light or the monitors may have changed.
    pub fn signal_changed(&mut self, now: i64, w: &mut impl World) {
        // A real transition ends the manual choice, even one we had not noticed yet.
        let follows = self.config.map(|c| c.mode).filter(|m| m.follows());
        match follows.map_or(Some(false), |mode| self.read_signal(mode, w)) {
            None => return,
            Some(true) => {}
            Some(false) => self.notice_changes(now, w),
        }
        self.apply(now, w);
    }
    pub fn toggle(&mut self, now: i64, w: &mut impl World) {
        let Some(config) = self.config else { return };
        let (before, mut wanted) = (w.themes(), [None; 2]);
        for i in config.themes() {
            let Some(light) = before[i] else { return };
            wanted[i] = Some(!light);
        }
        if wanted == [None; 2] {
            return;
        }
        w.set_themes(wanted);
        let themes = w.themes();
        self.see(themes);
        self.unannounced = None;
        self.update_times(now, w);
        let follows = config.mode.follows();
        let expired = if follows {
            let before = self.signal;
            // Displays that cannot be read now are still what they were.
            self.signal = signal(config.mode, w).or(before.filter(|_| config.mode == Mode::ExternalMonitor));
            before != self.signal
        } else {
            config.mode != Mode::Off && self.crossed(now)
        };
        self.manual = if follows && self.signal.is_none() {
            true
        } else if expired {
            let plan = self.plan(now);
            self.record(now);
            config.themes().any(|i| themes[i].is_some_and(|t| t != plan))
        } else {
            !self.manual
        };
        self.announce(themes, w);
        self.apply(now, w);
    }
    /// Minutes until the schedule has something to do.
    pub fn next(&self, now: i64) -> Option<i64> {
        let mode = self.config?.mode;
        let until = |minute: i32| (minute as i64 - now % DAY + DAY - 1) % DAY + 1;
        match mode {
            Mode::Off | Mode::FollowNightLight | Mode::ExternalMonitor => None,
            Mode::FixedHours => Some(until(self.light).min(until(self.dark))),
            // The sun times change at midnight.
            Mode::SunsetToSunrise => Some(until(self.light).min(until(self.dark)).min(until(0))),
        }
    }
    /// The clock or the time zone changed, so the sun times may be wrong.
    pub fn forget_sun(&mut self) {
        self.day = None;
    }

    fn see(&mut self, themes: Themes) {
        for (seen, t) in self.seen.iter_mut().zip(themes) {
            *seen = t.or(*seen);
        }
    }
    /// None if it cannot be read; true if it was turned on or off since the last time.
    fn read_signal(&mut self, mode: Mode, w: &impl World) -> Option<bool> {
        let new = signal(mode, w)?;
        let crossed = self.signal.replace(new).is_some_and(|old| old != new);
        self.manual &= !crossed;
        Some(crossed)
    }
    fn update_times(&mut self, now: i64, w: &mut impl World) {
        let Some(c) = self.config else { return };
        let minute = |m: i32| m.rem_euclid(DAY as i32);
        match (c.mode, c.place) {
            (Mode::SunsetToSunrise, Some(place)) if self.day != Some(now / DAY) => {
                self.day = Some(now / DAY);
                let (light, dark) = w.sun(place, now / DAY);
                (self.light, self.dark) = (minute(light + c.sunrise_offset), minute(dark + c.sunset_offset));
            }
            (Mode::FixedHours, _) => (self.light, self.dark) = (minute(c.light), minute(c.dark)),
            _ => {}
        }
    }
    fn record(&mut self, now: i64) {
        self.last = Some((now, self.light, self.dark));
    }
    /// Whether a scheduled change happened since the last evaluation.
    fn crossed(&self, now: i64) -> bool {
        let Some((last, last_light, last_dark)) = self.last else { return false };
        if now <= last || now - last >= DAY {
            return now > last;
        }
        let (a, b) = ((last % DAY) as i32, (now % DAY) as i32);
        if last / DAY == now / DAY {
            return [self.light, self.dark].iter().any(|t| a < *t && b >= *t);
        }
        a < last_light || a < last_dark || b >= self.light || b >= self.dark
    }
    /// Whether the theme should be light.
    fn plan(&self, now: i64) -> bool {
        match self.config {
            Some(c) if c.mode.follows() => self.signal.is_none_or(|on| c.light_when(on)),
            _ => is_light((now % DAY) as i32, self.light, self.dark),
        }
    }
    /// A theme changed by someone else counts as a manual choice.
    fn notice_changes(&mut self, now: i64, w: &mut impl World) {
        let Some(config) = self.config.filter(|c| c.mode != Mode::Off && !self.manual) else { return };
        self.update_times(now, w);
        let on = if config.mode.follows() { signal(config.mode, w) } else { None };
        let plan = match on {
            None if config.mode.follows() => return,
            Some(on) => config.light_when(on),
            None => self.plan(now),
        };
        let themes = w.themes();
        let changed = self.changed(themes);
        self.see(themes);
        if config.themes().any(|i| changed[i] && themes[i] != Some(plan)) {
            (self.manual, self.unannounced) = (true, None);
            self.signal = on.or(self.signal);
            self.record(now);
            self.announce(themes, w);
        } else if config.themes().any(|i| changed[i]) {
            self.unannounced = Some(plan);
        }
    }
    fn changed(&self, themes: Themes) -> [bool; 2] {
        [0, 1].map(|i| themes[i].is_some() && self.seen[i].is_some() && themes[i] != self.seen[i])
    }
    /// Sets the theme that the schedule asks for now, unless the user chose another one.
    fn apply(&mut self, now: i64, w: &mut impl World) {
        let Some(config) = self.config else { return };
        self.waiting = false;
        self.update_times(now, w);
        if config.mode == Mode::Off || self.manual && (config.mode.follows() || !self.crossed(now)) {
            return self.record(now);
        }
        self.manual = false;
        if config.mode.follows() && self.signal.is_none() {
            return;
        }
        let light = self.plan(now);
        self.unannounced = self.unannounced.filter(|l| *l == light);
        let (before, mut wanted) = (w.themes(), [None; 2]);
        for i in config.themes().filter(|i| before[*i] != Some(light)) {
            wanted[i] = Some(light);
        }
        let write = wanted != [None; 2];
        if write && w.busy() {
            // Nothing is recorded, so that the next evaluation finds the same change to make.
            self.waiting = true;
            return;
        }
        if write {
            w.set_themes(wanted);
        }
        let themes = if write { w.themes() } else { before };
        let changed = self.changed(themes);
        if write || config.themes().any(|i| changed[i]) {
            self.unannounced = Some(light);
        }
        for i in 0..2 {
            // What we wrote but cannot read must not look like someone else's change later.
            self.seen[i] = if wanted[i].is_some() { themes[i] } else { themes[i].or(self.seen[i]) };
        }
        if config.themes().all(|i| themes[i] == Some(light)) && self.unannounced.take().is_some() {
            self.announce(themes, w);
        }
        self.record(now);
    }
    fn announce(&self, themes: Themes, w: &mut impl World) {
        if let Some(light) = self.config.and_then(|c| c.themes().next()).and_then(|i| themes[i]) {
            w.applied(light);
        }
    }
}

/// The values PowerToys' settings allow for the sunrise and sunset offsets, given the times of the day
/// without them. A saved offset outside them stays allowed.
pub fn offset_ranges(light: i32, dark: i32, rise: i32, set: i32) -> [(i32, i32); 2] {
    [((-light).min(rise), rise.max((dark + set - light - 1).max(0))), (set.min((light + rise - dark + 1).min(0)), (1439 - dark).max(set))]
}

/// The offsets PowerToys saves with a new location: sunset first, so it never precedes sunrise.
pub fn clamp_offsets(light: i32, dark: i32, rise: i32, set: i32) -> (i32, i32) {
    if !(0..1440).contains(&light) || !(0..1440).contains(&dark) {
        return (rise, set);
    }
    let sunset = |set: i32, rise: i32| set.max((light + rise - dark + 1).min(0)).min(1439 - dark);
    let set = sunset(set, rise);
    let rise = rise.max(-light).min((dark + set - light - 1).max(0));
    (rise, sunset(set, rise))
}

/// Sunrise and sunset in local minutes since midnight. `bias` is UTC minus local time, in minutes.
/// Where the sun does not rise or set that day the result has no meaning, as in PowerToys.
pub fn sun_times((latitude, longitude): (f64, f64), (year, month, day): (i32, i32, i32), bias: i32) -> (i32, i32) {
    let day_of_year = 275 * month / 9 - (month + 9) / 12 * (1 + (year % 4 + 2) / 3) + day - 30;
    let hour = longitude / 15.;
    let event = |sunrise: bool| -> i32 {
        let t = day_of_year as f64 + (if sunrise { 6. } else { 18. } - hour) / 24.;
        let wrap = |v: f64| if v < 0. { v + 360. } else if v > 360. { v - 360. } else { v };
        let mean = 0.9856 * t - 3.289;
        let long = wrap(mean + 1.916 * mean.to_radians().sin() + 0.020 * (2. * mean.to_radians()).sin() + 282.634);
        let ascension = wrap((0.91764 * long.to_radians().tan()).atan().to_degrees());
        let ascension = (ascension + (long / 90.).floor() * 90. - (ascension / 90.).floor() * 90.) / 15.;
        let sin_dec = 0.39782 * long.to_radians().sin();
        let cos_hour = (90.833f64.to_radians().cos() - sin_dec * latitude.to_radians().sin()) / (sin_dec.asin().cos() * latitude.to_radians().cos());
        let utc = if (-1. ..=1.).contains(&cos_hour) {
            let angle = cos_hour.acos().to_degrees();
            let angle = if sunrise { 360. - angle } else { angle } / 15.;
            (angle + ascension - 0.06571 * t - 6.622 - hour).rem_euclid(24.)
        } else {
            -1.
        };
        let local = (utc - bias as f64 / 60.).rem_euclid(24.);
        local as i32 * 60 + (local.fract() * 60.) as i32
    };
    (event(true), event(false))
}

/// Reads the state that Windows keeps for Night Light in the registry.
pub fn night_light_on(data: &[u8]) -> Option<bool> {
    Some(data.get(23..25)? == [0x10, 0x00])
}

#[cfg(test)]
mod offset_tests {
    use super::*;

    #[test]
    fn offsets_stay_within_the_day() {
        // Sun at 07:00 and 19:00.
        assert_eq!(offset_ranges(420, 1140, 0, 0), [(-420, 719), (-719, 299)]);
        // A saved value outside today's range stays allowed.
        assert_eq!(offset_ranges(420, 1140, -500, 400), [(-500, 1119), (-1219, 400)]);
        assert_eq!(clamp_offsets(420, 1140, -500, 400), (-420, 299));
        assert_eq!(clamp_offsets(420, 1140, 30, -30), (30, -30));
        assert_eq!(clamp_offsets(-1, 1140, -1439, 0), (-1439, 0), "no sun that day");
    }
}
