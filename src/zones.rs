//! FancyZones layouts: where the zones are and which ones a point or an arrow key selects.
//! Pure ports of PowerToys' Layout, LayoutConfigurator and util; `tests/zones_oracle.rs` compares
//! them with what the original code answers.
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
    pub fn offset(&self, x: i32, y: i32) -> Self {
        Self::new(self.left + x, self.top + y, self.right + x, self.bottom + y)
    }
    pub fn union(&self, o: &Self) -> Self {
        Self::new(self.left.min(o.left), self.top.min(o.top), self.right.max(o.right), self.bottom.max(o.bottom))
    }
    fn area(&self) -> i32 {
        self.height().max(0).wrapping_mul(self.width().max(0))
    }
    fn valid(&self) -> bool {
        const MIN: i32 = -20;
        [self.left, self.top, self.right, self.bottom].iter().all(|v| *v >= MIN) && self.width() >= 0 && self.height() >= 0
    }
    fn center(&self) -> (i32, i32) {
        ((self.right + self.left) / 2, (self.top + self.bottom) / 2)
    }
}

/// Kept as the number its text form spells, so it needs no Win32 types.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, PartialOrd, Ord)]
pub struct Guid(pub u128);

impl Guid {
    /// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}`
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.strip_prefix('{')?.strip_suffix('}')?;
        let shape = s.len() == 36 && s.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() });
        shape.then(|| u128::from_str_radix(&s.replace('-', ""), 16).ok().map(Self))?
    }
    /// Memory layout of a Windows GUID, as stored in the registry.
    pub fn from_bytes(b: [u8; 16]) -> Self {
        let mut o = b;
        o[0..4].reverse();
        o[4..6].reverse();
        o[6..8].reverse();
        Self(u128::from_be_bytes(o))
    }
}
impl std::fmt::Display for Guid {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let h = format!("{:032X}", self.0);
        write!(f, "{{{}-{}-{}-{}-{}}}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Blank,
    Focus,
    Columns,
    Rows,
    Grid,
    PriorityGrid,
    Custom,
}

impl Kind {
    pub const ALL: [(Kind, &'static str); 7] = [
        (Kind::Blank, "blank"),
        (Kind::Focus, "focus"),
        (Kind::Columns, "columns"),
        (Kind::Rows, "rows"),
        (Kind::Grid, "grid"),
        (Kind::PriorityGrid, "priority-grid"),
        (Kind::Custom, "custom"),
    ];
    pub fn parse(s: &str) -> Self {
        Self::ALL.iter().find(|(_, n)| *n == s).map_or(Kind::Blank, |(k, _)| *k)
    }
    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(k, _)| *k == self).map_or("blank", |(_, n)| n)
    }
}

/// The layout chosen for a monitor. For custom ones the shape lives in `CustomLayout`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LayoutData {
    pub uuid: Guid,
    pub kind: Kind,
    pub show_spacing: bool,
    pub spacing: i32,
    pub zone_count: i32,
    pub radius: i32,
}

impl Default for LayoutData {
    fn default() -> Self {
        Self { uuid: Guid::default(), kind: Kind::PriorityGrid, show_spacing: true, spacing: 16, zone_count: 3, radius: 20 }
    }
}

pub(crate) fn int(v: &Value) -> Option<i32> {
    v.as_f64().map(|v| v as i32)
}

impl LayoutData {
    /// `strict`: every field but the radius is required, as in applied-layouts.json.
    pub fn from_json(v: &Value, strict: bool) -> Option<Self> {
        let d = Self::default();
        let need = |field: Option<i32>, default: i32| if strict { field } else { Some(field.unwrap_or(default)) };
        let uuid = match v["uuid"].as_str() {
            None | Some("") if !strict => Guid::default(),
            s => Guid::parse(s?)?,
        };
        Some(Self {
            uuid,
            kind: Kind::parse(v["type"].as_str()?),
            show_spacing: v["show-spacing"].as_bool().or((!strict).then_some(d.show_spacing))?,
            spacing: need(int(&v["spacing"]), d.spacing)?,
            zone_count: need(int(&v["zone-count"]), d.zone_count)?,
            radius: int(&v["sensitivity-radius"]).unwrap_or(d.radius),
        })
    }
    pub fn to_json(&self) -> Value {
        json!({"uuid": self.uuid.to_string(), "type": self.kind.name(), "show-spacing": self.show_spacing, "spacing": self.spacing,
            "zone-count": self.zone_count, "sensitivity-radius": self.radius})
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Shape {
    /// Percentages are in hundredths; equal numbers in neighbouring cells form one zone.
    Grid { rows: Vec<i32>, columns: Vec<i32>, map: Vec<Vec<i32>> },
    /// Free rectangles (x, y, width, height) drawn on a work area of the given size, in 96-dpi units.
    Canvas { size: (i32, i32), zones: Vec<[i32; 4]> },
}

#[derive(Clone, PartialEq, Debug)]
pub struct CustomLayout {
    pub name: String,
    pub shape: Shape,
    pub data: LayoutData,
}

impl CustomLayout {
    pub fn from_json(v: &Value) -> Option<Self> {
        let info = &v["info"];
        let ints = |v: &Value| v.as_array()?.iter().map(int).collect::<Option<Vec<_>>>();
        let d = LayoutData::default();
        let mut data = LayoutData { uuid: Guid::parse(v["uuid"].as_str()?)?, kind: Kind::Custom, radius: int(&info["sensitivity-radius"]).unwrap_or(d.radius), ..d };
        let shape = match v["type"].as_str()? {
            "grid" => {
                let (rows, columns) = (ints(&info["rows-percentage"])?, ints(&info["columns-percentage"])?);
                let map = info["cell-child-map"].as_array()?.iter().map(ints).collect::<Option<Vec<_>>>()?;
                let fits = int(&info["rows"])? as usize == rows.len() && int(&info["columns"])? as usize == columns.len();
                if !fits || map.len() != rows.len() || map.iter().any(|r| r.len() != columns.len()) {
                    return None;
                }
                data.show_spacing = info["show-spacing"].as_bool().unwrap_or(d.show_spacing);
                data.spacing = int(&info["spacing"]).unwrap_or(d.spacing);
                data.zone_count = map.iter().flatten().fold(0, |a, b| a.max(*b)).saturating_add(1);
                Shape::Grid { rows, columns, map }
            }
            "canvas" => {
                let zone = |z: &Value| Some([int(&z["X"])?, int(&z["Y"])?, int(&z["width"])?, int(&z["height"])?]);
                let zones = info["zones"].as_array()?.iter().map(zone).collect::<Option<Vec<_>>>()?;
                data.zone_count = zones.len() as i32;
                Shape::Canvas { size: (int(&info["ref-width"])?, int(&info["ref-height"])?), zones }
            }
            _ => return None,
        };
        Some(Self { name: v["name"].as_str()?.into(), shape, data })
    }
    /// An entry of custom-layouts.json.
    pub fn to_json(&self) -> Value {
        let d = &self.data;
        let (kind, info) = match &self.shape {
            Shape::Grid { rows, columns, map } => ("grid", json!({"rows": rows.len(), "columns": columns.len(), "rows-percentage": rows, "columns-percentage": columns,
                "cell-child-map": map, "show-spacing": d.show_spacing, "spacing": d.spacing, "sensitivity-radius": d.radius})),
            Shape::Canvas { size, zones } => {
                let zones: Vec<Value> = zones.iter().map(|z| json!({"X": z[0], "Y": z[1], "width": z[2], "height": z[3]})).collect();
                ("canvas", json!({"ref-width": size.0, "ref-height": size.1, "zones": zones, "sensitivity-radius": d.radius}))
            }
        };
        json!({"uuid": d.uuid.to_string(), "name": self.name, "type": kind, "info": info})
    }
}

pub type ZoneSet = Vec<usize>;

/// Which zone wins where several overlap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overlap {
    Smallest,
    Largest,
    Positional,
    ClosestCenter,
}
impl Overlap {
    pub fn from_index(i: i32) -> Self {
        [Self::Smallest, Self::Largest, Self::Positional, Self::ClosestCenter].get(i as usize).copied().unwrap_or(Self::Smallest)
    }
}

/// A layout computed for one work area; rectangles are relative to its top left corner.
#[derive(Clone, PartialEq, Debug)]
pub struct Layout {
    pub data: LayoutData,
    pub zones: BTreeMap<usize, Rect>,
}

const FULL: i32 = 10_000;

fn grid(w: i32, h: i32, rows: &[i32], columns: &[i32], map: &[Vec<i32>], spacing: i32) -> BTreeMap<usize, Rect> {
    // Running totals, so that the sizes add up exactly to the work area.
    let cuts = |parts: &[i32], total: i32| {
        let mut sum = 0i32;
        std::iter::once(0).chain(parts.iter().map(|p| { sum = sum.wrapping_add(*p); sum.wrapping_mul(total) / FULL })).collect::<Vec<_>>()
    };
    let (ys, xs) = (cuts(rows, h), cuts(columns, w));
    let mut zones = BTreeMap::new();
    for row in 0..rows.len() {
        for col in 0..columns.len() {
            let id = map[row][col];
            if (row > 0 && map[row - 1][col] == id) || (col > 0 && map[row][col - 1] == id) {
                continue;
            }
            let last_row = (row..rows.len()).take_while(|r| map[*r][col] == id).last().unwrap();
            let last_col = (col..columns.len()).take_while(|c| map[row][*c] == id).last().unwrap();
            let gap = |edge: bool| if edge { spacing } else { spacing / 2 };
            let r = Rect::new(
                xs[col] + gap(col == 0),
                ys[row] + gap(row == 0),
                xs[last_col + 1] - gap(last_col + 1 == columns.len()),
                ys[last_row + 1] - gap(last_row + 1 == rows.len()),
            );
            // One bad zone invalidates the whole layout.
            if id < 0 || !r.valid() || zones.insert(id as usize, r).is_some() {
                return BTreeMap::new();
            }
        }
    }
    zones
}

/// Rows, columns and cell map, as in `Shape::Grid`.
type Cells = (Vec<i32>, Vec<i32>, Vec<Vec<i32>>);

fn split(n: i32) -> Vec<i32> {
    (0..n).map(|i| FULL * (i + 1) / n - FULL * i / n).collect()
}

fn even_cells(count: i32) -> Cells {
    let rows = (1..).take_while(|r| count / r >= *r).last().unwrap_or(1);
    let columns = (count + rows - 1) / rows;
    let map = (0..rows).map(|r| (0..columns).map(|c| (r * columns + c).min(count - 1)).collect()).collect();
    (split(rows), split(columns), map)
}

fn priority_cells(count: i32) -> Cells {
    const THIRDS: [i32; 3] = [3333, 3334, 3333];
    let (rows, columns, map): (&[i32], &[i32], &[&[i32]]) = match count {
        1 => (&[FULL], &[FULL], &[&[0]]),
        2 => (&[FULL], &[6667, 3333], &[&[0, 1]]),
        3 => (&[FULL], &[2500, 5000, 2500], &[&[0, 1, 2]]),
        4 => (&[5000, 5000], &[2500, 5000, 2500], &[&[0, 1, 2], &[0, 1, 3]]),
        5 => (&[5000, 5000], &[2500, 5000, 2500], &[&[0, 1, 2], &[3, 1, 4]]),
        6 => (&THIRDS, &[2500, 5000, 2500], &[&[0, 1, 2], &[0, 1, 3], &[4, 1, 5]]),
        7 => (&THIRDS, &[2500, 5000, 2500], &[&[0, 1, 2], &[3, 1, 4], &[5, 1, 6]]),
        8 => (&THIRDS, &[2500; 4], &[&[0, 1, 2, 3], &[4, 1, 2, 5], &[6, 1, 2, 7]]),
        9 => (&THIRDS, &[2500; 4], &[&[0, 1, 2, 3], &[4, 1, 2, 5], &[6, 1, 7, 8]]),
        10 => (&THIRDS, &[2500; 4], &[&[0, 1, 2, 3], &[4, 1, 5, 6], &[7, 1, 8, 9]]),
        11 => (&THIRDS, &[2500; 4], &[&[0, 1, 2, 3], &[4, 1, 5, 6], &[7, 8, 9, 10]]),
        _ => return even_cells(count),
    };
    (rows.to_vec(), columns.to_vec(), map.iter().map(|r| r.to_vec()).collect())
}

/// The grid behind a template of `count` zones, to draw it or to make a custom layout out of it.
pub fn template_grid(kind: Kind, count: i32) -> Option<Shape> {
    let count = count.clamp(1, 128);
    let (rows, columns, map) = match kind {
        Kind::Columns => (split(1), split(count), vec![(0..count).collect()]),
        Kind::Rows => (split(count), split(1), (0..count).map(|i| vec![i]).collect()),
        Kind::Grid => even_cells(count),
        Kind::PriorityGrid => priority_cells(count),
        _ => return None,
    };
    Some(Shape::Grid { rows, columns, map })
}

/// Zones 0, 1, 2…; empty if any of them is invalid.
fn numbered(rects: impl Iterator<Item = Rect>) -> BTreeMap<usize, Rect> {
    rects.enumerate().map(|(i, r)| r.valid().then_some((i, r))).collect::<Option<_>>().unwrap_or_default()
}

impl Layout {
    /// `custom` is the shape of `data.uuid`, needed only for custom layouts.
    pub fn new(data: LayoutData, custom: Option<&Shape>, w: i32, h: i32, dpi: u32) -> Self {
        // More zones than the window property can record are never valid.
        let n = data.zone_count.min(128);
        let s = if data.show_spacing { data.spacing } else { 0 };
        let usable = w != 0 && h != 0 && n >= 0;
        let zones = match data.kind {
            _ if !usable => BTreeMap::new(),
            Kind::Blank => BTreeMap::new(),
            Kind::Focus => {
                let step = if n <= 1 { 0 } else { 50 };
                let first = Rect::new(100, 100, 100 + (w as f64 * 0.4) as i32, 100 + (h as f64 * 0.4) as i32);
                numbered((0..n).map(|i| first.offset(i * step, i * step)))
            }
            Kind::Columns if n > 0 => {
                let total = w - s * (n + 1);
                numbered((0..n).scan(s, |left, i| {
                    let r = Rect::new(*left, s, *left + (i + 1) * total / n - i * total / n, h - s);
                    *left = r.right + s;
                    Some(r)
                }))
            }
            Kind::Rows if n > 0 => {
                let total = h - s * (n + 1);
                numbered((0..n).scan(s, |top, i| {
                    let r = Rect::new(s, *top, w - s, *top + (i + 1) * total / n - i * total / n);
                    *top = r.bottom + s;
                    Some(r)
                }))
            }
            Kind::Grid | Kind::PriorityGrid if n > 0 => match template_grid(data.kind, n) {
                Some(Shape::Grid { rows, columns, map }) => grid(w, h, &rows, &columns, &map, s),
                _ => BTreeMap::new(),
            },
            Kind::Custom => match custom {
                Some(Shape::Grid { rows, columns, map }) => grid(w, h, rows, columns, map, s),
                Some(Shape::Canvas { size, zones }) => {
                    let dpi = dpi as f32;
                    let (w, h) = (w as f32 * 96. / dpi, h as f32 * 96. / dpi);
                    numbered(zones.iter().take(128).map(|z| {
                        let x = |v: i32| v as f32 * w / size.0 as f32 * dpi / 96.;
                        let y = |v: i32| v as f32 * h / size.1 as f32 * dpi / 96.;
                        Rect::new(x(z[0]) as i32, y(z[1]) as i32, (x(z[0]) + x(z[2])) as i32, (y(z[1]) + y(z[3])) as i32)
                    }))
                }
                None => BTreeMap::new(),
            },
            _ => BTreeMap::new(),
        };
        Self { data, zones }
    }

    /// Zones under a point; more than one when it is near a shared border.
    pub fn at(&self, x: i32, y: i32, rule: Overlap) -> ZoneSet {
        let radius = self.data.radius;
        let near = |r: &Rect| r.left - radius <= x && x <= r.right + radius && r.top - radius <= y && y <= r.bottom + radius;
        let inside = |r: &Rect| r.left <= x && x < r.right && r.top <= y && y < r.bottom;
        let hit: Vec<(usize, Rect)> = self.zones.iter().filter(|(_, r)| near(r)).map(|(i, r)| (*i, *r)).collect();
        if hit.len() == 1 && !self.zones.values().any(inside) {
            return vec![];
        }
        let overlap = |a: &Rect, b: &Rect| a.top.max(b.top) + radius < a.bottom.min(b.bottom) && a.left.max(b.left) + radius < a.right.min(b.right);
        if !hit.iter().enumerate().any(|(i, a)| hit[i + 1..].iter().any(|b| overlap(&a.1, &b.1))) {
            return hit.iter().map(|z| z.0).collect();
        }
        let best = |better: &dyn Fn(&Rect, &Rect) -> bool| hit.iter().skip(1).fold(hit[0], |a, b| if better(&b.1, &a.1) { *b } else { a }).0;
        let chosen = match rule {
            Overlap::Smallest => best(&|a, b| a.area() < b.area()),
            Overlap::Largest => best(&|a, b| a.area() > b.area()),
            Overlap::Positional => {
                let grow = |r: &Rect| Rect::new(r.left - radius / 2, r.top - radius / 2, r.right + radius / 2, r.bottom + radius / 2);
                let o = hit.iter().map(|z| grow(&z.1)).reduce(|a, b| Rect::new(a.left.max(b.left), a.top.max(b.top), a.right.min(b.right), a.bottom.min(b.bottom))).unwrap();
                let (w, h) = (o.width().max(1), o.height().max(1));
                let (pos, size) = if h > w { (y - o.top, h) } else { (x - o.left, w) };
                // Unsigned in the original: a point before the overlap selects the last zone.
                let i = (pos as i64 as u64).wrapping_mul(hit.len() as u64) / size as u64;
                hit[(i as i64).clamp(0, hit.len() as i64 - 1) as usize].0
            }
            Overlap::ClosestCenter => {
                let d = |a: (i32, i32), b: (i32, i32)| (a.0 - b.0).wrapping_mul(a.0 - b.0).wrapping_add((a.1 - b.1).wrapping_mul(a.1 - b.1));
                best(&|a, b| if d(a.center(), b.center()) > 75 { d(a.center(), (x, y)) < d(b.center(), (x, y)) } else { a.area() < b.area() })
            }
        };
        vec![chosen]
    }

    /// Rectangle around the given zones.
    pub fn bounds(&self, zones: &[usize]) -> Rect {
        zones.iter().filter_map(|z| self.zones.get(z)).copied().reduce(|a, b| a.union(&b)).unwrap_or_default()
    }

    /// Every zone inside the rectangle around both sets.
    pub fn range(&self, a: &[usize], b: &[usize]) -> ZoneSet {
        let all: ZoneSet = a.iter().chain(b).copied().filter(|z| self.zones.contains_key(z)).collect();
        if all.is_empty() {
            return vec![];
        }
        let o = self.bounds(&all);
        self.zones.iter().filter(|(_, r)| o.left <= r.left && r.right <= o.right && o.top <= r.top && r.bottom <= o.bottom).map(|(i, _)| *i).collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arrow {
    Left,
    Up,
    Right,
    Down,
}

/// Index of the rectangle that an arrow key leads to from `from`.
pub fn next_by_position(arrow: Arrow, from: &Rect, rects: &[Rect]) -> Option<usize> {
    const ECCENTRICITY: f64 = 2.;
    let center = |r: &Rect| (0.5 * r.left as f64 + 0.5 * r.right as f64, 0.5 * r.top as f64 + 0.5 * r.bottom as f64);
    let (dx, dy) = match arrow {
        Arrow::Left => (-1., 0.),
        Arrow::Up => (0., -1.),
        Arrow::Right => (1., 0.),
        Arrow::Down => (0., 1.),
    };
    let start = center(from);
    let mut best = (1e100, None);
    for (i, r) in rects.iter().enumerate() {
        let c = center(r);
        // The small offset tells apart zones with the same center.
        let (x, y) = (c.0 + 0.001 * (i + 1) as f64 - start.0, c.1 - start.1);
        let along = dx * x + dy * y;
        let tan = (along / x.hypot(y)).acos().tan().abs();
        if along <= 0. || tan > 10. {
            continue;
        }
        // Distance to an ellipse stretched along the arrow, so aligned zones win.
        let d = along / (2. * ECCENTRICITY / (1. + ECCENTRICITY * ECCENTRICITY * tan * tan));
        if d.is_finite() && d < best.0 {
            best = (d, Some(i));
        }
    }
    best.1
}

/// Moves the starting point to the opposite side of `area`, to wrap around.
pub fn wrap_around(arrow: Arrow, r: &Rect, area: &Rect) -> Rect {
    match arrow {
        Arrow::Up => r.offset(0, area.height()),
        Arrow::Down => r.offset(0, -area.height()),
        Arrow::Left => r.offset(area.width(), 0),
        Arrow::Right => r.offset(-area.width(), 0),
    }
}

/// Reading order of the monitors, as indexes into `rects`.
pub fn order_monitors(rects: &[Rect]) -> Vec<usize> {
    let blocks = |i: usize, j: usize| i != j && rects[i].top < rects[j].bottom && rects[i].left < rects[j].right;
    let mut left: Vec<usize> = (0..rects.len()).collect();
    let mut order = vec![];
    while !left.is_empty() {
        let free: Vec<usize> = left.iter().copied().filter(|j| !left.iter().any(|i| blocks(*i, *j))).collect();
        let from = if free.is_empty() { &left } else { &free };
        let next = *from.iter().min_by_key(|i| (rects[**i].top, rects[**i].left)).unwrap();
        left.retain(|i| *i != next);
        order.push(next);
    }
    order
}

/// The two window properties that record the zones of a snapped window (0-63 and 64-127).
pub fn to_mask(zones: &[usize]) -> [u64; 2] {
    let mut m = [0; 2];
    zones.iter().filter(|z| **z < 128).for_each(|z| m[z / 64] |= 1 << (z % 64));
    m
}
pub fn from_mask(m: [u64; 2]) -> ZoneSet {
    (0..128).filter(|z| m[z / 64] >> (z % 64) & 1 == 1).collect()
}
