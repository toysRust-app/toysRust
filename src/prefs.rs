//! The options PowerToys does not have, in `ToysRust\settings.json` inside its settings folder, so
//! that none of its own files changes and its backup still takes them along.
use crate::settings::{Argb, Store, parse_color};
use serde_json::Value;
use std::{path::{Path, PathBuf}, sync::{OnceLock, RwLock, atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed}}};

/// Accent colors to choose instead of Windows': (word saved, on a light theme, on a dark one).
pub const ACCENTS: [(&str, u32, u32); 7] = [
    ("blue", 0x005FB8, 0x4CC2FF),
    ("teal", 0x00666D, 0x4DD8DA),
    ("green", 0x0F6B0F, 0x6CCB5F),
    ("orange", 0x9D4700, 0xFF9F4A),
    ("red", 0xB4231A, 0xFF8A80),
    ("pink", 0xA80069, 0xFF80C8),
    ("purple", 0x6B3FA0, 0xC4A7FF),
];

/// The custom accent until one is picked.
const CUSTOM_ACCENT: u32 = 0x0078D4;

/// Text sizes to choose instead of Windows', in percent.
pub const TEXT_SIZES: [usize; 4] = [100, 110, 125, 150];

/// The percent chosen; 0 is Windows' own.
static TEXT: AtomicUsize = AtomicUsize::new(0);
/// Its place in `ACCENTS` plus one; 0 is Windows' own, and past the last one is the custom color.
static ACCENT: AtomicUsize = AtomicUsize::new(0);
static CUSTOM: AtomicU32 = AtomicU32::new(CUSTOM_ACCENT);
static BLACK: AtomicBool = AtomicBool::new(false);
static STILL: AtomicBool = AtomicBool::new(false);
static COMPACT: AtomicBool = AtomicBool::new(false);
static QUIET: AtomicBool = AtomicBool::new(false);
static WIDE: AtomicBool = AtomicBool::new(false);
static MUTE: AtomicBool = AtomicBool::new(false);
static QUIET_FULL: AtomicBool = AtomicBool::new(false);
/// Milliseconds; 0 until something is read.
static SIGN: AtomicUsize = AtomicUsize::new(0);

/// The materials chosen; None until something is read, which means the defaults.
#[cfg(windows)]
static MATERIAL: RwLock<Option<crate::material::Choice>> = RwLock::new(None);
/// The settings folder, to read the file again.
static ROOT: OnceLock<PathBuf> = OnceLock::new();

#[cfg(windows)]
pub fn material() -> crate::material::Choice {
    MATERIAL.read().ok().and_then(|m| *m).unwrap_or_default()
}

/// Reads again what `load` read, for a window that stays alive between uses.
pub fn refresh() {
    if let Some(root) = ROOT.get() {
        load(root);
    }
}

pub fn path(root: &Path) -> PathBuf {
    root.join("ToysRust").join("settings.json")
}

/// Changes the file. One that is damaged is set aside: these options can be chosen again, and it would keep any from being saved.
pub fn update(root: &Path, f: impl FnOnce(&mut Value)) -> std::io::Result<()> {
    let path = path(root);
    let damaged = match Store::read(&path) {
        Ok(v) => !v.is_null() && !v.is_object(),
        Err(e) => e.kind() == std::io::ErrorKind::Other,
    };
    if damaged {
        std::fs::rename(&path, path.with_extension("json.bad"))?;
    }
    Store::update(&path, f)
}

/// Reads the file and makes it count. One that is being written keeps what was there.
pub fn load(root: &Path) {
    let _ = ROOT.set(root.to_path_buf());
    if let Ok(v) = Store::read(&path(root)) {
        apply(&v);
    }
}

pub fn apply(v: &Value) {
    #[cfg(windows)]
    if let Ok(mut m) = MATERIAL.write() {
        *m = Some(crate::material::Choice::read(v));
    }
    let (accent, custom, black) = look_of(v);
    ACCENT.store(accent, Relaxed);
    CUSTOM.store(custom, Relaxed);
    BLACK.store(black, Relaxed);
    // For the resident process: on the thread of the keyboard hook, which is the one that reads it.
    #[cfg(windows)]
    {
        let apps = v["shortcuts_off_apps"].as_str().unwrap_or("").lines().map(|l| l.trim().to_uppercase()).filter(|l| !l.is_empty()).collect();
        crate::sys::set_shortcuts_off(flag(v, "shortcuts_off_fullscreen", false), apps);
    }
    TEXT.store(text_size_of(v), Relaxed);
    STILL.store(!v["animations"].as_bool().unwrap_or(true), Relaxed);
    WIDE.store(flag(v, "wide_scrollbars", false), Relaxed);
    MUTE.store(!flag(v, "notification_sound", true), Relaxed);
    COMPACT.store(v["compact"].as_bool().unwrap_or(false), Relaxed);
    QUIET.store(!v["notifications"].as_bool().unwrap_or(true), Relaxed);
    QUIET_FULL.store(flag(v, "quiet_full_screen", false), Relaxed);
    SIGN.store(SIGN_TIMES[sign_time_of(v)].1 as usize, Relaxed);
}

pub fn accent_of(v: &Value) -> usize {
    if v["accent"] == "custom" {
        return ACCENTS.len() + 1;
    }
    ACCENTS.iter().position(|a| v["accent"].as_str() == Some(a.0)).map_or(0, |i| i + 1)
}

/// How long the signs of the utilities stay: (word saved, milliseconds).
pub const SIGN_TIMES: [(&str, u32); 3] = [("short", 1000), ("normal", 2000), ("long", 4000)];

pub fn sign_time_of(v: &Value) -> usize {
    SIGN_TIMES.iter().position(|t| v["sign_time"].as_str() == Some(t.0)).unwrap_or(1)
}

/// The custom accent color, as 0xRRGGBB.
pub fn custom_of(v: &Value) -> u32 {
    v["accent_color"].as_str().and_then(parse_color).map_or(CUSTOM_ACCENT, |c| (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32)
}

/// What a theme takes from the file: a window made with another one is out of date.
pub fn look_of(v: &Value) -> (usize, u32, bool) {
    (accent_of(v), custom_of(v), flag(v, "black_dark", false))
}

pub fn look() -> (usize, u32, bool) {
    (ACCENT.load(Relaxed), CUSTOM.load(Relaxed), BLACK.load(Relaxed))
}

/// A color as it is, or made lighter or darker until it reads well on the theme's background and takes text on it.
pub fn readable(color: u32, dark: bool) -> u32 {
    // The backgrounds of `Theme::plain`, and the contrast that keeps the text on the accent at 4.5 too.
    let (back, to, least) = if dark { (0x202020, 0xFFFFFF, 6.) } else { (0xF3F3F3, 0, 4.5) };
    let light = |c: Argb| c.luminance() + 0.05;
    let c = (0..=20).map(|n| Argb::rgb(color).mix(Argb::rgb(to), n as f32 / 20.)).find(|c| {
        let (a, b) = (light(*c), light(Argb::rgb(back)));
        a.max(b) / a.min(b) >= least
    });
    c.map_or(to, |c| (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32)
}

/// An option that is on or off; anything else in the file is its default.
pub fn flag(v: &Value, key: &str, default: bool) -> bool {
    v[key].as_bool().unwrap_or(default)
}

pub fn text_size_of(v: &Value) -> usize {
    let n = v["text_size"].as_u64().unwrap_or(0) as usize;
    if TEXT_SIZES.contains(&n) { n } else { 0 }
}

/// The chosen text size as a factor, if it is not Windows'.
pub fn text_size() -> Option<f32> {
    let n = TEXT.load(Relaxed);
    (n > 0).then_some(n as f32 / 100.)
}

/// The chosen accent, if it is not Windows'.
pub fn accent(dark: bool) -> Option<u32> {
    let n = ACCENT.load(Relaxed).checked_sub(1)?;
    Some(match ACCENTS.get(n) {
        Some(a) if dark => a.2,
        Some(a) => a.1,
        None => readable(CUSTOM.load(Relaxed), dark),
    })
}

/// Animations are turned off for ToysRust, whatever Windows says.
pub fn still() -> bool {
    STILL.load(Relaxed)
}

pub fn compact() -> bool {
    COMPACT.load(Relaxed)
}

/// Scrollbars as wide as under the pointer.
pub fn wide_scrollbars() -> bool {
    WIDE.load(Relaxed)
}

/// Balloons make no sound.
pub fn mute() -> bool {
    MUTE.load(Relaxed)
}

/// No balloons from the tray icon.
pub fn quiet() -> bool {
    QUIET.load(Relaxed)
}

/// No balloons while a game, a film or a presentation has the screen.
pub fn quiet_full_screen() -> bool {
    QUIET_FULL.load(Relaxed)
}

/// Milliseconds a sign stays on the screen.
pub fn sign_time() -> u32 {
    match SIGN.load(Relaxed) {
        0 => SIGN_TIMES[1].1,
        ms => ms as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_bad_or_absent_text_size_is_windows_own() {
        for v in [json!({}), json!({"text_size": "150"}), json!({"text_size": 900}), json!({"text_size": -1})] {
            assert_eq!(text_size_of(&v), 0, "{v}");
        }
        assert_eq!(text_size_of(&json!({"text_size": 125})), 125);
    }

    #[test]
    fn scrollbars_are_thin_unless_asked() {
        for v in [json!({}), json!({"wide_scrollbars": "yes"}), json!({"wide_scrollbars": 1})] {
            assert!(!flag(&v, "wide_scrollbars", false), "{v}");
        }
        assert!(flag(&json!({"wide_scrollbars": true}), "wide_scrollbars", false));
    }

    #[test]
    fn notifications_sound_unless_asked() {
        for v in [json!({}), json!({"notification_sound": "no"}), json!({"notification_sound": 0})] {
            assert!(flag(&v, "notification_sound", true), "{v}");
        }
        assert!(!flag(&json!({"notification_sound": false}), "notification_sound", true));
    }
}
