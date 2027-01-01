//! Screen Ruler without Win32: where the edges around a point are, units, texts and what to draw.
//! `tests/ruler_oracle.rs` compares edges and texts with what PowerToys' own code answers.
use crate::{logic::RectF, zones::Rect};

/// How much a pixel may differ from the starting one and still belong to the same surface.
#[derive(Clone, Copy)]
pub struct Tolerance {
    pub value: u8,
    /// Compare each color channel on its own instead of the sum of the differences.
    pub per_channel: bool,
}

impl Tolerance {
    fn close(self, a: u32, b: u32) -> bool {
        let diff = a.to_le_bytes().into_iter().zip(b.to_le_bytes()).map(|(a, b)| a.abs_diff(b));
        if self.per_channel { diff.max() <= Some(self.value) } else { diff.map(u32::from).sum::<u32>() <= self.value as u32 }
    }
}

/// Extends from `(x, y)` in the four directions while pixels look alike. The result includes its last
/// pixels. Only the row and the column of the point are read.
pub fn edges((w, h): (i32, i32), (x, y): (i32, i32), t: Tolerance, pixel: impl Fn(i32, i32) -> u32) -> Rect {
    let (x, y) = start((w, h), (x, y));
    let first = pixel(x, y);
    let run = |dx: i32, dy: i32, limit: i32| (1..=limit).take_while(|i| t.close(first, pixel(x + dx * i, y + dy * i))).count() as i32;
    Rect::new(x - run(-1, 0, x), y - run(0, -1, y), x + run(1, 0, w - 1 - x), y + run(0, 1, h - 1 - y))
}
/// The point that `edges` really starts from: as in PowerToys, never one of the outermost pixels.
pub fn start((w, h): (i32, i32), (x, y): (i32, i32)) -> (i32, i32) {
    (x.min(w - 2).max(1), y.min(h - 2).max(1))
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Unit {
    Pixel,
    Inch,
    Centimetre,
    Millimetre,
    Dip,
}

impl Unit {
    /// `UnitsOfMeasure` in the settings.
    pub fn from_index(i: i32) -> Self {
        [Self::Pixel, Self::Inch, Self::Centimetre, Self::Millimetre, Self::Dip].get(i as usize).copied().unwrap_or(Self::Pixel)
    }
    fn name(self) -> &'static str {
        ["px", "in", "cm", "mm", "DIP"][self as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Density {
    /// Real size of a pixel according to the screen, if it tells.
    pub mm: Option<f32>,
    pub dpi: f32,
}

impl Density {
    pub fn convert(self, px: f32, unit: Unit) -> f32 {
        match (unit, self.mm) {
            (Unit::Pixel, _) => px,
            (Unit::Dip, _) => px * 96. / self.dpi,
            (Unit::Inch, Some(mm)) => px * mm / 25.4,
            (Unit::Centimetre, Some(mm)) => px * mm / 10.,
            (Unit::Millimetre, Some(mm)) => px * mm,
            (Unit::Inch, None) => px / 96.,
            (Unit::Centimetre, None) => px / 96. * 2.54,
            (Unit::Millimetre, None) => px / 96. * 25.4,
        }
    }
}

/// `%.{digits}g` of C.
fn general(v: f32, digits: usize) -> String {
    let v = f64::from(v);
    let trim = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    let scientific = format!("{v:.*e}", digits - 1);
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let e: i32 = exponent.parse().unwrap();
    if (-4..digits as i32).contains(&e) {
        trim(&format!("{v:.*}", (digits as i32 - 1 - e) as usize))
    } else {
        format!("{}e{}{:02}", trim(mantissa), if e < 0 { '-' } else { '+' }, e.abs())
    }
}

/// What a tool measures, which is also what it draws.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool {
    Bounds,
    Cross,
    Horizontal,
    Vertical,
}

impl Tool {
    fn text(self, rect: &Rect, d: Density, unit: Unit, digits: usize) -> String {
        let one = |size: i32| general(d.convert((size + 1) as f32, unit), digits);
        match self {
            Self::Horizontal => one(rect.width()),
            Self::Vertical => one(rect.height()),
            Self::Bounds | Self::Cross => format!("{} × {}", one(rect.width()), one(rect.height())),
        }
    }
    /// Shown next to the measurement: always pixels, and the chosen unit.
    pub fn label(self, rect: &Rect, d: Density, unit: Unit) -> String {
        let px = format!("{} px", self.text(rect, d, Unit::Pixel, 4));
        if unit == Unit::Pixel {
            return px;
        }
        let gap = if matches!(self, Self::Bounds | Self::Cross) { '\n' } else { ' ' };
        format!("{px}{gap}({} {})", self.text(rect, d, unit, 4), unit.name())
    }
    /// Copied to the clipboard: only the chosen unit, and pixels without their name.
    pub fn plain(self, rect: &Rect, d: Density, unit: Unit) -> String {
        let text = self.text(rect, d, unit, 6);
        if unit == Unit::Pixel { text } else { format!("{text} {}", unit.name()) }
    }
    /// Lines to draw, one pixel thick, for something measured from `(x, y)`.
    pub fn lines(self, r: &Rect, (x, y): (i32, i32), feet: bool) -> Vec<RectF> {
        let line = |x: i32, y: i32, w: i32, h: i32| RectF { x: x as f32, y: y as f32, w: w as f32, h: h as f32 };
        let (w, h) = (r.width() + 1, r.height() + 1);
        if self == Self::Bounds {
            return vec![line(r.left, r.top, w, 1), line(r.left, r.bottom, w, 1), line(r.left, r.top, 1, h), line(r.right, r.top, 1, h)];
        }
        let mut all = vec![];
        if self != Self::Vertical {
            all.push(line(r.left, y, w, 1));
            if feet {
                all.extend([line(r.left, y - 2, 1, 5), line(r.right, y - 2, 1, 5)]);
            }
        }
        if self != Self::Horizontal {
            all.push(line(x, r.top, 1, h));
            if feet {
                all.extend([line(x - 2, r.top, 5, 1), line(x - 2, r.bottom, 5, 1)]);
            }
        }
        all
    }
}

/// Box for a text of size `text` whose lines are `line` tall. Centered on `at` or, when the size of the
/// screen is given, moved from there towards the middle of the screen so it stays visible.
pub fn label_box(text: (f32, f32), line: f32, at: (f32, f32), screen: Option<(i32, i32)>, scale: f32) -> RectF {
    let (w, h) = (text.0 + line, text.1 + line * 0.5);
    let (mut x, mut y) = (at.0 - w / 2., at.1 - h / 2.);
    if let Some((sw, sh)) = screen {
        let gap = 5. * scale;
        let away = |at: f32, half: i32, by: f32| if (at as i32) < half { by } else { -by };
        x += away(at.0, sw / 2, w / 2. + gap);
        y += away(at.1, sh / 2, h / 2. + gap);
    }
    RectF { x, y, w, h }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases of PowerToys' own MeasurementLogicTests.
    #[test]
    fn units() {
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-4, "{a} {b}");
        for (dpi, dip) in [(96., 150.), (120., 120.), (144., 100.), (192., 75.)] {
            let d = Density { mm: None, dpi };
            near(d.convert(150., Unit::Pixel), 150.);
            near(d.convert(150., Unit::Dip), dip);
        }
        for (px, d) in [(96., Density { mm: None, dpi: 96. }), (100., Density { mm: Some(0.254), dpi: 192. })] {
            near(d.convert(px, Unit::Inch), 1.);
            near(d.convert(px, Unit::Centimetre), 2.54);
            near(d.convert(px, Unit::Millimetre), 25.4);
        }
        use Unit::*;
        assert_eq!([0, 1, 2, 3, 4, 5, -1].map(Unit::from_index), [Pixel, Inch, Centimetre, Millimetre, Dip, Pixel, Pixel]);
    }

    #[test]
    fn lines_cover_exactly_the_measured_pixels() {
        let r = Rect::new(20, 100, 24, 104);
        let at = |l: &RectF| (l.x as i32, l.y as i32, l.w as i32, l.h as i32);
        let lines = |t: Tool, feet| t.lines(&r, (22, 101), feet).iter().map(at).collect::<Vec<_>>();
        assert_eq!(lines(Tool::Horizontal, false), [(20, 101, 5, 1)]);
        assert_eq!(lines(Tool::Vertical, true), [(22, 100, 1, 5), (20, 100, 5, 1), (20, 104, 5, 1)]);
        assert_eq!(lines(Tool::Cross, true).len(), 6);
        assert_eq!(lines(Tool::Bounds, true), [(20, 100, 5, 1), (20, 104, 5, 1), (20, 100, 1, 5), (24, 100, 1, 5)]);
    }

    #[test]
    fn labels_point_to_the_middle_of_the_screen() {
        let b = |at| label_box((60., 20.), 20., at, Some((1000, 800)), 1.);
        assert_eq!(b((100., 100.)), RectF { x: 105., y: 105., w: 80., h: 30. });
        assert_eq!(b((900., 700.)), RectF { x: 815., y: 665., w: 80., h: 30. });
        assert_eq!(label_box((60., 20.), 20., (900., 700.), None, 1.), RectF { x: 860., y: 685., w: 80., h: 30. });
    }
}
