//! A small plate with an icon and a text near an edge of the screen, over everything and out of the
//! way of the mouse.
use crate::{comp::*, settings::Argb, sys};
use windows::{
    Win32::{Foundation::*, UI::WindowsAndMessaging::*},
    core::{Interface, Result, h},
};
use windows_numerics::Vector3;

const BACK: Argb = Argb { a: 0xE6, r: 0x20, g: 0x20, b: 0x20 };
const EDGE: Argb = Argb { a: 0x40, r: 0xFF, g: 0xFF, b: 0xFF };
pub const INK: Argb = Argb::rgb(0xFFFFFF);
/// From the edge of the screen, at 96 dpi.
const MARGIN: f32 = 24.;

/// The top left corner of a plate of this size. The places go from left to right, first above and then below.
fn position(place: i32, area: RECT, (w, h): (i32, i32), margin: i32) -> (i32, i32) {
    let x = match place % 3 {
        0 => area.left + margin,
        1 => (area.left + area.right - w) / 2,
        _ => area.right - margin - w,
    };
    (x, if place < 3 { area.top + margin } else { area.bottom - margin - h })
}

pub struct Plate {
    overlay: Overlay,
}

impl Plate {
    pub fn new() -> Result<Self> {
        Ok(Self { overlay: Overlay::new(RECT::default())? })
    }
    /// Shows this instead of what it had, on the screen of the pointer. `size` is that of the text at 96 dpi.
    pub fn show(&self, icon: Option<(char, Argb)>, text: &str, size: f32, place: i32) -> Result<()> {
        let screen = sys::Monitor::at(sys::cursor());
        let (s, c, root) = (screen.scale, &self.overlay.c, &self.overlay.root);
        let room = (screen.work.right - screen.work.left) as f32 - 2. * (MARGIN + size) * s;
        let mut parts = vec![];
        if let Some((symbol, ink)) = icon {
            parts.push(Text::icon(c, symbol, size * 1.25 * s, ink)?);
        }
        if !text.is_empty() {
            parts.push(Text::new(c, text, size * s, 600, INK, room)?);
        }
        let (gap, pad) = (size * 0.6 * s, size * 0.8 * s);
        let wide = parts.iter().map(|p| p.width + gap).sum::<f32>() - gap + 2. * pad;
        let high = size * 2.4 * s;
        let (w, h) = (wide.max(high).ceil(), high.ceil());
        root.StopAnimation(h!("Opacity"))?;
        root.SetOpacity(1.)?;
        let all = root.Children()?;
        all.RemoveAll()?;
        all.InsertAtTop(&Panel::new(c, (w, h), 8. * s, BACK, Some((EDGE, s)))?.visual)?;
        let mut x = pad + (w - wide.max(1.)) / 2.;
        for p in &parts {
            p.visual.SetOffset(Vector3 { x, y: (h - p.height) / 2., z: 0. })?;
            all.InsertAtTop(&p.visual)?;
            x += p.width + gap;
        }
        let (left, top) = position(place, screen.work, (w as i32, h as i32), (MARGIN * s) as i32);
        unsafe { SetWindowPos(self.overlay.hwnd, Some(HWND_TOPMOST), left, top, w as i32, h as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW) }
    }
    /// Fades out in this time. Whoever has it drops it afterwards.
    pub fn fade(&self, time: u32) -> Result<()> {
        let a = self.overlay.c.CreateScalarKeyFrameAnimation()?;
        a.InsertKeyFrame(1., 0.)?;
        a.SetDuration(ms(if animations() { time } else { 1 }))?;
        self.overlay.root.cast::<windows::UI::Composition::CompositionObject>()?.StartAnimation(h!("Opacity"), &a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_place_is_inside_the_screen() {
        // A screen on the left of the main one.
        let area = RECT { left: -1000, top: 100, right: 0, bottom: 900 };
        let at = |place| position(place, area, (200, 50), 20);
        assert_eq!([at(0), at(1), at(2)], [(-980, 120), (-600, 120), (-220, 120)]);
        assert_eq!([at(3), at(4), at(5)], [(-980, 830), (-600, 830), (-220, 830)]);
    }

    /// Saves what some plates look like in the target folder, drawn off screen.
    #[test]
    #[ignore = "needs a desktop: opens windows off screen"]
    fn capture_plates() {
        use crate::settings_ui::tests::capture::{picture, target};
        use windows::Win32::{Graphics::Dwm::DwmFlush, System::Com::*};
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        sys::create_host().unwrap();
        for (name, icon, text, size) in [("keys", None, "Ctrl + Shift + P  ×2", 28.), ("mic", Some(('\u{F781}', Argb::rgb(0xFF6B70))), "Micrófono silenciado", 14.), ("mic-icon", Some(('\u{F781}', Argb::rgb(0xFF6B70))), "", 14.), ("audio", Some(('\u{E767}', INK)), "Headphones (USB Audio)", 14.), ("arrow", None, "Win + ←", 28.)] {
            let p = Plate::new().unwrap();
            p.show(icon, text, size, 100_000).unwrap_or_else(|e| panic!("{e}"));
            unsafe {
                let _ = SetWindowPos(p.overlay.hwnd, None, -20_000, 0, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER);
                for _ in 0..30 {
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&m);
                    }
                    let _ = DwmFlush();
                }
                std::fs::write(target().join(format!("capture-plate-{name}.bmp")), picture(p.overlay.hwnd)).unwrap();
            }
        }
    }
}
