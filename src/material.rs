//! The material behind ToysRust's windows and flyouts: which one counts now, and the colors of the
//! adjustable glass.
use crate::settings::Argb;
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    /// Mica for windows and acrylic for flyouts, as PowerToys. For flyouts, the same as windows.
    #[default]
    Default,
    Solid,
    Mica,
    MicaAlt,
    Acrylic,
    Glass,
}

/// The words they are saved as, in the order they are offered.
pub const KINDS: [(&str, Kind); 6] = [("default", Kind::Default), ("none", Kind::Solid), ("mica", Kind::Mica), ("mica_alt", Kind::MicaAlt), ("acrylic", Kind::Acrylic), ("glass", Kind::Glass)];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Glass {
    /// Extra blur over Windows' own, 0 to 100.
    pub frost: u8,
    pub tint: u32,
    /// How much of the tint goes into the theme's background, 0 to 100.
    pub strength: u8,
    /// 0 to 200; 100 leaves colors as they are.
    pub saturation: u8,
    /// Of the color over the blur, 0 to 100.
    pub opacity: u8,
    /// Raises the opacity until texts are readable over anything: for the materials that have no such setting.
    pub readable: bool,
}

impl Default for Glass {
    fn default() -> Self {
        Self { frost: 40, tint: 0x3A6EA5, strength: 15, saturation: 125, opacity: 70, readable: false }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Choice {
    pub window: Kind,
    pub flyout: Kind,
    pub solid_maximized: bool,
    pub glass: Glass,
}

impl Choice {
    pub fn read(v: &Value) -> Self {
        let kind = |key: &str| KINDS.iter().find(|k| v[key].as_str() == Some(k.0)).map_or(Kind::Default, |k| k.1);
        let d = Glass::default();
        let number = |key: &str, default: u8, max: u64| v[key].as_u64().map_or(default, |n| n.min(max) as u8);
        let tint = v["glass_tint"].as_str().and_then(|s| u32::from_str_radix(s.strip_prefix('#')?, 16).ok()).unwrap_or(d.tint) & 0xFFFFFF;
        Self {
            window: kind("material"),
            flyout: kind("flyout_material"),
            solid_maximized: v["solid_maximized"].as_bool().unwrap_or(false),
            glass: Glass { frost: number("glass_frost", d.frost, 100), tint, strength: number("glass_strength", d.strength, 100), saturation: number("glass_saturation", d.saturation, 200), opacity: number("glass_opacity", d.opacity, 100), ..d },
        }
    }

    /// What was chosen for a window or a flyout, with "Default" resolved.
    pub fn kind(&self, flyout: bool) -> Kind {
        let chosen = match (flyout, self.flyout) {
            (true, Kind::Default) => self.window,
            (true, k) => k,
            _ => self.window,
        };
        match chosen {
            Kind::Default if flyout => Kind::Acrylic,
            Kind::Default => Kind::Mica,
            k => k,
        }
    }

    /// What to show now. `plain` is whatever forces a solid background: high contrast, transparency
    /// effects off or battery saver.
    pub fn now(&self, flyout: bool, maximized: bool, plain: bool) -> Kind {
        if plain || !flyout && maximized && self.solid_maximized { Kind::Solid } else { self.kind(flyout) }
    }
}

/// The glass to draw ourselves for a material, if it is one of ours. Besides Glass, that is any in a
/// flyout: Windows only draws its own behind framed windows that are active.
pub fn layer(kind: Kind, flyout: bool, user: Glass) -> Option<Glass> {
    let preset = |opacity| Glass { frost: 100, strength: 0, saturation: 125, opacity, readable: true, ..user };
    match kind {
        Kind::Glass => Some(user),
        Kind::Acrylic if flyout => Some(preset(60)),
        Kind::MicaAlt if flyout => Some(preset(80)),
        Kind::Mica if flyout => Some(preset(90)),
        _ => None,
    }
}

/// Whether Windows has the materials: from Windows 11 22H2.
pub fn supported() -> bool {
    !(1..22621).contains(&crate::win::build())
}

/// Whether Windows cannot do or asks for no transparency: the switch in Personalization, or battery saver.
pub fn system_plain() -> bool {
    use windows::{Win32::System::{Power::*, Registry::*}, core::w};
    let (mut v, mut n) = (1u32, 4u32);
    let _ = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"), w!("EnableTransparency"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut n)) };
    let mut power = SYSTEM_POWER_STATUS::default();
    let saver = unsafe { GetSystemPowerStatus(&mut power) }.is_ok() && power.SystemStatusFlag == 1;
    v == 0 || saver || !supported()
}

/// An ink, maybe translucent, as it looks over an opaque color.
pub fn over(ink: Argb, back: Argb) -> Argb {
    back.mix(ink.solid(), ink.a as f32 / 255.)
}

/// WCAG contrast ratio of an ink over an opaque background.
pub fn ratio(ink: Argb, back: Argb) -> f32 {
    let (a, b) = (over(ink, back).luminance() + 0.05, back.luminance() + 0.05);
    a.max(b) / a.min(b)
}

/// Secondary and placeholder texts are stronger over glass, so that it can stay see-through.
pub fn glass_inks(dark: bool) -> (Argb, Argb) {
    let tone = |a, v| Argb { a, r: v, g: v, b: v };
    if dark { (tone(0xE8, 0xFF), tone(0xB0, 0xFF)) } else { (tone(0xD8, 0), tone(0xB0, 0)) }
}

/// The color over the blur, and the opacity (0 to 100) from which texts on a card keep 4.5:1
/// even with the worst thing behind: white for a dark theme, black for a light one.
pub fn glass_back(g: Glass, dark: bool, back: Argb, card: Argb) -> (Argb, u8) {
    let ink2 = glass_inks(dark).0;
    let worst = Argb::rgb(if dark { 0xFFFFFF } else { 0 });
    let readable = |color: Argb| ratio(ink2, color) >= 4.5 && ratio(ink2, over(card, color)) >= 4.5;
    // A strong tint of the wrong brightness is toned down, so that the glass can stay see-through.
    let base = (0..=g.strength).rev().map(|s| back.mix(Argb::rgb(g.tint), s as f32 / 100.)).find(|c| readable(worst.mix(*c, 0.85))).unwrap_or(back);
    let floor = (0..=100u8).find(|a| readable(worst.mix(base, *a as f32 / 100.))).unwrap_or(100);
    let opacity = if g.readable { g.opacity.max(floor) } else { g.opacity };
    (base.alpha(opacity as f32 / 100.), floor)
}

/// A picture of a surface of this material over a colorful desktop, as opaque ARGB.
pub fn preview(kind: Kind, g: Glass, dark: bool, back: Argb, card: Argb, (w, h): (usize, usize)) -> Vec<u32> {
    // The desktop: diagonal bands of color.
    const BANDS: [u32; 5] = [0xE8453C, 0xF2B134, 0x2FA866, 0x2D7FF9, 0x8E4EC6];
    let desktop: Vec<Argb> = (0..w * h).map(|i| Argb::rgb(BANDS[((i % w + i / w) * 2 * BANDS.len() / (w + h)) % BANDS.len()])).collect();
    // (blur radius, saturation, color over it)
    let (radius, saturation, color) = match kind {
        Kind::Glass => (w / 40 + w * g.frost as usize / 1200, g.saturation as f32 / 100., glass_back(g, dark, back, card).0),
        Kind::Acrylic => (w / 16, 1.25, back.alpha(0.6)),
        // Mica only takes the hue of the wallpaper, very blurred.
        Kind::Mica => (w / 4, 1., back.alpha(0.92)),
        Kind::MicaAlt => (w / 4, 1., back.alpha(0.84)),
        Kind::Solid | Kind::Default => (0, 1., back.solid()),
    };
    let mut behind = desktop.clone();
    box_blur(&mut behind, w, h, radius);
    let (mx, my) = (w / 10, h / 8);
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let c = if x < mx || x >= w - mx || y < my || y >= h - my {
                desktop[i]
            } else {
                let p = behind[i];
                let gray = 0.2126 * p.r as f32 + 0.7152 * p.g as f32 + 0.0722 * p.b as f32;
                let f = |v: u8| (gray + (v as f32 - gray) * saturation).clamp(0., 255.) as u8;
                over(color, Argb { a: 255, r: f(p.r), g: f(p.g), b: f(p.b) })
            };
            0xFF00_0000 | (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
        })
        .collect()
}

/// Averages each pixel with those up to `r` away, across and then down; twice, for softer edges.
fn box_blur(p: &mut [Argb], w: usize, h: usize, r: usize) {
    if r == 0 {
        return;
    }
    for (count, len, step, line) in [(h, w, 1, w), (w, h, w, 1), (h, w, 1, w), (w, h, w, 1)] {
        for n in 0..count {
            let src: Vec<Argb> = (0..len).map(|i| p[n * line + i * step]).collect();
            for i in 0..len {
                let part = &src[i.saturating_sub(r)..(i + r + 1).min(len)];
                let avg = |f: fn(&Argb) -> u8| (part.iter().map(|c| f(c) as usize).sum::<usize>() / part.len()) as u8;
                p[n * line + i * step] = Argb { a: 255, r: avg(|c| c.r), g: avg(|c| c.g), b: avg(|c| c.b) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::Theme;
    use serde_json::json;

    #[test]
    fn choices_are_read_and_resolved() {
        let d = Choice::read(&json!({}));
        assert_eq!((d.kind(false), d.kind(true), d.glass), (Kind::Mica, Kind::Acrylic, Glass::default()));
        let c = Choice::read(&json!({"material": "glass", "solid_maximized": true, "glass_tint": "#FF8000", "glass_opacity": 900, "glass_saturation": 180}));
        assert_eq!((c.kind(false), c.kind(true), c.glass.tint, c.glass.opacity, c.glass.saturation), (Kind::Glass, Kind::Glass, 0xFF8000, 100, 180));
        assert_eq!(Choice::read(&json!({"material": "mica", "flyout_material": "none"})).kind(true), Kind::Solid);
        assert_eq!((c.now(false, true, false), c.now(true, true, false), c.now(true, false, true)), (Kind::Solid, Kind::Glass, Kind::Solid));
        assert_eq!(c.now(false, false, false), Kind::Glass);
        assert_eq!((layer(Kind::Acrylic, false, c.glass), layer(Kind::Acrylic, true, c.glass).map(|g| g.opacity), layer(Kind::Solid, true, c.glass)), (None, Some(60), None));
    }

    #[test]
    fn glass_stays_readable_over_anything() {
        for dark in [true, false] {
            let t = Theme::plain(dark, Argb::rgb(0x4CC2FF));
            for tint in [0, 0xFFFFFF, 0xFF0000, 0xFFFF00, 0x0000FF, 0x808080] {
                for strength in [0, 50, 100] {
                    let g = Glass { tint, strength, opacity: 0, readable: true, ..Glass::default() };
                    let (c, floor) = glass_back(g, dark, t.back, t.card);
                    assert!(floor < 90, "still see-through: {floor} {tint:06x} {strength}");
                    for behind in [0, 0xFFFFFF] {
                        let seen = over(c, Argb::rgb(behind));
                        // The floor is in whole percents and alpha in bytes.
                        assert!(ratio(t.ink, over(t.card, seen)) > 4.5 && ratio(glass_inks(dark).0, over(t.card, seen)) > 4.4, "{dark} {tint:06x} {strength}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_chosen_opacity_is_kept() {
        let t = Theme::plain(true, Argb::rgb(0x4CC2FF));
        for (opacity, alpha) in [(0, 0), (20, 51), (100, 255)] {
            let user = Choice::read(&json!({"glass_opacity": opacity})).glass;
            assert_eq!(glass_back(layer(Kind::Glass, true, user).unwrap(), true, t.back, t.card).0.a, alpha);
        }
        // Acrylic has no setting, so it stays readable.
        let acrylic = layer(Kind::Acrylic, true, Glass::default()).unwrap();
        let (c, floor) = glass_back(acrylic, true, t.back, t.card);
        assert!(floor > 60 && c.a >= t.back.alpha(floor as f32 / 100.).a);
    }

    #[test]
    fn the_preview_shows_the_desktop_around_and_through() {
        let t = Theme::plain(true, Argb::rgb(0x4CC2FF));
        let shot = |k| preview(k, Glass::default(), true, t.back, t.card, (120, 60));
        let (solid, glass) = (shot(Kind::Solid), shot(Kind::Glass));
        assert_eq!(solid[0], glass[0]);
        assert_eq!(solid[30 * 120 + 60], 0xFF202020);
        assert_ne!(glass[30 * 120 + 60], 0xFF202020);
    }
}
