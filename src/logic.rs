//! Pure decision logic shared by the modules; no Win32 here so it can be tested directly.
use std::collections::VecDeque;

/// PowerToys' exclusion rule: the entry must overlap the file name part of the path.
pub fn is_app_excluded(path_upper: &str, title_upper: &str, excluded: &[String]) -> bool {
    let name_start = path_upper.rfind('\\').map_or(0, |i| i + 1);
    excluded.iter().any(|e| {
        path_upper.rfind(e.as_str()).is_some_and(|pos| pos <= name_start && pos + e.len() >= name_start.max(1))
            || (!title_upper.is_empty() && title_upper.contains(e.as_str()))
    })
}

/// Whether keys that match a shortcut are left to the program in front. Each question is only asked if needed.
pub fn shortcuts_off(off_full_screen: bool, apps: &[String], full_screen: impl FnOnce() -> bool, path_upper: impl FnOnce() -> String) -> bool {
    (off_full_screen && full_screen()) || (!apps.is_empty() && is_app_excluded(&path_upper(), "", apps))
}

/// Whole notches of a wheel. Touchpads send many small turns, which only count once they add up to one.
#[derive(Clone, Copy, Default)]
pub struct Notches(i32);

impl Notches {
    pub fn turn(&mut self, delta: i32) -> i32 {
        // Part of a notch in the other direction does not count.
        self.0 = if (self.0 < 0) != (delta < 0) { 0 } else { self.0 } + delta;
        let whole = self.0 / 120;
        self.0 %= 120;
        whole
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tap {
    Nothing,
    Start,
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum TapState {
    #[default]
    Idle,
    Down1,
    Up1,
    Down2,
    Up2,
}

/// Double tap of a Ctrl key without moving the mouse.
#[derive(Default)]
pub struct DoubleTap {
    state: TapState,
    time: u64,
    pos: (i32, i32),
}

impl DoubleTap {
    pub fn reset(&mut self) {
        self.state = TapState::Idle;
    }
    pub fn is_idle(&self) -> bool {
        self.state == TapState::Idle
    }
    /// `max_ms` is the system double-click time.
    pub fn ctrl(&mut self, down: bool, now: u64, pos: (i32, i32), max_ms: u64, allowed: bool) -> Tap {
        use TapState::*;
        match (self.state, down) {
            (Idle, true) => (self.state, self.time, self.pos) = (Down1, now, pos),
            (Down1, false) => self.state = Up1,
            (Up1, true) if allowed => {
                let dt = now.saturating_sub(self.time);
                // Very fast repeats are keyboard glitches, not taps.
                let hit = dt >= 100.min(max_ms / 5) && dt <= max_ms && self.pos == pos;
                (self.state, self.time, self.pos) = (if hit { Down2 } else { Down1 }, now, pos);
                if hit {
                    return Tap::Start;
                }
            }
            (Down2, false) => self.state = Up2,
            (Up2, true) => {
                self.reset();
                return Tap::Stop;
            }
            _ => {}
        }
        Tap::Nothing
    }
}

/// Shake: distance travelled is much larger than the diagonal of the area it happened in.
pub struct Shake {
    pub min_distance: f64,
    pub interval_ms: u64,
    pub factor_percent: f64,
    moves: VecDeque<(i64, i64, u64)>,
}

impl Shake {
    pub fn new(min_distance: i32, interval_ms: i32, factor_percent: i32) -> Self {
        Self { min_distance: min_distance as f64, interval_ms: interval_ms as u64, factor_percent: factor_percent as f64, moves: VecDeque::new() }
    }
    pub fn moved(&mut self, dx: i32, dy: i32, now: u64) -> bool {
        let (dx, dy) = (dx as i64, dy as i64);
        match self.moves.back_mut() {
            // Same direction: extend the segment, keeping the history short.
            Some(last) if last.0.signum() == dx.signum() && last.1.signum() == dy.signum() => {
                last.0 += dx;
                last.1 += dy;
                false
            }
            Some(_) => {
                self.moves.push_back((dx, dy, now));
                self.detect(now)
            }
            None => {
                self.moves.push_back((dx, dy, now));
                false
            }
        }
    }
    fn detect(&mut self, now: u64) -> bool {
        let since = now.saturating_sub(self.interval_ms);
        self.moves.retain(|m| m.2 >= since);
        let (mut dist, mut x, mut y) = (0f64, 0i64, 0i64);
        let (mut x0, mut x1, mut y0, mut y1) = (0, 0, 0, 0);
        for &(dx, dy, _) in &self.moves {
            x += dx;
            y += dy;
            dist += (dx as f64).hypot(dy as f64);
            (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
        }
        let diagonal = ((x1 - x0) as f64).hypot((y1 - y0) as f64);
        let hit = dist >= self.min_distance && diagonal > 0. && dist / diagonal > self.factor_percent / 100.;
        if hit {
            self.moves.clear();
        }
        hit
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone)]
pub struct Crosshair {
    pub radius: f32,
    pub thickness: i32,
    pub border: f32,
    pub fixed_length: Option<f32>,
    /// 0 both, 1 vertical only, 2 horizontal only
    pub orientation: i32,
}

impl Crosshair {
    /// (border, line) for left, right, top, bottom. `cursor` and `mon` (l, t, r, b) share one origin.
    pub fn layout(&self, cursor: (f32, f32), mon: (f32, f32, f32, f32)) -> [(RectF, RectF); 4] {
        // Odd widths are shifted half a pixel so edges stay on whole pixels.
        let half = if self.thickness % 2 == 1 { 0.5 } else { 0. };
        let (cx, cy, th) = (cursor.0, cursor.1, self.thickness as f32);
        let near = (cx - self.radius + 2. * half, cy - self.radius + 2. * half);
        let far = (cx + self.radius, cy + self.radius);
        // `start` is the end next to the pointer, `dir` points away from it.
        let arm = |start: f32, edge: f32, dir: f32, centre: f32, horizontal: bool| {
            let make = |start: f32, len: f32, th: f32| {
                let (along, across) = (if dir < 0. { start - len } else { start }, centre - th / 2.);
                if horizontal { RectF { x: along, y: across, w: len, h: th } } else { RectF { x: across, y: along, w: th, h: len } }
            };
            let full = ((edge - start) * dir).max(0.);
            let line = self.fixed_length.unwrap_or(full);
            let outline = self.fixed_length.map_or(full + self.border, |l| l + 2. * self.border);
            (make(start - dir * self.border, outline, th + 2. * self.border), make(start, line, th))
        };
        let mut arms = [
            arm(near.0, mon.0, -1., cy + half, true),
            arm(far.0, mon.2, 1., cy + half, true),
            arm(near.1, mon.1, -1., cx + half, false),
            arm(far.1, mon.3, 1., cx + half, false),
        ];
        match self.orientation {
            1 => arms[..2].fill(Default::default()),
            2 => arms[2..].fill(Default::default()),
            _ => {}
        }
        arms
    }
}

/// Seconds since 1970 (UTC) of an ISO-8601 timestamp such as `2026-12-27T12:56:38.09+01:00`.
pub fn parse_iso(s: &str) -> Option<i64> {
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, sec) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let rest = s.get(19..)?;
    let zone = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = match zone.as_bytes().first() {
        None | Some(b'Z') => 0,
        Some(sign @ (b'+' | b'-')) => {
            let v = zone.get(1..3)?.parse::<i64>().ok()? * 3600 + zone.get(4..6)?.parse::<i64>().ok()? * 60;
            if *sign == b'-' { -v } else { v }
        }
        _ => return None,
    };
    // Days from civil date (Howard Hinnant's algorithm).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let (era, yoe) = (y2.div_euclid(400), y2.rem_euclid(400));
    let doy = (153 * ((mo + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + sec - offset)
}

pub fn format_iso(t: i64) -> String {
    let (days, s) = (t.div_euclid(86400) + 719468, t.rem_euclid(86400));
    let (era, doe) = (days.div_euclid(146097), days.rem_euclid(146097));
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = era * 400 + yoe + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+00:00", s / 3600, s / 60 % 60, s % 60)
}

/// Next opacity for the Always On Top +/- shortcuts, or None if already at the limit.
pub fn step_opacity(current_percent: i32, delta: i32) -> Option<i32> {
    let next = (current_percent + delta).clamp(20, 100);
    (next != current_percent).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_turns_add_up_to_notches() {
        let mut n = Notches::default();
        assert_eq!((n.turn(120), n.turn(-240), n.turn(360)), (1, -2, 3), "a mouse");
        assert_eq!((0..60).map(|_| n.turn(4)).sum::<i32>(), 2, "a touchpad");
        assert_eq!((n.turn(110), n.turn(-20), n.turn(-100)), (0, 0, -1), "turning back starts again");
    }

    #[test]
    fn exclusion_matches_file_name_not_folders() {
        let ex = |s: &str| vec![s.to_string()];
        let path = r"C:\TOOLS\GAME\NOTEPAD.EXE";
        assert!(is_app_excluded(path, "", &ex("NOTEPAD.EXE")));
        assert!(is_app_excluded(path, "", &ex("NOTEPAD")));
        assert!(is_app_excluded(path, "", &ex(r"GAME\NOTEPAD")));
        assert!(!is_app_excluded(path, "", &ex("GAME")));
        assert!(!is_app_excluded(path, "", &ex("PAD.EXE")));
        assert!(is_app_excluded(path, "MY DOC - EDITOR", &ex("EDITOR")));
        assert!(!is_app_excluded(path, "ANY", &[]));
    }

    #[test]
    fn double_tap() {
        let tap = |gap: u64, moved: bool| {
            let mut t = DoubleTap::default();
            t.ctrl(true, 1000, (5, 5), 500, true);
            t.ctrl(false, 1040, (5, 5), 500, true);
            (t.ctrl(true, 1000 + gap, (5 + moved as i32, 5), 500, true), t)
        };
        assert_eq!(tap(200, false).0, Tap::Start);
        assert_eq!(tap(50, false).0, Tap::Nothing);
        assert_eq!(tap(501, false).0, Tap::Nothing);
        assert_eq!(tap(200, true).0, Tap::Nothing);
        let mut t = tap(200, false).1;
        assert_eq!(t.ctrl(false, 1300, (5, 5), 500, true), Tap::Nothing);
        assert_eq!(t.ctrl(true, 1400, (5, 5), 500, true), Tap::Stop);
        assert!(t.is_idle());
        // A held key auto-repeats "down"; that is not a second tap.
        let mut t = DoubleTap::default();
        assert!((0..20).all(|i| t.ctrl(true, 1000 + i * 30, (0, 0), 500, true) == Tap::Nothing));
    }

    #[test]
    fn shake_needs_back_and_forth() {
        let mut s = Shake::new(1000, 1000, 400);
        assert!((0..40).any(|i| s.moved(if i % 2 == 0 { 200 } else { -200 }, 0, 1000 + i * 20)));
        let mut s = Shake::new(1000, 1000, 400);
        assert!(!(0..40).any(|i| s.moved(200, if i % 2 == 0 { 3 } else { -3 }, 1000 + i * 20)));
        // Too slow: old segments expire.
        let mut s = Shake::new(1000, 1000, 400);
        assert!(!(0..40).any(|i| s.moved(if i % 2 == 0 { 200 } else { -200 }, 0, 1000 + i * 400)));
    }

    #[test]
    fn crosshair_layout() {
        let c = Crosshair { radius: 20., thickness: 5, border: 1., fixed_length: None, orientation: 0 };
        let [l, r, t, b] = c.layout((500., 400.), (0., 0., 1920., 1080.));
        assert_eq!(l.1, RectF { x: 0., y: 398., w: 481., h: 5. });
        assert_eq!(l.0, RectF { x: 0., y: 397., w: 482., h: 7. });
        assert_eq!(r.1, RectF { x: 520., y: 398., w: 1400., h: 5. });
        assert_eq!(r.0, RectF { x: 519., y: 397., w: 1401., h: 7. });
        assert_eq!(t.1, RectF { x: 498., y: 0., w: 5., h: 381. });
        assert_eq!(b.1, RectF { x: 498., y: 420., w: 5., h: 660. });
        let fixed = Crosshair { fixed_length: Some(50.), orientation: 2, ..c };
        let [l, r, t, b] = fixed.layout((500., 400.), (0., 0., 1920., 1080.));
        assert_eq!((l.1.x, l.1.w, l.0.x, l.0.w), (431., 50., 430., 52.));
        assert_eq!((r.1.x, r.1.w, r.0.x, r.0.w), (520., 50., 519., 52.));
        assert_eq!((t.0.w, b.1.h), (0., 0.));
        // Pointer closer to the edge than the gap: nothing negative.
        assert_eq!(c.layout((5., 5.), (0., 0., 100., 100.))[0].1.w, 0.);
    }

    #[test]
    fn iso_dates() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso("2026-12-27T12:56:38.0926252+00:00"), Some(1798376198));
        assert_eq!(parse_iso("2026-12-27T13:56:38+01:00"), Some(1798376198));
        assert_eq!(parse_iso("2024-02-29T23:59:59-05:30"), Some(1709270999));
        assert_eq!(format_iso(1798376198), "2026-12-27T12:56:38+00:00");
        for t in [0, 951782400, 1709164800, 4102444800] {
            assert_eq!(parse_iso(&format_iso(t)), Some(t));
        }
        for bad in ["", "2026-13-01T00:00:00Z", "2026-12-27", "2026-12-27T00:00:00+0", "ñ026-12-27T00:00:00Z"] {
            assert_eq!(parse_iso(bad), None, "{bad}");
        }
    }

    #[test]
    fn opacity_limits() {
        assert_eq!((step_opacity(100, 10), step_opacity(100, -10), step_opacity(25, -10), step_opacity(20, -10)), (None, Some(90), Some(20), None));
    }
}
