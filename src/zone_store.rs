//! FancyZones' data files, in PowerToys' own format. No Win32 here.
use crate::{settings::Store, zones::{CustomLayout, Guid, Kind, LayoutData, ZoneSet, int}};
use serde_json::{Value, json};
use std::{collections::BTreeMap, io, path::{Path, PathBuf}};

/// A monitor on a virtual desktop.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct AreaId {
    pub device: String,
    pub instance: String,
    pub number: i32,
    pub serial: String,
    pub desktop: Guid,
}

impl AreaId {
    /// PowerToys' idea of "the same place": ports and serial numbers are not always reported alike.
    pub fn same(&self, o: &Self) -> bool {
        let serials_differ = !self.serial.is_empty() && !o.serial.is_empty() && self.serial != o.serial;
        self.desktop == o.desktop && !serials_differ && self.device == o.device && (self.instance == o.instance || self.number == o.number)
    }
    fn from_json(v: &Value) -> Option<Self> {
        let v = &v["device"];
        let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let mut id = Self { device: v["monitor"].as_str()?.into(), instance: text("monitor-instance"), number: int(&v["monitor-number"]).unwrap_or(0), serial: text("serial-number"), desktop: Guid::parse(v["virtual-desktop"].as_str()?)? };
        if id.instance.is_empty() {
            // Older files have both parts in one field.
            id.number = 0;
            if let Some((device, instance)) = id.device.clone().split_once('#') {
                (id.device, id.instance) = (device.into(), instance.into());
            }
        }
        Some(id)
    }
    fn to_json(&self) -> Value {
        json!({"monitor": self.device, "monitor-instance": self.instance, "serial-number": self.serial, "monitor-number": self.number, "virtual-desktop": self.desktop.to_string()})
    }
}

/// Where a program was last snapped.
#[derive(Clone, PartialEq, Debug)]
pub struct Last {
    pub area: AreaId,
    pub layout: Guid,
    pub zones: ZoneSet,
    /// Snapped window of each running instance: (process, window).
    pub windows: Vec<(u32, isize)>,
}

const APPLIED: &str = "applied-layouts.json";
const CUSTOM: &str = "custom-layouts.json";
const HOTKEYS: &str = "layout-hotkeys.json";
const DEFAULTS: &str = "default-layouts.json";
const HISTORY: &str = "app-zone-history.json";
const DESKTOP: &str = "last-used-virtual-desktop.json";
const TEMPLATES: &str = "layout-templates.json";

/// The templates, in the order of layout-templates.json.
pub const TEMPLATE_KINDS: [Kind; 6] = [Kind::Blank, Kind::Focus, Kind::Columns, Kind::Rows, Kind::Grid, Kind::PriorityGrid];

/// The entry of a place: that of its port, before one that only shares its number. Two equal monitors can swap numbers.
fn position<T>(list: &[T], id: &AreaId, area: impl Fn(&T) -> Option<&AreaId>) -> Option<usize> {
    let find = |port: bool| list.iter().position(|e| area(e).is_some_and(|a| a.same(id) && (!port || a.instance == id.instance)));
    find(true).or_else(|| find(false))
}

pub struct ZoneStore {
    dir: PathBuf,
    pub applied: Vec<(AreaId, LayoutData)>,
    pub custom: Vec<CustomLayout>,
    /// Digit -> custom layout.
    pub hotkeys: BTreeMap<i32, Guid>,
    /// Layouts for new monitors: horizontal, vertical.
    defaults: [Option<LayoutData>; 2],
    pub history: BTreeMap<String, Vec<Last>>,
    pub last_desktop: Guid,
    /// The four watched files as last seen, to notice changes made by other programs.
    seen: [Value; 4],
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v[key].as_array().into_iter().flatten()
}

impl ZoneStore {
    pub fn new(dir: PathBuf) -> Self {
        let mut s = Self { dir, applied: vec![], custom: vec![], hotkeys: BTreeMap::new(), defaults: [None; 2], history: BTreeMap::new(), last_desktop: Guid::default(), seen: Default::default() };
        s.refresh();
        let read = |f: &str| Store::read(&s.dir.join(f)).unwrap_or(Value::Null);
        s.last_desktop = read(DESKTOP)["last-used-virtual-desktop"].as_str().and_then(Guid::parse).unwrap_or_default();
        let last = |v: &Value| {
            let zones = list(v, "zone-index-set").filter_map(|z| z.as_u64().map(|z| z as usize)).collect();
            Some(Last { area: AreaId::from_json(v)?, layout: Guid::parse(v["zoneset-uuid"].as_str()?)?, zones, windows: vec![] })
        };
        s.history = list(&read(HISTORY), "app-zone-history")
            .filter_map(|v| Some((v["app-path"].as_str()?.to_string(), list(v, "history").filter_map(last).collect::<Vec<_>>())))
            .filter(|(_, h)| !h.is_empty())
            .collect();
        s
    }
    pub fn path(&self, file: &str) -> PathBuf {
        self.dir.join(file)
    }
    /// Reads again the files that others edit. Returns whether any layout may have changed.
    pub fn refresh(&mut self) -> bool {
        let mut changed = false;
        // Cleared from the settings: what is remembered must not write it back.
        if Store::read(&self.dir.join(HISTORY)).is_ok_and(|v| v["app-zone-history"].as_array().is_some_and(Vec::is_empty)) {
            self.history.clear();
        }
        for (i, file) in [APPLIED, CUSTOM, HOTKEYS, DEFAULTS].iter().enumerate() {
            // Unreadable means it is being written: keep what we have, another notification follows.
            let Ok(v) = Store::read(&self.dir.join(file)) else { continue };
            if v == self.seen[i] {
                continue;
            }
            match i {
                0 => {
                    self.applied.clear();
                    for v in list(&v, "applied-layouts") {
                        if let (Some(id), Some(l)) = (AreaId::from_json(v), LayoutData::from_json(&v["applied-layout"], true))
                            && self.layout(&id).is_none()
                        {
                            self.applied.push((id, l));
                        }
                    }
                }
                1 => self.custom = list(&v, "custom-layouts").filter_map(CustomLayout::from_json).collect(),
                2 => self.hotkeys = list(&v, "layout-hotkeys").filter_map(|v| Some((int(&v["key"])?, Guid::parse(v["layout-id"].as_str()?)?))).collect(),
                _ => {
                    self.defaults = [None; 2];
                    for v in list(&v, "default-layouts") {
                        let vertical = v["monitor-configuration"] == "vertical";
                        self.defaults[vertical as usize] = LayoutData::from_json(&v["layout"], false);
                    }
                }
            }
            self.seen[i] = v;
            changed = true;
        }
        changed
    }
    pub fn save_applied(&mut self) -> io::Result<()> {
        let all: Vec<Value> = self.applied.iter().map(|(id, l)| json!({"device": id.to_json(), "applied-layout": l.to_json()})).collect();
        let v = json!({"applied-layouts": all});
        self.write(APPLIED, &v)?;
        self.seen[0] = v;
        Ok(())
    }
    fn save_history(&self) -> io::Result<()> {
        let one = |l: &Last| json!({"zone-index-set": l.zones, "device": l.area.to_json(), "zoneset-uuid": l.layout.to_string()});
        let all: Vec<Value> = self.history.iter().map(|(app, h)| json!({"app-path": app, "history": h.iter().map(one).collect::<Vec<_>>()})).collect();
        self.write(HISTORY, &json!({"app-zone-history": all}))
    }
    fn write(&self, file: &str, v: &Value) -> io::Result<()> {
        Store::write(Path::new(&self.dir.join(file)), v)
    }

    pub fn layout(&self, id: &AreaId) -> Option<LayoutData> {
        position(&self.applied, id, |e| Some(&e.0)).map(|i| self.applied[i].1)
    }
    pub fn set_layout(&mut self, id: &AreaId, l: LayoutData) {
        match position(&self.applied, id, |e| Some(&e.0)) {
            Some(i) => self.applied[i].1 = l,
            None => self.applied.push((id.clone(), l)),
        }
    }
    /// The layout of a monitor; a new one inherits it from the previous virtual desktop or the default.
    pub fn layout_or_default(&mut self, id: &AreaId, vertical: bool) -> io::Result<LayoutData> {
        let mut data = match self.layout(id) {
            Some(l) => l,
            None => {
                let before = AreaId { desktop: self.last_desktop, ..id.clone() };
                let vertical_default = LayoutData { kind: crate::zones::Kind::Rows, ..Default::default() };
                let default = self.defaults[vertical as usize].unwrap_or(if vertical { vertical_default } else { Default::default() });
                let l = self.layout(&before).unwrap_or(default);
                self.set_layout(id, l);
                self.save_applied()?;
                l
            }
        };
        // Spacing and zone count of a custom layout may have been edited after it was applied.
        if let Some(c) = self.custom(data.uuid).filter(|_| data.kind == crate::zones::Kind::Custom) {
            data = c.data;
        }
        Ok(data)
    }
    pub fn custom(&self, id: Guid) -> Option<&CustomLayout> {
        self.custom.iter().find(|c| c.data.uuid == id)
    }
    /// The layout after (or before) the current one when cycling with the wheel.
    pub fn cycle(&self, current: Option<Guid>, back: bool) -> Option<LayoutData> {
        let mut ids: Vec<Guid> = self.hotkeys.values().copied().filter(|id| self.custom(*id).is_some()).collect();
        if ids.len() < 2 {
            ids = self.custom.iter().map(|c| c.data.uuid).collect();
        }
        let n = ids.len();
        if n < 2 {
            return None;
        }
        let i = match ids.iter().position(|id| Some(*id) == current) {
            Some(i) => (i + if back { n - 1 } else { 1 }) % n,
            None if back => n - 1,
            None => 0,
        };
        self.custom(ids[i]).map(|c| c.data)
    }

    // ---- what only the editor writes --------------------------------------

    /// The layout of new monitors.
    pub fn default_layout(&self, vertical: bool) -> LayoutData {
        let kind = if vertical { Kind::Rows } else { Kind::PriorityGrid };
        self.defaults[vertical as usize].unwrap_or(LayoutData { kind, ..Default::default() })
    }
    pub fn set_default(&mut self, vertical: bool, data: LayoutData) -> io::Result<()> {
        self.defaults[vertical as usize] = Some(data);
        let one = |(i, d): (usize, &Option<LayoutData>)| {
            let mut layout = d.as_ref()?.to_json();
            // Templates have no id there.
            if d.as_ref()?.kind != Kind::Custom {
                layout["uuid"] = "".into();
            }
            Some(json!({"monitor-configuration": if i == 0 { "horizontal" } else { "vertical" }, "layout": layout}))
        };
        let all: Vec<Value> = self.defaults.iter().enumerate().filter_map(one).collect();
        self.write(DEFAULTS, &json!({"default-layouts": all}))
    }
    /// Adds or replaces a custom layout, keeping every other entry as it is, even those we cannot read.
    pub fn save_custom(&mut self, layout: &CustomLayout) -> io::Result<()> {
        self.edit_custom(layout.data.uuid, Some(layout.to_json()))
    }
    pub fn remove_custom(&mut self, id: Guid) -> io::Result<()> {
        self.edit_custom(id, None)
    }
    fn edit_custom(&mut self, id: Guid, entry: Option<Value>) -> io::Result<()> {
        Store::update(&self.dir.join(CUSTOM), |v| {
            let mut all = v["custom-layouts"].as_array().cloned().unwrap_or_default();
            let at = all.iter().position(|c| c["uuid"].as_str().and_then(Guid::parse) == Some(id));
            match (at, entry) {
                (Some(i), Some(e)) => all[i] = e,
                (Some(i), None) => _ = all.remove(i),
                (None, e) => all.extend(e),
            }
            v["custom-layouts"] = all.into();
        })?;
        self.refresh();
        Ok(())
    }
    pub fn save_hotkeys(&mut self) -> io::Result<()> {
        let all: Vec<Value> = self.hotkeys.iter().map(|(k, id)| json!({"key": k, "layout-id": id.to_string()})).collect();
        self.write(HOTKEYS, &json!({"layout-hotkeys": all}))
    }
    /// What the user last chose in each template.
    pub fn templates(&self) -> [LayoutData; 6] {
        let file = Store::read(&self.dir.join(TEMPLATES)).unwrap_or(Value::Null);
        TEMPLATE_KINDS.map(|kind| {
            let plain = LayoutData { kind, ..Default::default() };
            let default = if kind == Kind::Blank { LayoutData { zone_count: 0, radius: 0, ..plain } } else { plain };
            let Some(v) = list(&file, "layout-templates").find(|v| v["type"] == kind.name()) else { return default };
            let n = |k: &str, d: i32| int(&v[k]).unwrap_or(d);
            let (spacing, show_spacing) = if matches!(kind, Kind::Blank | Kind::Focus) { (default.spacing, default.show_spacing) } else { (n("spacing", default.spacing), v["show-spacing"].as_bool().unwrap_or(default.show_spacing)) };
            LayoutData { spacing, show_spacing, zone_count: n("zone-count", default.zone_count), radius: n("sensitivity-radius", default.radius), ..default }
        })
    }
    pub fn save_templates(&self, templates: &[LayoutData; 6]) -> io::Result<()> {
        let one = |d: &LayoutData| {
            let mut v = json!({"type": d.kind.name(), "zone-count": d.zone_count, "sensitivity-radius": d.radius});
            if !matches!(d.kind, Kind::Blank | Kind::Focus) {
                v["show-spacing"] = d.show_spacing.into();
                v["spacing"] = d.spacing.into();
            }
            v
        };
        self.write(TEMPLATES, &json!({"layout-templates": templates.iter().map(one).collect::<Vec<_>>()}))
    }

    /// Follows changes of the virtual desktops: `current` is the active one, `all` those that exist.
    pub fn sync_desktops(&mut self, current: Guid, all: Option<&[Guid]>) -> io::Result<()> {
        let (none, last) = (Guid::default(), self.last_desktop);
        if current != last {
            self.last_desktop = current;
            self.write(DESKTOP, &json!({"last-used-virtual-desktop": current.to_string()}))?;
        }
        let exists = |d: Guid| d == current || all.is_some_and(|a| a.contains(&d));

        let replace = all.is_none() || current == none || !self.applied.iter().any(|(i, _)| i.desktop == current);
        let copy = last == none && current != none;
        let old = std::mem::take(&mut self.applied);
        for (id, l) in &old {
            let mut add = |desktop: Guid| {
                let id = AreaId { desktop, ..id.clone() };
                if self.layout(&id).is_none() {
                    self.applied.push((id, *l));
                }
            };
            if replace && id.desktop == last {
                add(current);
                if copy {
                    all.unwrap_or_default().iter().for_each(|d| add(*d));
                }
            }
            if exists(id.desktop) {
                add(id.desktop);
            }
        }
        if old != self.applied {
            self.save_applied()?;
        }

        let replace = all.is_none() || current == none || last == none || !self.history.values().flatten().any(|l| l.area.desktop == current);
        let old = self.history.clone();
        for h in self.history.values_mut() {
            h.iter_mut().filter(|l| replace && l.area.desktop == last).for_each(|l| l.area.desktop = current);
            h.retain(|l| exists(l.area.desktop));
        }
        self.history.retain(|_, h| !h.is_empty());
        if old != self.history { self.save_history() } else { Ok(()) }
    }

    /// Zones where the program was last snapped in this place with this layout.
    /// What was written without an identity (`path?identity`), before 0.7.0, is still good for all of them.
    pub fn last_zones(&self, app: &str, area: &AreaId, layout: Guid) -> ZoneSet {
        let last = |app: &str| self.history.get(app).and_then(|h| Some(&h[position(h, area, |l| (l.layout == layout).then_some(&l.area))?]));
        last(app).or_else(|| last(app.split_once('?')?.0)).map_or(vec![], |l| l.zones.clone())
    }
    /// Another live window of the same process already speaks for the program.
    fn other_window(&self, app: &str, area: &AreaId, (pid, hwnd): (u32, isize), alive: &dyn Fn(isize) -> bool) -> bool {
        let entry = self.history.get(app).and_then(|h| Some(&h[position(h, area, |l| Some(&l.area))?]));
        entry.is_some_and(|l| l.windows.iter().any(|w| w.0 == pid && w.1 != hwnd && alive(w.1)))
    }
    pub fn remember(&mut self, app: &str, area: &AreaId, layout: Guid, zones: &[usize], who: (u32, isize), alive: &dyn Fn(isize) -> bool) -> io::Result<()> {
        if app.is_empty() || self.other_window(app, area, who, alive) {
            return Ok(());
        }
        let h = self.history.entry(app.into()).or_default();
        let i = position(h, area, |l| Some(&l.area)).unwrap_or_else(|| {
            h.push(Last { area: area.clone(), layout, zones: vec![], windows: vec![] });
            h.len() - 1
        });
        let l = &mut h[i];
        l.windows.retain(|w| w.0 != who.0);
        l.windows.push(who);
        if (l.layout, l.zones.as_slice()) == (layout, zones) {
            return Ok(());
        }
        (l.layout, l.zones) = (layout, zones.to_vec());
        self.save_history()
    }
    /// `same_zones` tells whether a window is alive and in the same zones as the one being released.
    pub fn forget(&mut self, app: &str, area: &AreaId, layout: Guid, who: (u32, isize), alive: &dyn Fn(isize) -> bool, same_zones: &dyn Fn(isize) -> bool) -> io::Result<()> {
        if let Some((path, _)) = app.split_once('?') {
            self.forget(path, area, layout, who, alive, same_zones)?;
        }
        let other = self.other_window(app, area, who, alive);
        let Some(h) = self.history.get_mut(app) else { return Ok(()) };
        let Some(i) = position(h, area, |l| (l.layout == layout).then_some(&l.area)) else { return Ok(()) };
        if !other {
            h[i].windows.retain(|w| w.0 != who.0);
        }
        if h[i].windows.iter().any(|w| same_zones(w.1)) {
            return Ok(());
        }
        h.remove(i);
        if h.is_empty() {
            self.history.remove(app);
        }
        self.save_history()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zones::Kind;

    const D1: Guid = Guid(1);
    const D2: Guid = Guid(2);

    fn store(name: &str, files: &[(&str, Value)]) -> ZoneStore {
        let dir = std::env::temp_dir().join(format!("toysrust-zones-{}-{name}", std::process::id()));
        for (f, v) in files {
            Store::write(&dir.join(f), v).unwrap();
        }
        ZoneStore::new(dir)
    }
    fn done(s: ZoneStore) {
        let _ = std::fs::remove_dir_all(&s.dir);
    }
    fn id(instance: &str, number: i32, desktop: Guid) -> AreaId {
        AreaId { device: "ABC1234".into(), instance: instance.into(), number, serial: "A1".into(), desktop }
    }

    /// A file written by PowerToys 0.103 (serial number changed) survives a read and a write unchanged.
    #[test]
    fn round_trips_powertoys_files() {
        let text = r#"{"applied-layouts":[{"device":{"monitor":"ABC1234","monitor-instance":"5&1a2b3c4d&0&UID260","serial-number":"A1","monitor-number":2,"virtual-desktop":"{12AB34CD-56EF-4155-B419-0123456789A0}"},"applied-layout":{"uuid":"{00000000-0000-0000-0000-000000000000}","type":"priority-grid","show-spacing":true,"spacing":16,"zone-count":3,"sensitivity-radius":20}},{"device":{"monitor":"ABC1234","monitor-instance":"5&1a2b3c4d&0&UID256","serial-number":"A1","monitor-number":1,"virtual-desktop":"{12AB34CD-56EF-4155-B419-0123456789A0}"},"applied-layout":{"uuid":"{00000000-0000-0000-0000-000000000000}","type":"rows","show-spacing":false,"spacing":0,"zone-count":4,"sensitivity-radius":20}}]}"#;
        let mut s = store("trip", &[(APPLIED, serde_json::from_str(text).unwrap())]);
        assert_eq!(s.applied.len(), 2);
        s.save_applied().unwrap();
        assert_eq!(std::fs::read_to_string(s.path(APPLIED)).unwrap(), text);
        assert!(!s.refresh(), "our own write is not a change");
        done(s);
    }

    #[test]
    fn places_match_like_powertoys() {
        let a = id("p1", 1, D1);
        assert!(a.same(&id("p1", 2, D1)), "same port");
        assert!(a.same(&id("p2", 1, D1)), "same number");
        assert!(!a.same(&id("p2", 2, D1)));
        assert!(!a.same(&id("p1", 1, D2)));
        assert!(!a.same(&AreaId { serial: "B2".into(), ..a.clone() }));
        assert!(a.same(&AreaId { serial: "".into(), ..a.clone() }));
    }

    #[test]
    fn equal_monitors_that_swap_numbers_keep_their_layouts() {
        let mut s = store("swap", &[]);
        let (one, two) = (LayoutData { zone_count: 1, ..Default::default() }, LayoutData { zone_count: 2, ..Default::default() });
        s.set_layout(&id("p1", 1, D1), one);
        s.applied.push((id("p2", 2, D1), two));
        assert_eq!((s.layout(&id("p1", 2, D1)), s.layout(&id("p2", 1, D1))), (Some(one), Some(two)));
        // On another port, its number still finds it.
        assert_eq!(s.layout(&id("p3", 2, D1)), Some(two));
        done(s);
    }

    #[test]
    fn new_places_inherit_or_use_the_default() {
        let mut s = store("new", &[(DEFAULTS, json!({"default-layouts": [{"monitor-configuration": "horizontal", "layout": {"type": "columns", "zone-count": 5}}]}))]);
        assert_eq!(s.layout_or_default(&id("p1", 1, D1), false).unwrap(), LayoutData { kind: Kind::Columns, zone_count: 5, ..Default::default() });
        assert_eq!(s.layout_or_default(&id("p2", 2, D1), true).unwrap().kind, Kind::Rows);
        s.last_desktop = D1;
        assert_eq!(s.layout_or_default(&id("p1", 1, D2), false).unwrap().kind, Kind::Columns, "inherited from the previous desktop");
        done(s);
    }

    #[test]
    fn follows_virtual_desktops() {
        let mut s = store("desktops", &[]);
        let l = LayoutData { zone_count: 7, ..Default::default() };
        // The first desktop has no id until a second one is created.
        s.set_layout(&id("p1", 1, Guid::default()), l);
        s.sync_desktops(D2, Some(&[D1, D2])).unwrap();
        assert_eq!((s.layout(&id("p1", 1, D1)), s.layout(&id("p1", 1, D2))), (Some(l), Some(l)));
        s.sync_desktops(D1, Some(&[D1])).unwrap();
        assert_eq!(s.applied.len(), 1, "removed desktops are forgotten");
        assert_eq!(ZoneStore::new(s.dir.clone()).last_desktop, D1);
        done(s);
    }

    #[test]
    fn remembers_where_programs_were() {
        let mut s = store("history", &[]);
        let (area, layout) = (id("p1", 1, D1), Guid(9));
        let alive = |_: isize| true;
        s.remember("C:\\A.EXE", &area, layout, &[1, 2], (10, 100), &alive).unwrap();
        s.remember("C:\\A.EXE", &area, layout, &[0], (10, 101), &alive).unwrap();
        assert_eq!(s.last_zones("C:\\A.EXE", &area, layout), [1, 2], "the first window decides");
        assert!(s.last_zones("C:\\A.EXE", &area, Guid(8)).is_empty(), "other layout");
        assert_eq!(ZoneStore::new(s.dir.clone()).last_zones("C:\\A.EXE", &area, layout), [1, 2]);
        s.forget("C:\\A.EXE", &area, layout, (10, 100), &alive, &|_| false).unwrap();
        assert!(ZoneStore::new(s.dir.clone()).history.is_empty());
        // Each profile of a browser has its own, and starts with what was written before telling them apart.
        let last = |s: &ZoneStore| ["C:\\A.EXE", "C:\\A.EXE?One", "C:\\A.EXE?Two"].map(|app| s.last_zones(app, &area, layout));
        s.remember("C:\\A.EXE", &area, layout, &[0], (10, 100), &alive).unwrap();
        s.remember("C:\\A.EXE?One", &area, layout, &[1], (10, 101), &alive).unwrap();
        assert_eq!(last(&s), [vec![0], vec![1], vec![0]]);
        s.forget("C:\\A.EXE?One", &area, layout, (10, 101), &alive, &|_| false).unwrap();
        assert!(last(&s).iter().all(Vec::is_empty), "taken out of its zone, it stays out");
        done(s);
    }

    #[test]
    fn custom_layouts_hotkeys_and_cycling() {
        let g = |n: u128| Guid(n).to_string();
        let grid = |n: u128| json!({"uuid": g(n), "name": format!("G{n}"), "type": "grid", "info": {"rows": 1, "columns": 2, "rows-percentage": [10000], "columns-percentage": [5000, 5000], "cell-child-map": [[0, 1]], "show-spacing": false, "spacing": 3, "sensitivity-radius": 5}});
        let bad = json!({"uuid": g(8), "name": "bad", "type": "grid", "info": {"rows": 2, "columns": 2, "rows-percentage": [10000], "columns-percentage": [5000, 5000], "cell-child-map": [[0, 1]]}});
        let canvas = json!({"uuid": g(7), "name": "C", "type": "canvas", "info": {"ref-width": 1920, "ref-height": 1040, "zones": [{"X": 0, "Y": 0, "width": 100, "height": 100}], "sensitivity-radius": 1}});
        let mut s = store("custom", &[(CUSTOM, json!({"custom-layouts": [grid(1), bad, canvas, grid(2)]})), (HOTKEYS, json!({"layout-hotkeys": [{"key": 3, "layout-id": g(1)}]}))]);
        assert_eq!(s.custom.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["G1", "C", "G2"]);
        assert_eq!(s.hotkeys.get(&3), Some(&Guid(1)));
        let next = |s: &ZoneStore, c, back| s.cycle(c, back).map(|l| l.uuid.0);
        assert_eq!((next(&s, Some(Guid(1)), false), next(&s, Some(Guid(1)), true), next(&s, None, false)), (Some(7), Some(2), Some(1)));
        // Applied with stale values: the definition wins.
        s.set_layout(&id("p1", 1, D1), LayoutData { uuid: Guid(1), kind: Kind::Custom, ..Default::default() });
        assert_eq!(s.layout_or_default(&id("p1", 1, D1), false).unwrap(), LayoutData { uuid: Guid(1), kind: Kind::Custom, show_spacing: false, spacing: 3, zone_count: 2, radius: 5 });
        done(s);
    }
}

#[cfg(test)]
mod cleared_tests {
    use super::*;

    #[test]
    fn a_history_emptied_from_the_settings_is_forgotten() {
        let dir = std::env::temp_dir().join(format!("toysrust-zones-cleared-{}", std::process::id()));
        let mut store = ZoneStore::new(dir.clone());
        store.history.insert("a.exe".into(), vec![]);
        store.refresh();
        assert_eq!(store.history.len(), 1, "without the file nothing is forgotten");
        Store::write(&dir.join(HISTORY), &json!({"app-zone-history": []})).unwrap();
        store.refresh();
        assert!(store.history.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
