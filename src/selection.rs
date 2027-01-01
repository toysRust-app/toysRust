//! A rectangle being drawn with the mouse.
use windows::Win32::Foundation::{POINT, RECT};

#[derive(Clone, Copy)]
pub struct Selection {
    /// Where it has to stay.
    area: RECT,
    anchor: POINT,
    last: POINT,
    pub rect: RECT,
}

impl Selection {
    pub fn new(area: RECT, at: POINT) -> Self {
        Self { area, anchor: at, last: at, rect: RECT { left: at.x, top: at.y, right: at.x, bottom: at.y } }
    }
    pub fn size(&self) -> (i32, i32) {
        (self.rect.right - self.rect.left, self.rect.bottom - self.rect.top)
    }
    pub fn resize(&mut self, to: POINT) {
        let (a, b, area) = (self.anchor, to, self.area);
        let side = |a: i32, b: i32, low: i32, high: i32| (a.min(b).clamp(low, high), a.max(b).clamp(low, high));
        let ((left, right), (top, bottom)) = (side(a.x, b.x, area.left, area.right), side(a.y, b.y, area.top, area.bottom));
        self.rect = RECT { left, top, right, bottom };
        self.last = to;
    }
    /// Moves it as much as the pointer has moved.
    pub fn shift(&mut self, to: POINT) {
        let ((w, h), area) = (self.size(), self.area);
        let left = (self.rect.left + to.x - self.last.x).clamp(area.left, area.right - w);
        let top = (self.rect.top + to.y - self.last.y).clamp(area.top, area.bottom - h);
        self.anchor.x += left - self.rect.left;
        self.anchor.y += top - self.rect.top;
        self.rect = RECT { left, top, right: left + w, bottom: top + h };
        self.last = to;
    }
}

pub fn contains(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_inside_and_keeps_its_anchor() {
        let p = |x, y| POINT { x, y };
        let mut s = Selection::new(RECT { left: -100, top: 0, right: 100, bottom: 50 }, p(10, 10));
        s.resize(p(30, 40));
        assert_eq!((s.rect.left, s.rect.top, s.size()), (10, 10, (20, 30)));
        s.shift(p(35, 60)); // 5 to the right; only 10 fit below
        assert_eq!((s.rect.left, s.rect.top, s.size()), (15, 20, (20, 30)));
        s.resize(p(-300, 25)); // from the anchor, now (15, 20)
        assert_eq!((s.rect.left, s.rect.top, s.size()), (-100, 20, (115, 5)));
    }
}
