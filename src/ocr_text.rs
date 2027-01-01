//! Turns what the OCR engine recognised into text, and decides the size of the image it gets.
use std::sync::OnceLock;
use windows::{Win32::System::LibraryLoader::*, core::*};

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
impl Area {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
    fn right(&self) -> f64 {
        self.x + self.w
    }
    fn bottom(&self) -> f64 {
        self.y + self.h
    }
    fn union(self, o: Self) -> Self {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Self { x, y, w: self.right().max(o.right()) - x, h: self.bottom().max(o.bottom()) - y }
    }
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }
}

pub struct Line {
    pub text: String,
    pub words: Vec<(String, Area)>,
}
impl Line {
    fn area(&self) -> Area {
        self.words.iter().map(|w| w.1).reduce(Area::union).unwrap_or_default()
    }
}

/// The language of the text: its tag, and whether it is written from right to left.
#[derive(Clone, Copy)]
pub struct Script<'a> {
    pub tag: &'a str,
    pub rtl: bool,
}
impl Script<'_> {
    fn uses_spaces(&self) -> bool {
        !self.tag.get(..2).is_some_and(|t| t.eq_ignore_ascii_case("zh") || t.eq_ignore_ascii_case("ja"))
    }
    fn text(&self, line: &Line) -> String {
        if self.uses_spaces() { line.text.clone() } else { join_words(line.words.iter().map(|w| w.0.as_str())) }
    }
}

pub fn document(lines: &[Line], s: Script) -> String {
    let line = |l| {
        let text = s.text(l);
        if s.rtl { text.split(' ').filter(|w| !w.is_empty()).rev().collect::<Vec<_>>().join(" ") } else { text }
    };
    lines.iter().map(line).collect::<Vec<_>>().join("\r\n").trim().to_string()
}

pub fn single_line(lines: &[Line], s: Script) -> String {
    if !s.uses_spaces() {
        return join_words(lines.iter().flat_map(|l| &l.words).map(|w| w.0.as_str())).trim().to_string();
    }
    let mut out = String::new();
    for c in document(lines, s).replace("\r\n", " ").replace(['\r', '\n'], " ").chars() {
        if c != ' ' || !out.ends_with(' ') {
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// Rows in lines and columns separated by tabs.
pub fn table(lines: &[Line], s: Script) -> String {
    let areas: Vec<Area> = lines.iter().map(Line::area).collect();
    let Some(all) = areas.iter().copied().reduce(Area::union) else { return String::new() };
    let rows: Vec<Area> = segments(areas.iter().map(|a| (a.y, a.bottom())), (all.y, all.bottom())).into_iter().map(|(a, b)| Area::new(all.x, a, all.w, b - a)).collect();
    let columns: Vec<Area> = segments(areas.iter().map(|a| (a.x, a.right())), (all.x, all.right())).into_iter().map(|(a, b)| Area::new(a, all.y, b - a, all.h)).collect();
    let mut cells = vec![vec![String::new(); columns.len()]; rows.len()];
    for (line, area) in lines.iter().zip(&areas) {
        let cell = &mut cells[best(&rows, area)][best(&columns, area)];
        if !cell.is_empty() && s.uses_spaces() {
            cell.push(' ');
        }
        cell.push_str(&s.text(line));
    }
    let row = |r: &Vec<String>| r.join("\t").trim_end_matches('\t').to_string();
    cells.iter().map(row).collect::<Vec<_>>().join("\r\n")
}

/// Merges overlapping ranges. Each one is trimmed a little, as neighbouring cells often touch.
fn segments(ranges: impl Iterator<Item = (f64, f64)>, all: (f64, f64)) -> Vec<(f64, f64)> {
    let mut ranges: Vec<_> = ranges.filter(|(a, b)| b > a).map(|(a, b)| if b - a > 10. { (a + 3., b - 3.) } else { (a, b) }).collect();
    ranges.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut out: Vec<(f64, f64)> = vec![];
    for (a, b) in ranges {
        match out.last_mut() {
            Some(last) if a < last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    if out.is_empty() { vec![all] } else { out }
}

/// Index of the first segment that shares the largest area with `a`.
fn best(segments: &[Area], a: &Area) -> usize {
    let shared = |s: &Area| (s.right().min(a.right()) - s.x.max(a.x)).max(0.) * (s.bottom().min(a.bottom()) - s.y.max(a.y)).max(0.);
    let mut best = (0, -1.);
    for (i, s) in segments.iter().enumerate() {
        if shared(s) > best.1 {
            best = (i, shared(s));
        }
    }
    best.0
}

pub fn word_at(lines: &[Line], x: f64, y: f64) -> Option<&str> {
    lines.iter().flat_map(|l| &l.words).find(|w| w.1.contains(x, y)).map(|w| w.0.as_str())
}

// Unicode categories, as numbered by ICU.
const LETTERS_AND_DIGITS: [i8; 4] = [1, 2, 3, 9];
const MARKS: [i8; 3] = [6, 7, 8];
const PUNCTUATION: [i8; 7] = [19, 20, 21, 22, 23, 28, 29];
const OPENING: [i8; 2] = [20, 28];
const CLOSING: [i8; 2] = [21, 29];

/// Windows includes ICU. It is loaded here because only Chinese and Japanese need it.
fn category(c: char) -> i8 {
    type CharType = unsafe extern "C" fn(u32) -> i8;
    static CHAR_TYPE: OnceLock<Option<CharType>> = OnceLock::new();
    let f = CHAR_TYPE.get_or_init(|| unsafe {
        let icu = LoadLibraryExW(w!("icu.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
        GetProcAddress(icu, s!("u_charType")).map(|f| std::mem::transmute::<_, CharType>(f))
    });
    f.map_or(0, |f| unsafe { f(c as u32) })
}

/// Joins words of a language without spaces, keeping them only around words that do use them.
pub fn join_words<'a>(words: impl Iterator<Item = &'a str>) -> String {
    const SUFFIX: &str = ",.:;!?%\u{2025}\u{2026}";
    const TIGHT: &str = "\u{3001}\u{3002}\u{30FB}\u{FF01}\u{FF05}\u{FF0C}\u{FF0E}\u{FF1A}\u{FF1B}\u{FF1F}\u{FF61}\u{FF64}\u{FF65}";
    let mut out = String::new();
    let mut spaced_before = false;
    for word in words {
        let Some(first) = word.chars().next() else { continue };
        let spaced = word.chars().any(|c| LETTERS_AND_DIGITS.contains(&category(c)));
        if let Some(last) = out.chars().next_back() {
            let kind = category(first);
            let suffix = SUFFIX.contains(first) && word.chars().all(|c| PUNCTUATION.contains(&category(c)));
            let tight = OPENING.contains(&category(last)) || CLOSING.contains(&kind) || suffix || TIGHT.contains(last) || TIGHT.contains(first) || MARKS.contains(&kind);
            if !tight && (spaced_before || spaced) {
                out.push(' ');
            }
        }
        out.push_str(word);
        spaced_before = spaced;
    }
    out
}

/// How an image is prepared: its new size, and the margin added around it if it was too small.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Fit {
    pub scaled: (i32, i32),
    pub output: (i32, i32),
    pub offset: (i32, i32),
}

impl Fit {
    fn new((w, h): (i32, i32), scale: f64) -> Self {
        let side = |v: i32| {
            let scaled = ((v as f64 * scale).round_ties_even() as i32).max(1);
            if scaled < 64 { (scaled, 80, 8) } else { (scaled, scaled, 0) }
        };
        let (x, y) = (side(w), side(h));
        Self { scaled: (x.0, y.0), output: (x.1, y.1), offset: (x.2, y.2) }
    }
    /// Text is recognised better when enlarged. A single word is looked for in the whole screen, as it is.
    pub fn choose(size: (i32, i32), word: bool, max: i32) -> Option<Self> {
        let fits = |scale: f64| {
            let f = Self::new(size, scale);
            (f.output.0 <= max && f.output.1 <= max).then_some(f)
        };
        let enlarge = !word && size.0.max(size.1) as f64 * 1.5 <= max as f64;
        let shrink = || fits((max as f64 / size.0 as f64).min(max as f64 / size.1 as f64).min(1.));
        enlarge.then(|| fits(1.5)).flatten().or_else(|| fits(1.)).or_else(shrink)
    }
    /// From the original image to the prepared one.
    pub fn map(&self, size: (i32, i32), (x, y): (i32, i32)) -> (f64, f64) {
        let one = |v: i32, scaled: i32, size: i32, offset: i32| v as f64 * (scaled as f64 / size as f64) + offset as f64;
        (one(x, self.scaled.0, size.0, self.offset.0), one(y, self.scaled.1, size.1, self.offset.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepares_images_like_powertoys() {
        let fit = |w, h, word| Fit::choose((w, h), word, 10_000).unwrap();
        assert_eq!(fit(10, 10, true), Fit { scaled: (10, 10), output: (80, 80), offset: (8, 8) });
        assert_eq!(fit(100, 10, true), Fit { scaled: (100, 10), output: (100, 80), offset: (0, 8) });
        assert_eq!(fit(100, 50, false).output, (150, 75));
        assert_eq!(fit(6666, 40, false).output, (9999, 80));
        assert_eq!(fit(6667, 100, false).output, (6667, 100));
        assert_eq!(fit(9990, 40, false).output, (9990, 80));
        let big = fit(10_100, 200, true);
        assert_eq!(big.output, (10_000, 198));
        assert_eq!(big.map((10_100, 200), (5050, 100)), (5000., 99.));
        assert_eq!(fit(10, 10, true).map((10, 10), (5, 5)), (13., 13.));
    }

    #[test]
    fn finds_the_clicked_word() {
        let word = |t: &str, x| (t.to_string(), Area::new(x, 0., 50., 20.));
        let lines = [Line { text: "Hello world".into(), words: vec![word("Hello", 0.), word("world", 60.)] }];
        assert_eq!(word_at(&lines, 25., 10.), Some("Hello"));
        assert_eq!(word_at(&lines, 60., 0.), Some("world"));
        assert_eq!(word_at(&lines, 55., 10.), None);
    }
}
