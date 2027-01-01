//! Windows.UI.Composition helpers. Visuals are animated by DWM, so overlays cost us no CPU per frame
//! and no full-screen bitmaps. The compositor only lives while an overlay is on screen.
use crate::{settings::Argb, sys};
use std::{cell::RefCell, mem::ManuallyDrop, rc::{Rc, Weak}};
use windows::{
    Foundation::TimeSpan,
    Graphics::{IGeometrySource2D, IGeometrySource2D_Impl},
    System::DispatcherQueueController,
    UI::{Color, Composition::{Desktop::DesktopWindowTarget, *}, ViewManagement::{UIColorType, UISettings}},
    Win32::{
        Foundation::*,
        Graphics::{Direct2D::{Common::*, *}, Gdi::*},
        System::WinRT::{Composition::ICompositorDesktopInterop, Graphics::Direct2D::{IGeometrySource2DInterop, IGeometrySource2DInterop_Impl}, *},
        UI::WindowsAndMessaging::*,
    },
    core::*,
};
use windows_numerics::{Vector2, Vector3};

thread_local! {
    /// Never released: at exit, that would happen while Windows unloads the program, and can hang.
    static QUEUE: ManuallyDrop<RefCell<Option<DispatcherQueueController>>> = const { ManuallyDrop::new(RefCell::new(None)) };
    static SHARED: RefCell<Weak<Compositor>> = const { RefCell::new(Weak::new()) };
}

pub fn compositor() -> Result<Rc<Compositor>> {
    if let Some(c) = SHARED.with_borrow(Weak::upgrade) {
        return Ok(c);
    }
    QUEUE.with(|q| -> Result<()> {
        let mut q = q.borrow_mut();
        if q.is_none() {
            let options = DispatcherQueueOptions { dwSize: size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_STA };
            *q = Some(unsafe { CreateDispatcherQueueController(options) }?);
        }
        Ok(())
    })?;
    let c = Rc::new(Compositor::new()?);
    SHARED.set(Rc::downgrade(&c));
    Ok(c)
}

pub fn color(c: Argb) -> Color {
    Color { A: c.a, R: c.r, G: c.g, B: c.b }
}
/// A color of the user's Windows theme.
pub fn ui_color(which: UIColorType) -> Option<Argb> {
    let c = UISettings::new().and_then(|s| s.GetColorValue(which)).ok()?;
    Some(Argb { a: 255, r: c.R, g: c.G, b: c.B })
}
/// Whether the user chose dark apps in Windows.
pub fn dark() -> bool {
    ui_color(UIColorType::Background).is_some_and(|c| c.r < 128)
}
/// Whether the user wants animations, in Windows and in ToysRust.
pub fn animations() -> bool {
    let mut on = BOOL(1);
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), Default::default()) };
    on.as_bool() && !crate::prefs::still()
}
pub fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { x, y }
}
pub fn ms(ms: u32) -> TimeSpan {
    TimeSpan { duration: ms as i64 * 10_000 }
}

/// Click-through window with a composition tree. Destroyed on drop.
pub struct Overlay {
    pub hwnd: HWND,
    pub root: ContainerVisual,
    pub c: Rc<Compositor>,
    target: DesktopWindowTarget,
}

impl Overlay {
    pub fn new(r: RECT) -> Result<Self> {
        Self::on(sys::create_overlay(WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST, r)?)
    }
    /// The same over a window that takes mouse and keyboard, see `sys::create_panel`.
    pub fn panel(ex: WINDOW_EX_STYLE, r: RECT) -> Result<Self> {
        Self::on(sys::create_panel(ex | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST, r)?)
    }
    fn on(hwnd: HWND) -> Result<Self> {
        let build = || -> Result<_> {
            let c = compositor()?;
            let target = unsafe { c.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, false) }?;
            let root = c.CreateContainerVisual()?;
            root.SetRelativeSizeAdjustment(v2(1., 1.))?;
            target.SetRoot(&root)?;
            Ok((target, root, c))
        };
        match build() {
            Ok((target, root, c)) => Ok(Self { hwnd, root, c, target }),
            Err(e) => {
                let _ = unsafe { DestroyWindow(hwnd) };
                Err(e)
            }
        }
    }
    pub fn full_screen() -> Result<Self> {
        Self::new(sys::overlay_rect())
    }
    /// Re-asserts topmost order and full-screen size.
    pub fn raise(&self) {
        let r = sys::overlay_rect();
        let _ = unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE) };
    }
    pub fn show(&self, on: bool) {
        let _ = unsafe { ShowWindow(self.hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
    }
    pub fn to_client(&self, mut p: POINT) -> (f32, f32) {
        let _ = unsafe { ScreenToClient(self.hwnd, &mut p) };
        (p.x as f32, p.y as f32)
    }
    pub fn ease(&self, a: (f32, f32), b: (f32, f32)) -> Result<CubicBezierEasingFunction> {
        self.c.CreateCubicBezierEasingFunction(v2(a.0, a.1), v2(b.0, b.1))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn animate_v2(&self, on: &CompositionObject, prop: &HSTRING, from: Vector2, to: Vector2, delay: u32, dur: u32, ease: &CubicBezierEasingFunction) -> Result<()> {
        let a = self.c.CreateVector2KeyFrameAnimation()?;
        a.InsertKeyFrame(0., from)?;
        a.InsertKeyFrameWithEasingFunction(1., to, ease)?;
        a.SetDelayTime(ms(delay))?;
        a.SetDuration(ms(dur.max(1)))?;
        on.StartAnimation(prop, &a)
    }
    pub fn animate_color(&self, brush: &CompositionColorBrush, to: Argb, delay: u32, dur: u32, ease: Option<&CubicBezierEasingFunction>) -> Result<()> {
        let a = self.c.CreateColorKeyFrameAnimation()?;
        match ease {
            Some(e) => a.InsertKeyFrameWithEasingFunction(1., color(to), e)?,
            None => a.InsertKeyFrame(1., color(to))?,
        }
        a.SetDelayTime(ms(delay))?;
        a.SetDuration(ms(dur.max(1)))?;
        brush.StartAnimation(h!("Color"), &a)
    }
    pub fn fill(&self, visual: &SpriteVisual, x: f32, y: f32, w: f32, h: f32) -> Result<()> {
        visual.SetOffset(Vector3 { x, y, z: 0. })?;
        visual.SetSize(v2(w, h))
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        let _ = self.target.SetRoot(None);
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

/// Rounded box. The border, if any, is drawn inside.
pub struct Panel {
    pub visual: ShapeVisual,
    pub fill: CompositionColorBrush,
}
impl Panel {
    pub fn new(c: &Compositor, (w, h): (f32, f32), radius: f32, fill: Argb, border: Option<(Argb, f32)>) -> Result<Self> {
        let edge = border.map_or(0., |b| b.1);
        let rect = c.CreateRoundedRectangleGeometry()?;
        rect.SetOffset(v2(edge / 2., edge / 2.))?;
        rect.SetSize(v2(w - edge, h - edge))?;
        rect.SetCornerRadius(v2(radius, radius))?;
        let shape = c.CreateSpriteShapeWithGeometry(&rect)?;
        let fill = c.CreateColorBrushWithColor(color(fill))?;
        shape.SetFillBrush(&fill)?;
        if let Some((ink, width)) = border {
            shape.SetStrokeBrush(&c.CreateColorBrushWithColor(color(ink))?)?;
            shape.SetStrokeThickness(width)?;
        }
        let visual = c.CreateShapeVisual()?;
        visual.SetSize(v2(w, h))?;
        visual.Shapes()?.Append(&shape)?;
        Ok(Self { visual, fill })
    }
}

/// Solid color everywhere except a round hole; used by both spotlight effects.
pub struct Hole {
    pub gradient: CompositionRadialGradientBrush,
    pub inner: CompositionColorGradientStop,
    pub visual: SpriteVisual,
}

impl Hole {
    pub fn new(c: &Compositor, dim: Argb) -> Result<Self> {
        let gradient = c.CreateRadialGradientBrush()?;
        gradient.SetMappingMode(CompositionMappingMode::Absolute)?;
        let clear = Color::default();
        let stops = gradient.ColorStops()?;
        let stop = |offset, col| c.CreateColorGradientStopWithOffsetAndColor(offset, col);
        let inner = stop(0.99, clear)?;
        stops.Append(&stop(0., clear)?)?;
        stops.Append(&inner)?;
        stops.Append(&stop(1., Color { A: 255, R: 255, G: 255, B: 255 })?)?;
        let mask = c.CreateMaskBrush()?;
        mask.SetSource(&c.CreateColorBrushWithColor(color(dim))?)?;
        mask.SetMask(&gradient)?;
        let visual = c.CreateSpriteVisual()?;
        visual.SetRelativeSizeAdjustment(v2(1., 1.))?;
        visual.SetBrush(&mask)?;
        Ok(Self { gradient, inner, visual })
    }
    pub fn center(&self, (x, y): (f32, f32)) -> Result<()> {
        self.gradient.SetEllipseCenter(v2(x, y))
    }
    pub fn radius(&self, r: f32) -> Result<()> {
        self.gradient.SetEllipseRadius(v2(r, r))?;
        // Keep the soft edge about one pixel wide.
        self.inner.SetOffset(1. - (1. / r.max(1.)).min(0.25))
    }
}

#[implement(IGeometrySource2D, IGeometrySource2DInterop)]
struct Outline(ID2D1Geometry);
impl IGeometrySource2D_Impl for Outline_Impl {}
impl IGeometrySource2DInterop_Impl for Outline_Impl {
    fn GetGeometry(&self) -> Result<ID2D1Geometry> {
        Ok(self.0.clone())
    }
    fn TryGetGeometryUsingFactory(&self, _: Ref<ID2D1Factory>) -> Result<ID2D1Geometry> {
        Err(E_NOTIMPL.into())
    }
}

/// One line of text drawn as vector shapes, so it needs no bitmaps. Emoji are not supported.
pub struct Text {
    pub visual: ShapeVisual,
    pub brush: CompositionColorBrush,
    pub width: f32,
    pub height: f32,
}

impl Text {
    /// `size` in pixels, `weight` as in fonts (400 normal, 600 semibold). Longer texts end in "…".
    pub fn new(c: &Compositor, text: &str, size: f32, weight: i32, ink: Argb, max_width: f32) -> Result<Self> {
        Self::with_font(c, w!("Segoe UI"), text, size, weight, ink, max_width)
    }
    /// Symbol of Windows' icon font.
    pub fn icon(c: &Compositor, symbol: char, size: f32, ink: Argb) -> Result<Self> {
        let font = sys::wide(crate::win::icon_font());
        Self::with_font(c, PCWSTR(font.as_ptr()), symbol.encode_utf8(&mut [0; 4]), size, 400, ink, f32::MAX)
    }
    fn with_font(c: &Compositor, font: PCWSTR, text: &str, size: f32, weight: i32, ink: Argb, max_width: f32) -> Result<Self> {
        // Outlines have whole coordinates, so take them from a larger font.
        const K: f32 = 8.;
        const MOVE: u8 = 6;
        const BEZIER: u8 = 4;
        let mut text: Vec<u16> = text.encode_utf16().collect();
        let (points, kinds, extent) = unsafe {
            let dc = CreateCompatibleDC(None);
            let font = CreateFontW(-(size * K) as i32, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, DEFAULT_QUALITY, 0, font);
            let old = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            let mut extent = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &text, &mut extent);
            if extent.cx as f32 > max_width * K {
                let dots = "…".encode_utf16().next().unwrap();
                text.push(dots);
                while text.len() > 1 && extent.cx as f32 > max_width * K {
                    text.pop();
                    *text.last_mut().unwrap() = dots;
                    let _ = GetTextExtentPoint32W(dc, &text, &mut extent);
                }
            }
            let _ = BeginPath(dc);
            let _ = TextOutW(dc, 0, 0, &text);
            let _ = EndPath(dc);
            let n = GetPath(dc, None, None, 0).max(0);
            let (mut points, mut kinds) = (vec![POINT::default(); n as usize], vec![0u8; n as usize]);
            GetPath(dc, Some(points.as_mut_ptr()), Some(kinds.as_mut_ptr()), n);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            let _ = DeleteDC(dc);
            (points, kinds, extent)
        };
        let at = |i: usize| v2(points[i].x as f32 / K, points[i].y as f32 / K);
        let geometry = unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let path = factory.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.SetFillMode(D2D1_FILL_MODE_WINDING);
            let (mut open, mut i) = (false, 0);
            while i < points.len() {
                // The lowest bit only says that the figure ends here.
                match kinds[i] & !1 {
                    MOVE => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        }
                        sink.BeginFigure(at(i), D2D1_FIGURE_BEGIN_FILLED);
                        open = true;
                    }
                    BEZIER if i + 2 < points.len() => {
                        sink.AddBeziers(&[D2D1_BEZIER_SEGMENT { point1: at(i), point2: at(i + 1), point3: at(i + 2) }]);
                        i += 2;
                    }
                    _ => sink.AddLines(&[at(i)]),
                }
                i += 1;
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            }
            sink.Close()?;
            path
        };
        let source: IGeometrySource2D = Outline(geometry.cast()?).into();
        let shape = c.CreateSpriteShapeWithGeometry(&c.CreatePathGeometryWithPath(&CompositionPath::Create(&source)?)?)?;
        let brush = c.CreateColorBrushWithColor(color(ink))?;
        shape.SetFillBrush(&brush)?;
        let visual = c.CreateShapeVisual()?;
        let (width, height) = (extent.cx as f32 / K, extent.cy as f32 / K);
        visual.SetSize(v2(width, height))?;
        visual.Shapes()?.Append(&shape)?;
        Ok(Self { visual, brush, width, height })
    }
}
