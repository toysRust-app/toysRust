//! Color Picker formats. Output must match PowerToys' `ColorFormatHelper` byte for byte,
//! since users have custom format strings; `tests/color_oracle.rs` checks it against the C# original.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[allow(clippy::excessive_precision)] // constants copied digit by digit from PowerToys
impl Rgb {
    fn unit(self) -> (f64, f64, f64) {
        (self.0 as f64 / 255., self.1 as f64 / 255., self.2 as f64 / 255.)
    }
    fn min_max(self) -> (f64, f64) {
        let Rgb(r, g, b) = self;
        (r.min(g).min(b) as f64 / 255., r.max(g).max(b) as f64 / 255.)
    }
    /// System.Drawing.Color.GetHue: single precision on purpose.
    fn hue(self) -> f64 {
        let (r, g, b) = (self.0 as i32, self.1 as i32, self.2 as i32);
        let (min, max) = (r.min(g).min(b), r.max(g).max(b));
        if min == max {
            return 0.;
        }
        let delta = (max - min) as f32;
        let sector = if r == max {
            (g - b) as f32 / delta
        } else if g == max {
            (b - r) as f32 / delta + 2.
        } else {
            (r - g) as f32 / delta + 4.
        };
        let hue = sector * 60.;
        (if hue < 0. { hue + 360. } else { hue }) as f64
    }
    /// Cyan, magenta, yellow, black.
    fn cmyk(self) -> [f64; 4] {
        if self == Rgb(0, 0, 0) {
            return [0., 0., 0., 1.];
        }
        let (r, g, b) = self.unit();
        let k = 1. - r.max(g).max(b);
        [(1. - r - k) / (1. - k), (1. - g - k) / (1. - k), (1. - b - k) / (1. - k), k]
    }
    fn sat_hsb(self) -> f64 {
        let (min, max) = self.min_max();
        if max == 0. { 0. } else { (max - min) / max }
    }
    fn sat_intensity(self) -> (f64, f64) {
        if self == Rgb(0, 0, 0) {
            return (0., 0.);
        }
        let (r, g, b) = self.unit();
        let i = (r + g + b) / 3.;
        (1. - self.min_max().0 / i, i)
    }
    fn sat_lightness(self) -> (f64, f64) {
        let (min, max) = self.min_max();
        let l = (max + min) / 2.;
        let s = if l == 0. || min == max {
            0.
        } else if l <= 0.5 {
            (max - min) / (max + min)
        } else {
            (max - min) / (2. - (max + min))
        };
        (s, l)
    }
    fn natural_hue(self) -> String {
        let h = self.hue();
        let sector = ((h / 60.) as usize).min(5);
        format!("{}{}", ["R", "Y", "G", "C", "B", "M"][sector], ((h - sector as f64 * 60.) / 0.6).round_ties_even())
    }
    fn linear(self) -> (f64, f64, f64) {
        let f = |c: f64| if c > 0.04045 { ((c + 0.055) / 1.055).powf(2.4) } else { c / 12.92 };
        let (r, g, b) = self.unit();
        (f(r), f(g), f(b))
    }
    fn xyz(self) -> [f64; 3] {
        let (r, g, b) = self.linear();
        [
            r * 0.41239079926595948 + g * 0.35758433938387796 + b * 0.18048078840183429,
            r * 0.21263900587151036 + g * 0.71516867876775593 + b * 0.07219231536073372,
            r * 0.01933081871559185 + g * 0.11919477979462599 + b * 0.95053215224966058,
        ]
    }
    fn lab(self) -> [f64; 3] {
        let [x, y, z] = self.xyz();
        let delta = 6. / 29f64;
        let (m, t) = ((1. / 3.) * delta.powf(-2.), delta.powf(3.));
        let f = |v: f64| if v > t { v.powf(1. / 3.) } else { v * m + 16. / 116. };
        let (fx, fy, fz) = (f(x / 0.9504559270516717), f(y), f(z / 1.0890577507598784));
        [116. * fy - 16., 500. * (fx - fy), 200. * (fy - fz)]
    }
    fn oklab(self) -> [f64; 3] {
        let (r, g, b) = self.linear();
        let l = (0.41222147079999993 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034981999999 * r + 0.6806995450999999 * g + 0.1073969566 * b).cbrt();
        let s = (0.08830246189999998 * r + 0.2817188376 * g + 0.6299787005000002 * b).cbrt();
        [
            0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
        ]
    }
    /// Chroma and hue of Oklch.
    fn oklch(self) -> (f64, f64) {
        let [_, a, b] = self.oklab();
        let chroma = (a * a + b * b).sqrt();
        let hue = if round_to(chroma, 3) == 0. { 0. } else { (b.atan2(a) * 180. / std::f64::consts::PI + 360.) % 360. };
        (chroma, hue)
    }
}

/// .NET `Math.Round(v, digits)`: banker's rounding after scaling.
fn round_to(v: f64, digits: i32) -> f64 {
    let p = 10f64.powi(digits);
    (v * p).round_ties_even() / p
}

fn byte(v: u8, spec: char) -> String {
    let two_decimals = || {
        let s = format!("{:.2}", v as f64 / 255.);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    match spec {
        'h' => format!("{:x}", v / 16),
        'H' => format!("{:X}", v / 16),
        'x' => format!("{v:02x}"),
        'X' => format!("{v:02X}"),
        'f' => two_decimals(),
        'F' => two_decimals().trim_start_matches('0').to_string(),
        _ => v.to_string(),
    }
}

/// Value of one `%Xx` parameter, or None if the name is unknown.
fn param(c: Rgb, name: &str, spec: Option<char>) -> Option<String> {
    let pct = |v: f64| (v * 100.).round_ties_even().to_string();
    let dec = |v: f64| round_to(v, 2).to_string();
    let lab = |v: f64| match spec {
        // `+ 0.0` turns -0 into 0
        Some('i') => (v.round_ties_even() + 0.0).to_string(),
        _ => round_to(v, 2).to_string(),
    };
    let xyz = |i: usize| round_to(c.xyz()[i] * 100., 4).to_string();
    let b = |v| byte(v, spec.unwrap_or('b'));
    Some(match name {
        "Re" => b(c.0),
        "Gr" => b(c.1),
        "Bl" => b(c.2),
        "Al" => b(255),
        "Cy" => pct(c.cmyk()[0]),
        "Ma" => pct(c.cmyk()[1]),
        "Ye" => pct(c.cmyk()[2]),
        "Bk" => pct(c.cmyk()[3]),
        "Hu" => c.hue().round_ties_even().to_string(),
        "Hn" => c.natural_hue(),
        "Sb" => pct(c.sat_hsb()),
        "Si" => pct(c.sat_intensity().0),
        "Sl" => pct(c.sat_lightness().0),
        "Va" | "Br" => pct(c.min_max().1),
        "In" => pct(c.sat_intensity().1),
        "Ll" => pct(c.sat_lightness().1),
        "Wh" => pct(c.min_max().0),
        "Bn" => pct(1. - c.min_max().1),
        "Lc" => lab(c.lab()[0]),
        "Ca" => lab(c.lab()[1]),
        "Cb" => lab(c.lab()[2]),
        "Lo" => dec(c.oklab()[0]),
        "Oa" => dec(c.oklab()[1]),
        "Ob" => dec(c.oklab()[2]),
        "Oc" => dec(c.oklch().0),
        "Oh" => dec(c.oklch().1),
        "Xv" => xyz(0),
        "Yv" => xyz(1),
        "Zv" => xyz(2),
        "Dr" => (c.0 as u32 * 65536 + c.1 as u32 * 256 + c.2 as u32).to_string(),
        "Dv" => (c.0 as u32 + c.1 as u32 * 256 + c.2 as u32 * 65536).to_string(),
        _ => return None,
    })
}

/// Expands `%Xx` / `%Xxf` parameters in a PowerToys color format string.
pub fn format(c: Rgb, fmt: &str) -> String {
    let src: Vec<char> = fmt.chars().collect();
    let (mut out, mut i) = (String::new(), 0);
    while i < src.len() {
        if src[i] == '%' && i + 2 < src.len() {
            let name: String = src[i + 1..i + 3].iter().collect();
            let spec = src.get(i + 3).copied().filter(|s| "bhHxXfFpis".contains(*s));
            if let Some(v) = param(c, &name, spec) {
                out += &v;
                i += 3 + spec.is_some() as usize;
                // Original quirk: after an empty expansion (0 as `F`) the next char is taken literally.
                if v.is_empty() && i < src.len() {
                    out.push(src[i]);
                    i += 1;
                }
                continue;
            }
        }
        out.push(src[i]);
        i += 1;
    }
    out
}

pub fn default_format(name: &str) -> Option<&'static str> {
    Some(match name {
        "HEX" => "%Rex%Grx%Blx",
        "RGB" => "rgb(%Re, %Gr, %Bl)",
        "HSL" => "hsl(%Hu, %Sl%, %Ll%)",
        "HSV" => "hsv(%Hu, %Sb%, %Va%)",
        "CMYK" => "cmyk(%Cy%, %Ma%, %Ye%, %Bk%)",
        "HSB" => "hsb(%Hu, %Sb%, %Br%)",
        "HSI" => "hsi(%Hu, %Si%, %In%)",
        "HWB" => "hwb(%Hu, %Wh%, %Bn%)",
        "NCol" => "%Hn, %Wh%, %Bn%",
        "CIEXYZ" => "XYZ(%Xv, %Yv, %Zv)",
        "CIELAB" => "CIELab(%Lc, %Ca, %Cb)",
        "Oklab" => "oklab(%Lo, %Oa, %Ob)",
        "Oklch" => "oklch(%Lo, %Oc, %Oh)",
        "VEC4" => "(%Reff, %Grff, %Blff, 1f)",
        "Decimal" => "%Dv",
        "HEX Int" => "0xFF%ReX%GrX%BlX",
        _ => return None,
    })
}

/// The formats PowerToys lists, in its order; the first three are shown by default.
pub const NAMES: [&str; 16] = ["HEX", "RGB", "HSL", "HSV", "CMYK", "HSB", "HSI", "HWB", "NCol", "CIEXYZ", "CIELAB", "Oklab", "Oklch", "VEC4", "Decimal", "HEX Int"];

/// `format`, plus `%Na` for the name of the color, given its English and Spanish names.
pub fn format_named(c: Rgb, fmt: &str, named: impl Fn(&'static str, &'static str) -> &'static str) -> String {
    let text = format(c, fmt);
    if text.contains("%Na") { text.replace("%Na", named(name(c).0, name(c).1)) } else { text }
}

impl Rgb {
    /// Hue in degrees, saturation and value.
    pub fn hsv(self) -> (f64, f64, f64) {
        (self.hue(), self.sat_hsb(), self.min_max().1)
    }
    /// As PowerToys' `HSVColor`, which truncates.
    pub fn from_hsv(h: f64, s: f64, v: f64) -> Rgb {
        if !(0. ..=360.).contains(&h) || !(0. ..=1.).contains(&s) || !(0. ..=1.).contains(&v) {
            return Rgb(0, 0, 0);
        }
        let c = v * s;
        let x = c * (1. - ((h / 60.) % 2. - 1.).abs());
        let m = v - c;
        let (r, g, b) = [(c, x, 0.), (x, c, 0.), (0., c, x), (0., x, c), (x, 0., c), (c, 0., x)][((h / 60.) as usize).min(5)];
        Rgb(((r + m) * 255.) as u8, ((g + m) * 255.) as u8, ((b + m) * 255.) as u8)
    }
    /// The four similar colors of the editor, from the lightest to the darkest.
    pub fn variations(self) -> [Rgb; 4] {
        let (h, s, v) = self.hsv();
        // Near the ends of the value range the hue moves too, or the shades would be the same.
        let up = if 1. - v < 0.15 { 1. } else { 0. };
        let down = if v - 0.3 < 0. { 1. } else { 0. };
        [
            Rgb::from_hsv((h + up * 8.).min(360.), s, (v + 0.3).min(1.)),
            Rgb::from_hsv((h + up * 4.).min(360.), s, (v + 0.15).min(1.)),
            Rgb::from_hsv((h - down * 4.).max(0.), s, (v - 0.2).max(0.)),
            Rgb::from_hsv((h - down * 8.).max(0.), s, (v - 0.3).max(0.)),
        ]
    }
}

/// PowerToys' name for a color (`ColorNameHelper`), in English and Spanish.
pub fn name(c: Rgb) -> (&'static str, &'static str) {
    const NAMES: [(&str, &str); 43] = [
        ("White", "Blanco"), ("Black", "Negro"), ("Light gray", "Gris claro"), ("Gray", "Gris"), ("Dark gray", "Gris oscuro"), ("Coral", "Coral"), ("Rose", "Rosa palo"),
        ("Light orange", "Naranja claro"), ("Tan", "Canela"), ("Light yellow", "Amarillo claro"), ("Light green", "Verde claro"), ("Lime", "Lima"), ("Aqua", "Agua"),
        ("Sky blue", "Azul cielo"), ("Light turquoise", "Turquesa claro"), ("Pale blue", "Azul pálido"), ("Light blue", "Azul claro"), ("Ice blue", "Azul hielo"),
        ("Periwinkle", "Bígaro"), ("Lavender", "Lavanda"), ("Pink", "Rosa"), ("Red", "Rojo"), ("Orange", "Naranja"), ("Brown", "Marrón"), ("Gold", "Oro"), ("Yellow", "Amarillo"),
        ("Olive green", "Verde oliva"), ("Green", "Verde"), ("Bright green", "Verde brillante"), ("Teal", "Verde azulado"), ("Turquoise", "Turquesa"), ("Blue", "Azul"),
        ("Blue gray", "Gris azulado"), ("Indigo", "Índigo"), ("Purple", "Morado"), ("Dark red", "Rojo oscuro"), ("Dark yellow", "Amarillo oscuro"), ("Dark green", "Verde oscuro"),
        ("Dark teal", "Verde azulado oscuro"), ("Dark blue", "Azul oscuro"), ("Dark purple", "Morado oscuro"), ("Plum", "Ciruela"), ("", ""),
    ];
    // Upper hue of each of the 23 families, by how saturated the color is.
    const HUES: [[u16; 23]; 5] = [
        [8, 0, 0, 44, 0, 0, 0, 63, 0, 0, 122, 0, 134, 0, 0, 0, 0, 166, 176, 241, 0, 256, 0],
        [0, 10, 0, 32, 46, 0, 0, 0, 61, 0, 106, 0, 136, 144, 0, 0, 0, 158, 166, 241, 0, 0, 256],
        [0, 8, 0, 0, 39, 46, 0, 0, 0, 71, 120, 0, 131, 144, 0, 0, 163, 0, 177, 211, 249, 0, 256],
        [0, 11, 26, 0, 0, 38, 45, 0, 0, 56, 100, 121, 129, 0, 140, 0, 180, 0, 0, 224, 241, 0, 256],
        [0, 13, 27, 0, 0, 36, 45, 0, 0, 59, 118, 0, 127, 136, 142, 0, 185, 0, 0, 216, 239, 0, 256],
    ];
    const LOW: [u16; 23] = [130, 100, 115, 100, 100, 100, 110, 75, 100, 90, 100, 100, 100, 100, 80, 100, 100, 100, 100, 100, 100, 100, 100];
    const HIGH: [u16; 23] = [170, 170, 170, 155, 170, 170, 170, 170, 170, 115, 170, 170, 170, 170, 170, 170, 170, 170, 150, 150, 170, 140, 165];
    const LIGHT: [usize; 23] = [5, 6, 7, 8, 8, 9, 9, 8, 10, 11, 10, 10, 12, 13, 14, 15, 16, 17, 18, 19, 20, 8, 6];
    const MID: [usize; 23] = [5, 21, 22, 23, 8, 24, 25, 26, 26, 27, 27, 28, 29, 12, 30, 15, 31, 32, 33, 34, 20, 23, 21];
    const DARK: [usize; 23] = [23, 35, 23, 23, 23, 36, 36, 23, 37, 37, 37, 37, 38, 38, 38, 39, 39, 32, 33, 40, 41, 23, 35];
    let (s, l) = c.sat_lightness();
    let (hue, sat, lum) = (c.hue() / 360. * 255., s * 255., l * 255.);
    if lum > 240. {
        return NAMES[0];
    }
    if lum < 20. {
        return NAMES[1];
    }
    if sat <= 20. {
        return NAMES[if lum > 170. { 2 } else if lum > 100. { 3 } else { 4 }];
    }
    let level = [75., 115., 150., 240.].iter().filter(|&&top| sat > top).count();
    let Some(i) = HUES[level].iter().position(|&h| hue < h as f64) else { return NAMES[42] };
    let table = if lum > HIGH[i] as f64 { &LIGHT } else if lum < LOW[i] as f64 { &DARK } else { &MID };
    NAMES[table[i]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_variations_and_the_name_parameter() {
        for (c, want) in [(Rgb(255, 0, 0), "Red"), (Rgb(0, 0, 255), "Blue"), (Rgb(255, 255, 255), "White"), (Rgb(10, 10, 10), "Black"), (Rgb(128, 128, 128), "Gray"), (Rgb(0, 255, 0), "Green"), (Rgb(0, 128, 0), "Dark green"), (Rgb(100, 0, 0), "Dark red"), (Rgb(255, 165, 0), "Gold")] {
            assert_eq!(name(c).0, want, "{c:?}");
        }
        assert_eq!(format_named(Rgb(255, 0, 0), "%Na #%Rex", |en, _| en), "Red #ff");
        for c in [Rgb(0, 0, 0), Rgb(255, 255, 255), Rgb(12, 200, 99), Rgb(255, 0, 1)] {
            let (h, s, v) = c.hsv();
            let back = Rgb::from_hsv(h, s, v);
            assert!(back.0.abs_diff(c.0) <= 1 && back.1.abs_diff(c.1) <= 1 && back.2.abs_diff(c.2) <= 1, "{c:?} {back:?}");
        }
        assert_eq!(Rgb(128, 0, 0).variations(), [Rgb(204, 0, 0), Rgb(166, 0, 0), Rgb(77, 0, 0), Rgb(51, 0, 0)]);
    }
}
