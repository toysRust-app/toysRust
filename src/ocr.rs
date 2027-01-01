//! Reads the text of an image with the engine included in Windows. Slow: never call it on the main thread.
use crate::ocr_text::{self, Area, Fit, Line, Script};
use std::sync::Once;
use windows::{
    Globalization::{Language, LanguageLayoutDirection},
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::Buffer,
    Win32::{
        Foundation::E_FAIL,
        Graphics::Imaging::*,
        System::{Com::*, WinRT::IBufferByteAccess},
    },
    core::*,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Document,
    SingleLine,
    Table,
    /// The word at that point of the image.
    Word(i32, i32),
}

/// Rows from the top, as 0x??RRGGBB.
pub struct Image {
    pub pixels: Vec<u32>,
    pub size: (i32, i32),
}

/// Every thread that uses this module has to call it first. The `windows` crate keeps pointers into the engine's
/// library for ever, so COM must not unload it when the thread ends.
pub fn start() {
    static COM: Once = Once::new();
    COM.call_once(|| {
        let _ = unsafe { CoIncrementMTAUsage() };
    });
}

/// A language that the engine can read.
#[derive(Clone, PartialEq, Debug)]
pub struct Reader {
    pub tag: String,
    /// In the language itself.
    pub name: String,
    pub short: String,
}
impl Reader {
    fn new(l: &Language) -> Result<Self> {
        Ok(Self { tag: l.LanguageTag()?.to_string_lossy(), name: l.NativeName()?.to_string_lossy(), short: l.AbbreviatedName()?.to_string_lossy() })
    }
}

pub fn languages() -> Result<Vec<Reader>> {
    OcrEngine::AvailableRecognizerLanguages()?.into_iter().map(|l| Reader::new(&l)).collect()
}
/// The language the user is typing in.
pub fn input_language() -> Result<Reader> {
    Reader::new(&Language::CreateLanguage(&Language::CurrentInputMethodLanguageTag()?)?)
}
/// The preferred one by name, or else the one of the keyboard, or else the first one.
pub fn choose(all: &[Reader], preferred: &str, input: Option<&Reader>) -> usize {
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let find = |f: &dyn Fn(&Reader) -> bool| all.iter().position(f);
    find(&|l| !preferred.is_empty() && same(&l.name, preferred))
        .or_else(|| input.and_then(|i| find(&|l| same(&l.tag, &i.tag)).or_else(|| find(&|l| same(&l.short, &i.short)))))
        .unwrap_or(0)
}

/// Enlarges the image and adds a margin, as the engine misses small text and text next to the edge.
fn prepare(image: &Image, fit: &Fit) -> Result<Vec<u32>> {
    let (w, h) = (fit.scaled.0 as usize, fit.scaled.1 as usize);
    let bytes = |p: &[u32]| unsafe { std::slice::from_raw_parts(p.as_ptr() as *const u8, p.len() * 4) }.to_vec();
    let mut scaled = vec![0u32; w * h];
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let source = factory.CreateBitmapFromMemory(image.size.0 as u32, image.size.1 as u32, &GUID_WICPixelFormat32bppBGR, image.size.0 as u32 * 4, &bytes(&image.pixels))?;
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&source, w as u32, h as u32, WICBitmapInterpolationModeHighQualityCubic)?;
        scaler.CopyPixels(std::ptr::null(), w as u32 * 4, std::slice::from_raw_parts_mut(scaled.as_mut_ptr() as *mut u8, scaled.len() * 4))?;
    }
    let width = fit.output.0 as usize;
    let mut out = vec![image.pixels[0]; width * fit.output.1 as usize];
    for (y, row) in scaled.chunks_exact(w).enumerate() {
        let at = (y + fit.offset.1 as usize) * width + fit.offset.0 as usize;
        out[at..at + w].copy_from_slice(row);
    }
    out.iter_mut().for_each(|p| *p |= 0xFF00_0000);
    Ok(out)
}

/// `Ok("")` if there is no text.
pub fn read(image: &Image, language: &str, mode: Mode) -> Result<String> {
    let language = Language::CreateLanguage(&HSTRING::from(language))?;
    let engine = OcrEngine::TryCreateFromLanguage(&language)?;
    let max = OcrEngine::MaxImageDimension()? as i32;
    let fit = Fit::choose(image.size, matches!(mode, Mode::Word(..)), max).ok_or(Error::new(E_FAIL, "the image is too large"))?;
    let pixels = prepare(image, &fit)?;
    let buffer = Buffer::Create(pixels.len() as u32 * 4)?;
    unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr() as *const u8, buffer.cast::<IBufferByteAccess>()?.Buffer()?, pixels.len() * 4) };
    buffer.SetLength(pixels.len() as u32 * 4)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, fit.output.0, fit.output.1)?;
    let mut lines = vec![];
    for line in engine.RecognizeAsync(&bitmap)?.join()?.Lines()? {
        let mut words = vec![];
        for word in line.Words()? {
            let r = word.BoundingRect()?;
            words.push((word.Text()?.to_string_lossy(), Area::new(r.X as f64, r.Y as f64, r.Width as f64, r.Height as f64)));
        }
        lines.push(Line { text: line.Text()?.to_string_lossy(), words });
    }
    let tag = language.LanguageTag()?.to_string_lossy();
    let script = Script { tag: &tag, rtl: language.LayoutDirection()? == LanguageLayoutDirection::Rtl };
    Ok(match mode {
        Mode::Document => ocr_text::document(&lines, script),
        Mode::SingleLine => ocr_text::single_line(&lines, script),
        Mode::Table => ocr_text::table(&lines, script),
        Mode::Word(x, y) => {
            let (x, y) = fit.map(image.size, (x, y));
            ocr_text::word_at(&lines, x, y).unwrap_or_default().to_string()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_the_language() {
        let l = |tag: &str, name: &str, short: &str| Reader { tag: tag.into(), name: name.into(), short: short.into() };
        let all = [l("en-US", "English (United States)", "ENG"), l("es-MX", "Español (México)", "ESP"), l("ja", "日本語", "日本")];
        assert_eq!(choose(&all, "ESPAÑOL (méxico)", Some(&all[2])), 1);
        assert_eq!(choose(&all, "Klingon", Some(&all[2])), 2);
        assert_eq!(choose(&all, "", Some(&l("es-ES", "Español (España)", "ESP"))), 1);
        assert_eq!(choose(&all, "", Some(&l("fr-FR", "Français", "FRA"))), 0);
        assert_eq!(choose(&all, "", None), 0);
    }
}
