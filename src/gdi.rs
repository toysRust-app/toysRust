//! Bitmaps drawn in memory.
use crate::sys;
use windows::{
    Win32::{Foundation::*, Graphics::Gdi::*},
    core::*,
};

/// A 32-bit bitmap that frees itself.
pub struct Canvas {
    pub dc: HDC,
    pub w: i32,
    pub h: i32,
    bits: *mut u32,
    bmp: HBITMAP,
    old: HGDIOBJ,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Result<Self> {
        let info = BITMAPINFO {
            // A negative height puts the first row at the top.
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        unsafe {
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            Ok(Self { dc, w, h, bits: bits as *mut u32, bmp, old: SelectObject(dc, bmp.into()) })
        }
    }
    /// Fills it with the screen from that point on.
    pub fn grab(&self, x: i32, y: i32) -> bool {
        unsafe {
            let screen = GetDC(None);
            let ok = BitBlt(self.dc, 0, 0, self.w, self.h, Some(screen), x, y, SRCCOPY).is_ok();
            ReleaseDC(None, screen);
            ok
        }
    }
    /// Rows from the top, as 0x??RRGGBB.
    pub fn pixels(&self) -> &[u32] {
        unsafe {
            // Finishes the drawing that is still queued.
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, (self.w * self.h) as usize)
        }
    }
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize)
        }
    }
    /// An icon for a menu, which takes the height of the picture: a glyph over nothing, with premultiplied alpha.
    pub fn glyph(glyph: &str, scale: f32, dark: bool) -> Result<Self> {
        let px = |v: f32| (v * scale).round() as i32;
        let mut c = Self::new(px(16.), px(28.))?;
        c.text(glyph, RECT { left: 0, top: 0, right: c.w, bottom: c.h }, &Font::new(crate::win::icon_font(), px(14.), 400), 0xFFFFFF, DT_CENTER);
        // Drawn in white over black, so how light a pixel is tells how much of it is ink.
        c.pixels_mut().iter_mut().for_each(|p| {
            let alpha = *p >> 8 & 0xFF;
            *p = alpha << 24 | if dark { alpha * 0x010101 } else { 0 };
        });
        Ok(c)
    }
    /// The bitmap, free for others to draw it while this lives. Nothing more can be drawn on it.
    pub fn bitmap(&self) -> HBITMAP {
        unsafe { SelectObject(self.dc, self.old) };
        self.bmp
    }
    pub fn copy_to(&self, dc: HDC, x: i32, y: i32) {
        let _ = unsafe { BitBlt(dc, x, y, self.w, self.h, Some(self.dc), 0, 0, SRCCOPY) };
    }
    pub fn fill(&self, r: RECT, c: u32) {
        unsafe {
            let b = CreateSolidBrush(COLORREF(c));
            FillRect(self.dc, &r, b);
            let _ = DeleteObject(b.into());
        }
    }
    pub fn round(&self, r: RECT, radius: i32, fill: u32, border: u32) {
        unsafe {
            let (b, p) = (CreateSolidBrush(COLORREF(fill)), CreatePen(PS_SOLID, 1, COLORREF(border)));
            let old = (SelectObject(self.dc, b.into()), SelectObject(self.dc, p.into()));
            let _ = RoundRect(self.dc, r.left, r.top, r.right, r.bottom, radius, radius);
            SelectObject(self.dc, old.0);
            SelectObject(self.dc, old.1);
            let _ = DeleteObject(b.into());
            let _ = DeleteObject(p.into());
        }
    }
    pub fn text(&self, text: &str, mut r: RECT, font: &Font, c: u32, format: DRAW_TEXT_FORMAT) {
        let mut text: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let old = SelectObject(self.dc, font.0.into());
            SetBkMode(self.dc, TRANSPARENT);
            SetTextColor(self.dc, COLORREF(c));
            DrawTextW(self.dc, &mut text, &mut r, format | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
            SelectObject(self.dc, old);
        }
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Font(HFONT);
impl Font {
    pub fn new(face: &str, height: i32, weight: i32) -> Self {
        let face = sys::wide(face);
        Self(unsafe { CreateFontW(-height, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, PCWSTR(face.as_ptr())) })
    }
    pub fn width(&self, text: &str) -> i32 {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE::default();
        unsafe {
            let dc = CreateCompatibleDC(None);
            SelectObject(dc, self.0.into());
            let _ = GetTextExtentPoint32W(dc, &text, &mut size);
            let _ = DeleteDC(dc);
        }
        size.cx
    }
}
impl Drop for Font {
    fn drop(&mut self) {
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}
