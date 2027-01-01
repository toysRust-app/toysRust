//! Windows drawn by hand on a bitmap with transparency, for pictures that only change when the user
//! does something. Shapes and text first, icons and photos on top.
use crate::{settings::Argb, zones::Rect};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Direct2D::{Common::*, *}, DirectWrite::*, Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM, Gdi::*},
        UI::WindowsAndMessaging::*,
    },
    core::*,
};

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    pub dc: HDC,
    bitmap: HBITMAP,
    first: HGDIOBJ,
    pixels: *mut u32,
    target: ID2D1DCRenderTarget,
    fonts: IDWriteFactory,
}

pub fn color(c: Argb) -> D2D1_COLOR_F {
    let f = |v: u8| v as f32 / 255.;
    D2D1_COLOR_F { r: f(c.r), g: f(c.g), b: f(c.b), a: f(c.a) }
}
pub fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left as f32, top: r.top as f32, right: r.right as f32, bottom: r.bottom as f32 }
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Result<Self> {
        unsafe {
            // Software rendering: starting the graphics card costs more than these few shapes.
            let kind = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.,
                dpiY: 96.,
                ..Default::default()
            };
            let target = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?.CreateDCRenderTarget(&kind)?;
            let fonts = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let header = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
            let mut pixels = std::ptr::null_mut();
            let bitmap = CreateDIBSection(None, &BITMAPINFO { bmiHeader: header, ..Default::default() }, DIB_RGB_COLORS, &mut pixels, None, 0)?;
            let dc = CreateCompatibleDC(None);
            let first = SelectObject(dc, bitmap.into());
            let me = Self { w, h, dc, bitmap, first, pixels: pixels as *mut u32, target, fonts };
            me.target.BindDC(dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            Ok(me)
        }
    }
    /// Starts from a clean picture.
    pub fn draw(&self, f: impl FnOnce(&Self) -> Result<()>) -> Result<()> {
        unsafe {
            self.target.BeginDraw();
            self.target.Clear(None);
            let drawn = f(self);
            self.target.EndDraw(None, None).and(drawn)
        }
    }
    fn brush(&self, c: Argb) -> Result<ID2D1SolidColorBrush> {
        unsafe { self.target.CreateSolidColorBrush(&color(c), None) }
    }
    pub fn fill(&self, r: Rect, radius: f32, c: Argb) -> Result<()> {
        let shape = D2D1_ROUNDED_RECT { rect: rect(r), radiusX: radius, radiusY: radius };
        unsafe { self.target.FillRoundedRectangle(&shape, &self.brush(c)?) };
        Ok(())
    }
    /// From the top left corner to the bottom right one.
    pub fn gradient(&self, r: Rect, (from, to): (Argb, Argb)) -> Result<()> {
        let stops = [D2D1_GRADIENT_STOP { position: 0., color: color(from) }, D2D1_GRADIENT_STOP { position: 1., color: color(to) }];
        let ends = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: windows_numerics::Vector2 { x: r.left as f32, y: r.top as f32 }, endPoint: windows_numerics::Vector2 { x: r.right as f32, y: r.bottom as f32 } };
        unsafe {
            let stops = self.target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            self.target.FillRectangle(&rect(r), &self.target.CreateLinearGradientBrush(&ends, None, &stops)?);
        }
        Ok(())
    }
    /// The line is centered on the edge of `r`.
    pub fn outline(&self, r: Rect, radius: f32, width: f32, c: Argb) -> Result<()> {
        let shape = D2D1_ROUNDED_RECT { rect: rect(r), radiusX: radius, radiusY: radius };
        unsafe { self.target.DrawRoundedRectangle(&shape, &self.brush(c)?, width, None) };
        Ok(())
    }
    /// One line, vertically centered, that ends in "…" if it does not fit.
    pub fn text(&self, text: &str, r: Rect, size: f32, centered: bool, c: Argb) -> Result<()> {
        unsafe {
            let f = self.fonts.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            f.SetTextAlignment(if centered { DWRITE_TEXT_ALIGNMENT_CENTER } else { DWRITE_TEXT_ALIGNMENT_LEADING })?;
            f.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &self.fonts.CreateEllipsisTrimmingSign(&f)?)?;
            let text: Vec<u16> = text.encode_utf16().collect();
            self.target.DrawText(&text, &f, &rect(r), &self.brush(c)?, D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, DWRITE_MEASURING_MODE_NATURAL);
        }
        Ok(())
    }
    /// The premultiplied pixels, row by row.
    pub fn pixels(&self) -> &[u32] {
        let _ = unsafe { GdiFlush() };
        unsafe { std::slice::from_raw_parts(self.pixels, (self.w * self.h) as usize) }
    }
    pub fn set_pixels(&self, from: &[u32]) {
        let n = from.len().min((self.w * self.h) as usize);
        unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), self.pixels, n) };
    }
    /// Over something opaque.
    pub fn icon(&self, icon: HICON, x: i32, y: i32, size: i32) {
        let _ = unsafe { DrawIconEx(self.dc, x, y, icon, size, size, 0, None, DI_NORMAL) };
        self.make_opaque(Rect::new(x, y, x + size, y + size));
    }
    /// GDI leaves the transparency of what it draws undefined.
    pub fn make_opaque(&self, r: Rect) {
        let _ = unsafe { GdiFlush() };
        for y in r.top.max(0)..r.bottom.min(self.h) {
            for x in r.left.max(0)..r.right.min(self.w) {
                unsafe { *self.pixels.add((y * self.w + x) as usize) |= 0xFF00_0000 };
            }
        }
    }
    /// Puts the picture on a layered window, moving and resizing it.
    pub fn present(&self, hwnd: HWND, at: POINT) -> Result<()> {
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
        let size = SIZE { cx: self.w, cy: self.h };
        unsafe { UpdateLayeredWindow(hwnd, None, Some(&at), Some(&size), Some(self.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA) }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.first);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

/// Saves what a window looks like, even off screen, to target/pictures. For looking at tests.
#[cfg(test)]
pub fn snapshot(hwnd: HWND, name: &str) {
    use windows::Win32::{Graphics::Dwm::DwmFlush, Storage::Xps::*};
    let r = crate::win::rect(hwnd).unwrap();
    let shot = Canvas::new(r.right - r.left, r.bottom - r.top).unwrap();
    unsafe {
        (0..3).for_each(|_| DwmFlush().unwrap());
        assert!(PrintWindow(hwnd, shot.dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool());
        let _ = GdiFlush();
    }
    let size = (shot.w * shot.h * 4) as u32;
    let mut file = b"BM".to_vec();
    for v in [54 + size, 0, 54, 40, shot.w as u32, -shot.h as u32, 1 | 32 << 16, 0, size, 0, 0, 0, 0] {
        file.extend(v.to_le_bytes());
    }
    file.extend(unsafe { std::slice::from_raw_parts(shot.pixels as *const u8, size as usize) });
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/pictures");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name).with_extension("bmp"), file).unwrap();
}
