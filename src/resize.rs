//! The Image Resizer engine: PowerToys' sizes and options, and resizing with the Windows codecs.
//! A window loads `Settings` and calls `resize_all` in a worker thread. No AI upscaling.
mod codec;

pub use codec::resize;

use crate::app::tr;
use crate::settings::{Props, Store};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

/// Numbers as PowerToys stores them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fit { Fill, Fit, Stretch }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unit { Centimeter, Inch, Percent, Pixel }

/// A width or height of 0 follows the other one.
#[derive(Clone, PartialEq, Debug)]
pub struct Size { pub id: i32, pub name: String, pub fit: Fit, pub width: f64, pub height: f64, pub unit: Unit }

impl Size {
    fn new(name: &str, fit: Fit, width: f64, height: f64, unit: Unit) -> Size { Size { id: 0, name: translated(name), fit, width, height, unit } }

    fn parse(v: &Value, default: &Size) -> Size {
        let number = |key, or| v[key].as_f64().or_else(|| v[key].as_str()?.parse().ok()).unwrap_or(or);
        Size {
            id: v["Id"].as_i64().unwrap_or(default.id.into()) as i32,
            name: v["name"].as_str().map_or_else(|| default.name.clone(), translated),
            fit: v["fit"].as_u64().and_then(|n| [Fit::Fill, Fit::Fit, Fit::Stretch].get(n as usize).copied()).unwrap_or(default.fit),
            width: number("width", default.width),
            height: number("height", default.height),
            unit: v["unit"].as_u64().and_then(|n| [Unit::Centimeter, Unit::Inch, Unit::Percent, Unit::Pixel].get(n as usize).copied()).unwrap_or(default.unit),
        }
    }

    fn has_auto(&self) -> bool { [self.width, self.height].iter().any(|&v| v == 0.0 || v.is_nan()) }

    fn pixels(&self, value: f64, original: u32, dpi: f64) -> f64 {
        if value == 0.0 || value.is_nan() { return if self.fit == Fit::Fit { f64::INFINITY } else { original.into() }; }
        match self.unit { Unit::Inch => value * dpi, Unit::Centimeter => value * dpi / 2.54, Unit::Percent => value / 100.0 * f64::from(original), Unit::Pixel => value }
    }
}

fn translated(name: &str) -> String {
    match name { "$small$" => tr("Small", "Pequeño"), "$medium$" => tr("Medium", "Mediano"), "$large$" => tr("Large", "Grande"), "$phone$" => tr("Phone", "Teléfono"), other => other }.to_string()
}

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub sizes: Vec<Size>,
    pub custom: Size,
    /// `sizes.len()` is the custom size.
    pub selected: usize,
    pub shrink_only: bool,
    /// Writes over the originals, which go to the recycle bin.
    pub replace: bool,
    pub ignore_orientation: bool,
    pub remove_metadata: bool,
    pub jpeg_quality: i32,
    /// 0 lets the encoder choose, 1 on, 2 off.
    pub png_interlace: u32,
    /// 0 lets the encoder choose; otherwise `WICTiffCompressOption` plus one.
    pub tiff_compress: u32,
    /// `%1` name, `%2` size name, `%3`×`%4` the size, `%5`×`%6` the pixels of the result.
    pub file_name: String,
    pub keep_date: bool,
    /// The old container GUID of the format for the images Windows cannot write.
    pub fallback: String,
}

impl Default for Settings {
    fn default() -> Settings {
        let sizes = [("$small$", 854.0, 480.0), ("$medium$", 1366.0, 768.0), ("$large$", 1920.0, 1080.0), ("$phone$", 320.0, 568.0)];
        Settings {
            sizes: sizes.iter().enumerate().map(|(id, &(name, w, h))| Size { id: id as i32, ..Size::new(name, Fit::Fit, w, h, Unit::Pixel) }).collect(),
            custom: Size::new(tr("Custom", "Personalizado"), Fit::Fit, 1024.0, 640.0, Unit::Pixel),
            selected: 0, shrink_only: false, replace: false, ignore_orientation: true, remove_metadata: false,
            jpeg_quality: 90, png_interlace: 0, tiff_compress: 0, file_name: "%1 (%2)".into(), keep_date: false,
            fallback: "19e4a5aa-5662-4fc5-a0c0-1758028e1057".into(),
        }
    }
}

impl Settings {
    /// `root` is the PowerToys data folder.
    pub fn load(root: &Path) -> Settings { Settings::parse(&Store::read(&root.join("Image Resizer").join("settings.json")).unwrap_or_default()) }

    fn parse(file: &Value) -> Settings {
        let (p, mut s) = (Props(file), Settings::default());
        let value = |key: &str| { let v = &file["properties"][key]; v.get("value").unwrap_or(v) };
        let flag = |key, or| p.bool(&format!("imageresizer_{key}"), or);
        let int = |key, or, max| p.int(&format!("imageresizer_{key}"), or, 0..=max);
        if let Some(sizes) = value("imageresizer_sizes").as_array() {
            let empty = Size::new("", Fit::Fit, 0.0, 0.0, Unit::Pixel);
            s.sizes = sizes.iter().map(|v| Size::parse(v, &empty)).collect();
        }
        s.custom = Size { name: s.custom.name.clone(), ..Size::parse(value("imageresizer_customSize"), &s.custom) };
        s.selected = int("selectedSizeIndex", 0, i32::MAX) as usize;
        if s.selected > s.sizes.len() { s.selected = s.sizes.len(); }
        s.shrink_only = flag("shrinkOnly", s.shrink_only);
        s.replace = flag("replace", s.replace);
        s.ignore_orientation = flag("ignoreOrientation", s.ignore_orientation);
        s.remove_metadata = flag("removeMetadata", s.remove_metadata);
        s.keep_date = flag("keepDateModified", s.keep_date);
        s.jpeg_quality = int("jpegQualityLevel", 90, 100).max(1);
        s.png_interlace = int("pngInterlaceOption", 0, 2) as u32;
        s.tiff_compress = int("tiffCompressOption", 0, 6) as u32;
        if let Some(name) = p.str("imageresizer_fileName").filter(|n| !n.trim().is_empty()) { s.file_name = name.into(); }
        if let Some(id) = p.str("imageresizer_fallbackEncoder") { s.fallback = id.to_lowercase(); }
        s
    }

    pub fn size(&self) -> &Size { self.sizes.get(self.selected).unwrap_or(&self.custom) }
}

/// What to do with the pixels of an image: scale to `scaled` and then keep `crop` (x, y, width, height).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Plan { pub scaled: (u32, u32), pub crop: Option<(u32, u32, u32, u32)> }

impl Plan {
    pub fn output(&self) -> (u32, u32) { self.crop.map_or(self.scaled, |c| (c.2, c.3)) }
}

fn whole_pixels(value: f64) -> Option<u32> { (value.is_finite() && value >= 0.0 && value <= f64::from(i32::MAX)).then(|| (value.round_ties_even() as u32).max(1)) }

#[derive(PartialEq, Debug)]
pub struct OutOfRange;

/// `None` if the image stays as it is, `Err` if the size makes no sense.
pub fn plan(settings: &Settings, width: u32, height: u32, dpi: (f64, f64)) -> Result<Option<Plan>, OutOfRange> {
    let size = settings.size();
    let mut w = size.pixels(size.width, width, dpi.0);
    let mut h = size.pixels(if size.fit != Fit::Stretch && size.unit == Unit::Percent { size.width } else { size.height }, height, dpi.1);
    if settings.ignore_orientation && !size.has_auto() && size.unit != Unit::Percent && (width > height && h > w || height > width && w > h) { (w, h) = (h, w); }
    let (mut x, mut y) = (w / f64::from(width), h / f64::from(height));
    match size.fit { Fit::Fit => { x = x.min(y); y = x } Fit::Fill => { x = x.max(y); y = x } Fit::Stretch => () }
    if settings.shrink_only && size.unit != Unit::Percent && (x > 1.0 || y > 1.0) { return Ok(None); }
    if x == 1.0 && y == 1.0 && !(size.fit == Fit::Fill && (f64::from(width) > w || f64::from(height) > h)) { return Ok(None); }
    let scaled = (whole_pixels(f64::from(width) * x).ok_or(OutOfRange)?, whole_pixels(f64::from(height) * y).ok_or(OutOfRange)?);
    let mut crop = None;
    if size.fit == Fit::Fill {
        let (w, h) = (whole_pixels(w).ok_or(OutOfRange)?, whole_pixels(h).ok_or(OutOfRange)?);
        if scaled.0 > w || scaled.1 > h { crop = Some((scaled.0.saturating_sub(w) / 2, scaled.1.saturating_sub(h) / 2, w.min(scaled.0), h.min(scaled.1))); }
    }
    Ok(Some(Plan { scaled, crop }))
}

const RESERVED: [&str; 22] = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"];

/// The name of the result, without extension. It may name folders.
fn file_name(settings: &Settings, stem: &str, pixels: (u32, u32)) -> String {
    let size = settings.size();
    let values = [stem.to_string(), size.name.replace(['\\', '/'], "_"), size.width.to_string(), size.height.to_string(), pixels.0.to_string(), pixels.1.to_string()];
    let (mut out, mut rest) = (String::new(), settings.file_name.as_str());
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        match rest.bytes().next() {
            Some(n @ b'1'..=b'6') => { out.push_str(&values[usize::from(n - b'1')]); rest = &rest[1..]; }
            _ => out.push('%'),
        }
    }
    out.push_str(rest);
    let out = out.replace([':', '*', '?', '"', '<', '>', '|'], "_");
    if RESERVED.iter().any(|r| out.eq_ignore_ascii_case(r)) { out + "_" } else { out }
}

/// Resizes several images at once. `progress` gets how many are done. Answers those that failed.
pub fn resize_all(files: &[PathBuf], destination: Option<&Path>, settings: &Settings, cancel: &AtomicBool, progress: impl Fn(usize) + Sync) -> Vec<(PathBuf, String)> {
    let (next, done, failed) = (AtomicUsize::new(0), AtomicUsize::new(0), std::sync::Mutex::new(vec![]));
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(files.len());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while !cancel.load(Relaxed) && let Some(file) = files.get(next.fetch_add(1, Relaxed)) {
                    if let Err(e) = resize(file, destination, settings) { failed.lock().unwrap().push((file.clone(), e.to_string())); }
                    progress(done.fetch_add(1, Relaxed) + 1);
                }
            });
        }
    });
    failed.into_inner().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn custom(fit: Fit, width: f64, height: f64, unit: Unit) -> Settings {
        Settings { custom: Size::new("Custom", fit, width, height, unit), selected: 4, ..Settings::default() }
    }

    // Ports the cases of ResizeOperationTests.cs; its images are 192x96 and 96x192
    #[test]
    fn dimensions() {
        use {Fit::Fill, Fit::Stretch, Unit::*};
        const BOTH: Fit = Fit::Fit;
        let output = |fit, w, h, unit, shrink, from: (u32, u32)| plan(&Settings { shrink_only: shrink, ..custom(fit, w, h, unit) }, from.0, from.1, (96.0, 96.0)).map(|p| p.map_or(from, |p| p.output()));
        let (wide, tall) = ((192, 96), (96, 192));
        for (fit, w, h, unit, shrink, from, expected) in [
            (BOTH, 96.0, 192.0, Pixel, false, wide, (192, 96)), (BOTH, 192.0, 96.0, Pixel, false, tall, (96, 192)), (BOTH, 96.0, 0.0, Pixel, false, wide, (96, 48)),
            (Stretch, 50.0, 200.0, Percent, false, wide, (96, 192)), (BOTH, 288.0, 288.0, Pixel, true, wide, wide), (BOTH, 133.3, 0.0, Percent, true, wide, (256, 128)),
            (BOTH, 288.0, 0.0, Pixel, true, wide, wide), (BOTH, 0.0, 288.0, Pixel, true, wide, wide), (BOTH, 1.0, 1.0, Inch, false, wide, (96, 48)), (BOTH, 2.54, 0.0, Centimeter, false, wide, (96, 48)),
            (BOTH, 96.0, 96.0, Pixel, false, wide, (96, 48)), (Fill, 96.0, 96.0, Pixel, false, wide, (96, 96)), (Fill, 0.4, 100.0, Pixel, false, tall, (1, 100)),
            (Stretch, 96.0, 96.0, Pixel, false, wide, (96, 96)), (Fill, 48.0, 96.0, Pixel, true, wide, (96, 48)), (Fill, 192.0, 192.0, Pixel, true, wide, wide), (Fill, 96.0, 96.0, Pixel, true, wide, (96, 96)),
        ] {
            assert_eq!(output(fit, w, h, unit, shrink, from), Ok(expected), "{fit:?} {w}x{h} {unit:?} {shrink} {from:?}");
        }
        assert_eq!(plan(&custom(Fill, 96.0, 96.0, Pixel), 192, 96, (96.0, 96.0)), Ok(Some(Plan { scaled: (192, 96), crop: Some((48, 0, 96, 96)) })));
        for width in [f64::from(i32::MAX) + 1.0, -0.4] { assert_eq!(output(Stretch, width, 100.0, Pixel, false, wide), Err(OutOfRange)); }
    }

    #[test]
    fn names() {
        let mut s = custom(Fit::Fit, 854.0, 480.0, Unit::Pixel);
        s.file_name = "%1 (%2) %3x%4 %5x%6 {%7}%".into();
        s.custom.name = "a/b:c".into();
        assert_eq!(file_name(&s, "x%2", (10, 20)), "x%2 (a_b_c) 854x480 10x20 {%7}%");
        s.file_name = "dir\\%1".into();
        assert_eq!(file_name(&s, "con", (1, 1)), "dir\\con");
        s.file_name = "%1".into();
        assert_eq!(file_name(&s, "con", (1, 1)), "con_");
    }

    #[test]
    fn reads_the_settings_of_powertoys() {
        let file = json!({"properties": {"imageresizer_selectedSizeIndex": {"value": 1}, "imageresizer_shrinkOnly": {"value": true}, "imageresizer_jpegQualityLevel": {"value": 70},
            "imageresizer_fileName": {"value": "%1"}, "imageresizer_sizes": {"value": [{"Id": 0, "name": "a", "fit": 0, "width": 1, "height": 2, "unit": 0}, {"Id": 7, "name": "$phone$", "fit": 2, "width": "NaN", "height": 3, "unit": 2}]},
            "imageresizer_customSize": {"value": {"fit": 1, "width": 5, "height": 0, "unit": 3}}}});
        let s = Settings::parse(&file);
        assert_eq!((s.selected, s.shrink_only, s.jpeg_quality, s.file_name.as_str(), s.sizes.len(), s.ignore_orientation), (1, true, 70, "%1", 2, true));
        assert_eq!((s.size().id, s.size().fit, s.size().unit, s.size().height, s.size().width.is_nan()), (7, Fit::Stretch, Unit::Percent, 3.0, true));
        assert_eq!((s.sizes[0].fit, s.sizes[0].unit, s.custom.width), (Fit::Fill, Unit::Centimeter, 5.0));
        assert_eq!(Settings::parse(&Value::Null), Settings::default());
    }
}
