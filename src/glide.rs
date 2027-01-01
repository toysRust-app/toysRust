//! Gliding cursor of Mouse Pointer Crosshairs: a vertical line sweeps the screen, the hotkey slows it
//! down and stops it, then a horizontal line does the same, and the last press clicks there.
//! Speeds are pixels per 200 ms, as in PowerToys.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    FastAcross,
    SlowAcross,
    FastDown,
    SlowDown,
}

#[derive(Clone, Debug)]
pub struct Glide {
    pub stage: Stage,
    pub fast: i32,
    pub slow: i32,
    /// Position relative to the top left corner of the screen.
    pub x: i32,
    pub y: i32,
    fraction: f64,
}

/// What the hotkey did.
#[derive(PartialEq, Eq, Debug)]
pub enum Press {
    Continue,
    /// Click at the current position and stop.
    Click,
}

impl Glide {
    /// Starts at the left edge, halfway down. Speeds are clamped to PowerToys' range.
    pub fn new(fast: i32, slow: i32, height: i32) -> Self {
        Self { stage: Stage::FastAcross, fast: fast.clamp(5, 60), slow: slow.clamp(5, 60), x: 0, y: height / 2, fraction: 0. }
    }
    pub fn press(&mut self) -> Press {
        self.stage = match self.stage {
            Stage::FastAcross => Stage::SlowAcross,
            Stage::SlowAcross => {
                (self.y, self.fraction) = (0, 0.);
                Stage::FastDown
            }
            Stage::FastDown => Stage::SlowDown,
            Stage::SlowDown => return Press::Click,
        };
        Press::Continue
    }
    /// Moves for the time elapsed. At the far edge it starts again from the near one, fast.
    pub fn tick(&mut self, ms: u64, width: i32, height: i32) {
        let speed = match self.stage {
            Stage::FastAcross | Stage::FastDown => self.fast,
            _ => self.slow,
        };
        self.fraction += speed as f64 * ms.min(1000) as f64 / 200.;
        let step = self.fraction as i32;
        self.fraction -= step as f64;
        let across = matches!(self.stage, Stage::FastAcross | Stage::SlowAcross);
        let (pos, size) = if across { (&mut self.x, width) } else { (&mut self.y, height) };
        *pos += step;
        if *pos >= size {
            *pos = 0;
            self.fraction = 0.;
            self.stage = if across { Stage::FastAcross } else { Stage::FastDown };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweeps_then_clicks() {
        let mut g = Glide::new(25, 5, 1000);
        assert_eq!((g.x, g.y, g.stage), (0, 500, Stage::FastAcross));
        // 25 px per 200 ms, in ticks of 10 ms: 1.25 px each.
        (0..4).for_each(|_| g.tick(10, 1920, 1000));
        assert_eq!(g.x, 5);
        g.tick(200, 1920, 1000);
        assert_eq!(g.x, 30);
        assert_eq!(g.press(), Press::Continue);
        g.tick(400, 1920, 1000);
        assert_eq!((g.x, g.stage), (40, Stage::SlowAcross));
        g.press();
        assert_eq!((g.x, g.y, g.stage), (40, 0, Stage::FastDown));
        g.tick(80, 1920, 1000);
        assert_eq!((g.x, g.y), (40, 10));
        g.press();
        assert_eq!(g.stage, Stage::SlowDown);
        assert_eq!(g.press(), Press::Click);
    }

    #[test]
    fn wraps_and_speeds_up_again() {
        let mut g = Glide::new(100, 1, 1000);
        assert_eq!((g.fast, g.slow), (60, 5));
        g.press();
        g.x = 1918;
        g.tick(200, 1920, 1000);
        assert_eq!((g.x, g.stage), (0, Stage::FastAcross));
        // A long pause (sleep, a busy PC) does not jump across the screen.
        g.tick(60_000, 1920, 1000);
        assert_eq!(g.x, 300);
    }
}
