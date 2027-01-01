//! Shortcut Guide without the windows: its data files (the shortcut manifests of each application, their
//! index and the pinned shortcuts), what to show, the search, and where things go.
use crate::{settings::Hotkey, zones::Rect};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub const SHELL: &str = "+WindowsNT.Shell";
/// The entries of this section work with the number of a taskbar button.
const TASKBAR: &str = "<TASKBAR1-9>";

// ---- YAML ----------------------------------------------------------------

/// Reads the part of YAML that manifests use: maps, lists and one-line scalars, which are all returned as
/// strings.
pub fn parse_yaml(text: &str) -> Option<Value> {
    let mut lines: Vec<(usize, &str)> = vec![];
    for line in text.trim_start_matches('\u{feff}').lines() {
        let code = strip_comment(line).trim_end();
        let start = code.trim_start_matches(' ');
        if !start.is_empty() && start != "---" {
            lines.push((code.len() - start.len(), start));
        }
    }
    let mut at = 0;
    let v = block(&mut lines, &mut at)?;
    (at == lines.len()).then_some(v)
}

/// Position of the first match outside quotes. `f` gets the character before too.
fn find_bare(s: &str, f: impl Fn(char, char, &str) -> bool) -> Option<usize> {
    let (mut quote, mut before) = (None, ' ');
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match quote {
            Some('"') if c == '\\' => drop(chars.next()),
            Some(q) if c == q => quote = None,
            Some(_) => {}
            // An apostrophe inside a word is not a quote.
            None if matches!(c, '"' | '\'') && matches!(before, ' ' | '[' | ',') => quote = Some(c),
            None if f(before, c, &s[i + c.len_utf8()..]) => return Some(i),
            None => {}
        }
        before = c;
    }
    None
}
fn strip_comment(line: &str) -> &str {
    find_bare(line, |before, c, _| c == '#' && before == ' ').map_or(line, |i| &line[..i])
}

fn block(lines: &mut [(usize, &str)], at: &mut usize) -> Option<Value> {
    let (indent, first) = *lines.get(*at)?;
    let is_item = |s: &str| s == "-" || s.starts_with("- ");
    if is_item(first) {
        let mut list = vec![];
        while let Some(&(i, s)) = lines.get(*at).filter(|l| l.0 == indent && is_item(l.1)) {
            let rest = s[1..].trim_start();
            if rest.is_empty() {
                *at += 1;
                let nested = lines.get(*at).is_some_and(|l| l.0 > indent);
                list.push(if nested { block(lines, at)? } else { Value::Null });
            } else {
                // What follows the dash is a block of its own.
                lines[*at] = (i + s.len() - rest.len(), rest);
                list.push(block(lines, at)?);
            }
        }
        return Some(list.into());
    }
    let mut map = Map::new();
    while let Some(&(_, s)) = lines.get(*at).filter(|l| l.0 == indent && !is_item(l.1)) {
        let Some(colon) = find_bare(s, |_, c, rest| c == ':' && (rest.is_empty() || rest.starts_with(' '))) else {
            // Not a map, but the only line of a scalar.
            *at += 1;
            return map.is_empty().then(|| scalar(s))?;
        };
        *at += 1;
        let rest = s[colon + 1..].trim();
        let value = if !rest.is_empty() {
            scalar(rest)?
        } else if lines.get(*at).is_some_and(|l| l.0 > indent || l.0 == indent && is_item(l.1)) {
            block(lines, at)?
        } else {
            Value::Null
        };
        map.insert(scalar(s[..colon].trim())?.as_str()?.to_string(), value);
    }
    Some(map.into())
}

fn scalar(s: &str) -> Option<Value> {
    if let Some(inner) = s.strip_prefix('[') {
        let inner = inner.strip_suffix(']')?.trim();
        let mut list = vec![];
        let mut rest = inner;
        while !rest.is_empty() {
            let end = find_bare(rest, |_, c, _| c == ',').unwrap_or(rest.len());
            list.push(scalar(rest[..end].trim())?);
            rest = rest.get(end + 1..).unwrap_or("").trim_start();
        }
        return Some(list.into());
    }
    if let Some(inner) = s.strip_prefix('\'') {
        return Some(inner.strip_suffix('\'')?.replace("''", "'").into());
    }
    if let Some(inner) = s.strip_prefix('"') {
        // The same escapes as JSON, as far as anyone uses them here.
        return serde_json::from_str(&format!("\"{}\"", inner.strip_suffix('"')?)).ok();
    }
    Some(if s == "~" || s == "null" { Value::Null } else { s.into() })
}

// ---- manifests -----------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chord {
    pub win: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Names such as `A` or `<Left>`, or virtual key codes in decimal.
    pub keys: Vec<String>,
}
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: String,
    pub description: Option<String>,
    pub recommended: bool,
    pub chords: Vec<Chord>,
}
/// Being recommended does not make it another shortcut.
impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        (&self.name, &self.description, &self.chords) == (&other.name, &other.description, &other.chords)
    }
}
#[derive(Clone, Debug, Default)]
pub struct Section {
    pub name: String,
    pub entries: Vec<Entry>,
}
#[derive(Clone, Debug, Default)]
pub struct Manifest {
    pub name: String,
    pub sections: Vec<Section>,
}

fn truth(v: &Value) -> bool {
    v.as_bool().unwrap_or_else(|| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("true")))
}
fn list<T>(v: &Value, f: impl Fn(&Value) -> T) -> Vec<T> {
    v.as_array().into_iter().flatten().map(f).collect()
}
fn string(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

impl Entry {
    /// From a manifest or from the file of pinned shortcuts, which use the same names.
    fn read(v: &Value) -> Self {
        let chord = |v: &Value| Chord { win: truth(&v["Win"]), ctrl: truth(&v["Ctrl"]), alt: truth(&v["Alt"]), shift: truth(&v["Shift"]), keys: list(&v["Keys"], string) };
        Self { name: string(&v["Name"]), description: v["Description"].as_str().map(str::to_string), recommended: truth(&v["Recommended"]), chords: list(&v["Shortcut"], chord) }
    }
    fn write(&self) -> Value {
        let chord = |c: &Chord| json!({"Ctrl": c.ctrl, "Shift": c.shift, "Alt": c.alt, "Win": c.win, "Keys": c.keys});
        json!({"Name": self.name, "Description": self.description, "Recommended": self.recommended, "Shortcut": self.chords.iter().map(chord).collect::<Vec<_>>()})
    }
}
impl Manifest {
    pub fn parse(text: &str) -> Option<Self> {
        let v = parse_yaml(text)?;
        let section = |v: &Value| Section { name: string(&v["SectionName"]), entries: list(&v["Properties"], Entry::read) };
        Some(Self { name: string(&v["Name"]), sections: list(&v["Shortcuts"], section) })
    }
    pub fn uses_taskbar(&self) -> bool {
        self.sections.iter().any(|s| s.name.starts_with(TASKBAR))
    }
}

/// Contents of `Pinned.json`: shortcuts by application.
pub fn pinned(file: &Value, app: &str) -> Vec<Entry> {
    list(&file[app], Entry::read)
}
/// Adds the shortcut to the pinned ones, or takes it out.
pub fn toggle_pin(file: &mut Value, app: &str, entry: &Entry) {
    let mut now = pinned(file, app);
    match now.iter().position(|e| e == entry) {
        Some(i) => drop(now.remove(i)),
        None => now.push(entry.clone()),
    }
    file[app] = now.iter().map(Entry::write).collect();
}

// ---- index ---------------------------------------------------------------

/// Package, window filter and whether it runs in the background, from the top of a manifest.
fn header(text: &str) -> Option<(String, String, bool)> {
    let value = |line: &str, key: &str| {
        let v = line.get(..key.len()).filter(|k| k.eq_ignore_ascii_case(key)).map(|_| &line[key.len()..])?;
        let v = v.split('#').next().unwrap().trim();
        let bare = ['"', '\''].iter().find_map(|q| v.strip_prefix(*q)?.strip_suffix(*q));
        Some(bare.unwrap_or(v).to_string())
    };
    let (mut package, mut filter, mut background) = (None, None, None);
    for line in text.trim_start_matches('\u{feff}').lines() {
        if let Some(v) = value(line, "PackageName:") {
            package = Some(v);
        } else if let Some(v) = value(line, "WindowFilter:") {
            filter = Some(v);
        } else if let Some(v) = value(line, "BackgroundProcess:") {
            background = Some(v.eq_ignore_ascii_case("true"));
        } else if value(line, "Shortcuts:").is_some() && package.is_some() && filter.is_some() && background.is_some() {
            break;
        }
    }
    let good = |v: &String| !v.trim().is_empty() && !v.starts_with(['[', '{']);
    Some((package.filter(good)?, filter.filter(good)?, background.unwrap_or(false)))
}

/// Text of `index.yml` for these manifests.
pub fn make_index<'a>(manifests: impl IntoIterator<Item = &'a str>) -> String {
    // .NET compares strings by UTF-16 units.
    let key = |s: String| (s.encode_utf16().collect::<Vec<_>>(), s);
    let mut groups: BTreeMap<_, BTreeMap<Vec<u16>, String>> = BTreeMap::new();
    for (package, filter, background) in manifests.into_iter().filter_map(header) {
        let (order, package) = key(package);
        groups.entry((key(filter), background)).or_default().insert(order, package);
    }
    let quoted = |s: &str| format!("'{}'", s.replace('\'', "''"));
    let mut text = format!("DefaultShellName: {SHELL}\r\nIndex:\r\n");
    for (((_, filter), background), apps) in groups {
        text += &format!("- WindowFilter: {}\r\n  BackgroundProcess: {background}\r\n  Apps:\r\n", quoted(&filter));
        apps.values().for_each(|a| text += &format!("  - {}\r\n", quoted(a)));
    }
    text
}

/// Applications to offer, with the path of their program if known: the one of the window in front, whose
/// path is `front`, and those in the background. `running` gives the path of a program from its name.
pub fn applications(index: &str, front: &str, running: impl Fn(&str) -> Option<String>) -> Option<Vec<(String, Option<String>)>> {
    fn plain(name: &str) -> &str {
        let end = name.len().saturating_sub(4);
        if name.get(end..).is_some_and(|e| e.eq_ignore_ascii_case(".exe")) { &name[..end] } else { name }
    }
    let index = parse_yaml(index)?;
    let mut found: Vec<(String, Option<String>)> = vec![];
    let mut add = |item: &Value, path: Option<String>| {
        for app in list(&item["Apps"], string) {
            match found.iter_mut().find(|f| f.0 == app) {
                Some(f) => f.1 = path.clone(),
                None => found.push((app, path.clone())),
            }
        }
    };
    let filters = |item: &Value| string(&item["WindowFilter"]).split(';').map(|f| plain(f.trim()).to_string()).filter(|f| !f.is_empty()).collect::<Vec<_>>();
    let (back, windows): (Vec<&Value>, _) = index["Index"].as_array().into_iter().flatten().partition(|i| truth(&i["BackgroundProcess"]));
    let name = plain(front.rsplit('\\').next().unwrap());
    let any = |item: &Value| item["WindowFilter"] == "*";
    if !name.is_empty()
        && let Some(item) = windows.into_iter().find(|i| any(i) || filters(i).iter().any(|f| f.to_lowercase() == name.to_lowercase()))
    {
        add(item, (!any(item)).then(|| front.to_string()));
    }
    for item in back {
        if any(item) {
            add(item, None);
        } else if let Some(path) = filters(item).iter().find_map(|f| running(f)) {
            add(item, Some(path));
        }
    }
    Some(found)
}

/// A shortcut of a utility of ours: its name, what it does and its keys.
pub type Own = (&'static str, Option<String>, Hotkey);

/// The shortcuts of our own utilities, by sections.
pub fn own_manifest(name: &str, sections: Vec<(&str, Vec<Own>)>) -> Manifest {
    let chord = |k: Hotkey| Chord { win: k.win, ctrl: k.ctrl, alt: k.alt, shift: k.shift, keys: vec![k.key.to_string()] };
    let entry = |(name, description, keys): Own| Entry { name: name.into(), description, recommended: false, chords: vec![chord(keys)] };
    Manifest { name: name.into(), sections: sections.into_iter().map(|(name, all)| Section { name: name.into(), entries: all.into_iter().map(entry).collect() }).collect() }
}

// ---- keys ----------------------------------------------------------------

/// What is drawn on a key.
#[derive(Clone, Debug, PartialEq)]
pub enum Cap {
    Text(String),
    /// Symbols of Windows' icon font.
    Glyph(&'static str),
    WindowsLogo,
    /// Any letter that the application underlines.
    Underlined,
}

/// `<Name>` without the brackets.
fn inner(key: &str) -> Option<&str> {
    key.strip_prefix('<')?.strip_suffix('>').filter(|s| !s.is_empty())
}

pub fn caps(c: &Chord, key_name: &dyn Fn(u32) -> String) -> Vec<Cap> {
    let [left, right, up, down] = ["\u{E0E2}", "\u{E0E3}", "\u{E0E4}", "\u{E0E5}"];
    let text = |s: &str| Cap::Text(s.to_string());
    let mut all = vec![];
    all.extend(c.win.then_some(Cap::WindowsLogo));
    all.extend(c.ctrl.then(|| text("Ctrl")));
    all.extend(c.alt.then(|| text("Alt")));
    all.extend(c.shift.then_some(Cap::Glyph("\u{E752}")));
    // A shortcut of modifiers alone has an empty key.
    all.extend(c.keys.iter().filter(|k| !k.is_empty()).map(|k| match k.as_str() {
        "37" | "Left" | "<Left>" => Cap::Glyph(left),
        "38" | "Up" | "<Up>" => Cap::Glyph(up),
        "39" | "Right" | "<Right>" => Cap::Glyph(right),
        "40" | "Down" | "<Down>" => Cap::Glyph(down),
        "<ArrowUD>" => Cap::Glyph("\u{E0E4}\u{E0E5}"),
        "<ArrowLR>" => Cap::Glyph("\u{E0E2}\u{E0E3}"),
        "<Arrow>" => Cap::Glyph("\u{E0E2}\u{E0E3}\u{E0E4}\u{E0E5}"),
        "<Enter>" => Cap::Glyph("\u{E751}"),
        "Back" | "<Backspace>" => Cap::Glyph("\u{E750}"),
        "<Underlined letter>" => Cap::Underlined,
        k => text(&plain_key(k, key_name)),
    }));
    all
}
/// Keys that are written the same on screen and in the search.
fn plain_key(k: &str, key_name: &dyn Fn(u32) -> String) -> String {
    match (k, k.parse()) {
        (_, Ok(vk)) => key_name(vk),
        (TASKBAR, _) => "Num".into(),
        ("<LessThan>", _) => "<".into(),
        ("<GreaterThan>", _) => ">".into(),
        ("<Escape>", _) => "Esc".into(),
        _ => inner(k).unwrap_or(k).into(),
    }
}

// ---- search --------------------------------------------------------------

fn key_words(k: &str, key_name: &dyn Fn(u32) -> String) -> String {
    match k {
        "37" | "Left" | "<Left>" => "Left Left Arrow".into(),
        "38" | "Up" | "<Up>" => "Up Up Arrow".into(),
        "39" | "Right" | "<Right>" => "Right Right Arrow".into(),
        "40" | "Down" | "<Down>" => "Down Down Arrow".into(),
        "Back" | "<Backspace>" => "Back Backspace".into(),
        "<ArrowUD>" => "Up Down Arrow".into(),
        "<ArrowLR>" => "Left Right Arrow".into(),
        "<Arrow>" => "Left Right Up Down Arrow".into(),
        "<Escape>" => "Esc Escape".into(),
        _ => plain_key(k, key_name),
    }
}

pub fn matches(e: &Entry, query: &str, key_name: &dyn Fn(u32) -> String) -> bool {
    let query = query.trim();
    let hit = |s: &str| s.to_uppercase().contains(&query.to_uppercase()) || fuzzy(query, s);
    if query.is_empty() || hit(&e.name) || e.description.as_deref().is_some_and(hit) {
        return true;
    }
    e.chords.iter().any(|c| {
        let keys: Vec<String> = c.keys.iter().map(|k| key_words(k, key_name)).collect();
        let held = [(c.win, "Win", "Windows"), (c.ctrl, "Ctrl", "Control"), (c.alt, "Alt", "Alt"), (c.shift, "Shift", "Shift")];
        let held = || held.iter().filter(|m| m.0);
        let chord = |names: Vec<&str>| names.into_iter().chain(keys.iter().map(String::as_str)).collect::<Vec<_>>().join(" ");
        let (short, long) = (chord(held().map(|m| m.1).collect()), chord(held().map(|m| m.2).collect()));
        hit(&short) || hit(&long) || held().any(|m| if m.1 == m.2 { hit(m.1) } else { hit(&format!("{} {}", m.1, m.2)) }) || keys.iter().any(|k| hit(k))
    })
}

/// Letter without case or accents.
fn fold(c: char) -> char {
    match c {
        'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' => 'A',
        'É' | 'È' | 'Ê' | 'Ë' => 'E',
        'Í' | 'Ì' | 'Î' | 'Ï' => 'I',
        'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' => 'O',
        'Ú' | 'Ù' | 'Û' | 'Ü' => 'U',
        'Ñ' => 'N',
        'Ç' => 'C',
        c => c,
    }
}

/// PowerToys' `StringMatcher`: the letters of the query in order, with a score that is high enough if they
/// are close together and near the start of a word.
fn fuzzy(query: &str, text: &str) -> bool {
    let upper = |s: &str| s.chars().map(|c| c.to_uppercase().next().unwrap()).collect::<Vec<_>>();
    let (q, t) = (upper(query), upper(text));
    let words: Vec<&[char]> = q.split(|c| *c == ' ').filter(|w| !w.is_empty()).collect();
    !words.is_empty() && (0..t.len()).any(|from| score(&q, &words, &t, from) >= 50)
}

fn score(query: &[char], words: &[&[char]], text: &[char], from: usize) -> i32 {
    let (mut word, mut at) = (0, 0);
    let (mut first, mut last_space) = (None, vec![]);
    let (mut together, mut all_together) = (false, true);
    for i in from..text.len() {
        if text[i] == ' ' && word == 0 {
            last_space.push(i);
        }
        if fold(text[i]) != fold(words[word][at]) {
            together = false;
            continue;
        }
        first = first.or(Some(i));
        if at == 0 {
            together = true;
        } else if !together && text[i - at..i] == words[word][..at] {
            // What came before was found too early: the whole word is here.
            together = true;
            if word == 0 {
                first = Some(i - at);
            }
        }
        at += 1;
        if at < words[word].len() {
            continue;
        }
        all_together &= together;
        (word, at) = (word + 1, 0);
        if word < words.len() {
            continue;
        }
        let first = first.unwrap();
        let space = last_space.iter().rev().find(|s| **s < first).map_or(-1, |s| *s as i32);
        let len = query.len() as i32;
        let mut score = 200 * (len + 1) / (first as i32 - space + 2 * (i as i32 + 2 - first as i32));
        score += match text.len() as i32 - len {
            ..5 => 20,
            5..10 => 10,
            _ => 0,
        };
        if all_together {
            let n = query.iter().filter(|c| !c.is_whitespace()).count() as i32;
            score += n.min(4) * 10 + (n - 4).max(0) * 5;
        }
        return score + if query == text { 10 } else { 0 };
    }
    0
}

// ---- list ----------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Pinned,
    NothingPinned,
    Recommended,
    Section(String),
    Taskbar,
    TaskbarNote,
    Shortcut(Entry),
}

/// Rows for an application, with only what matches the query, in English or as it is `said` to the user.
pub fn rows(m: &Manifest, pinned: &[Entry], query: &str, said: &dyn Fn(&str) -> String, key_name: &dyn Fn(u32) -> String) -> Vec<Row> {
    let mut rows = vec![];
    let mut add = |titles: Vec<Row>, entries: Vec<&Entry>| {
        let found: Vec<_> = entries.into_iter().filter(|e| matches(e, query, key_name) || matches(&Entry { name: said(&e.name), description: e.description.as_deref().map(said), chords: vec![], recommended: false }, query, key_name)).cloned().map(Row::Shortcut).collect();
        if !found.is_empty() {
            rows.extend(titles.into_iter().chain(found));
        } else if titles == [Row::Pinned] && query.trim().is_empty() {
            rows.extend([Row::Pinned, Row::NothingPinned]);
        }
    };
    add(vec![Row::Pinned], pinned.iter().collect());
    add(vec![Row::Recommended], m.sections.iter().flat_map(|s| &s.entries).filter(|e| e.recommended).collect());
    for s in m.sections.iter().filter(|s| !s.name.starts_with(TASKBAR) && inner(&s.name).is_none()) {
        add(vec![Row::Section(s.name.clone())], s.entries.iter().collect());
    }
    if let Some(s) = m.sections.iter().rfind(|s| s.name.starts_with(TASKBAR)) {
        add(vec![Row::Taskbar, Row::TaskbarNote], s.entries.iter().collect());
    }
    rows
}

// ---- when to show --------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Hotkey,
    /// The Windows key held down for a while.
    WinHold,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Surface {
    /// Only the numbers over the taskbar buttons.
    Indicators,
    Guide,
}
/// What holding the Windows key does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WinKey {
    Off,
    Indicators,
    Guide,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Nothing,
    Show(Surface),
    Close,
}

/// `active` is what is on screen and what opened it.
pub fn action(source: Source, excluded: bool, active: Option<(Source, Surface)>, win_key: WinKey) -> Action {
    match (source, active, win_key) {
        (_, None, _) if excluded => Action::Nothing,
        (Source::Hotkey, Some((Source::Hotkey, Surface::Guide)), _) => Action::Close,
        (Source::Hotkey, ..) => Action::Show(Surface::Guide),
        (_, Some(_), _) | (.., WinKey::Off) => Action::Nothing,
        (.., WinKey::Indicators) => Action::Show(Surface::Indicators),
        (.., WinKey::Guide) => Action::Show(Surface::Guide),
    }
}
pub fn closes_with_win(active: (Source, Surface), guide_too: bool) -> bool {
    active.0 == Source::WinHold && (active.1 == Surface::Indicators || guide_too)
}

// ---- where to show -------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge {
    Left,
    Top,
    Right,
    Bottom,
}
impl Edge {
    pub fn horizontal(self) -> bool {
        matches!(self, Edge::Top | Edge::Bottom)
    }
}

/// Whether a taskbar that hides is on screen, from how much of it covers the monitor, and the area that
/// remains. When hidden, a strip is left free so that the pointer can still call it.
pub fn beside_taskbar(monitor: Rect, edge: Edge, scale: f32, covered: (i32, i32)) -> (bool, Rect) {
    let strip = (4. * scale).ceil() as i32;
    let covered = if edge.horizontal() { covered.1 } else { covered.0 };
    let visible = covered > strip;
    let used = if visible { covered } else { strip };
    let mut r = monitor;
    match edge {
        Edge::Left => r.left = (r.left + used).min(r.right),
        Edge::Top => r.top = (r.top + used).min(r.bottom),
        Edge::Right => r.right = (r.right - used).max(r.left),
        Edge::Bottom => r.bottom = (r.bottom - used).max(r.top),
    }
    (visible, r)
}

/// Left, top, right and bottom margins of the guide, with room for the numbers. At 96 dpi.
pub fn margins(edge: Edge, on_right: bool, numbers: bool) -> [f32; 4] {
    let mut m = [16., 16., 16., if numbers { 62. } else { 16. }];
    match edge {
        Edge::Left if !on_right => m[0] = 70.,
        Edge::Top => m[1] = 62.,
        Edge::Right if on_right => m[2] = 70.,
        _ => {}
    }
    m
}

const TALLEST: f32 = 640.;

/// The card: in the middle of one side of the usable area, within its margins, or where the user left it, which is
/// how far it was from the corner of that area at 96 dpi.
pub fn pane(usable: Rect, edge: Edge, on_right: bool, numbers: bool, left_at: Option<(f32, f32)>, scale: f32) -> Rect {
    let [left, top, right, bottom] = margins(edge, on_right, numbers).map(|m| (m * scale).round() as i32);
    let (left, right) = (usable.left + left, usable.right - right);
    let width = ((586. * scale).round() as i32).min(right - left);
    let (top, bottom) = (usable.top + top, usable.bottom - bottom);
    let height = ((TALLEST * scale).round() as i32).min(bottom - top);
    let (left, top) = match left_at {
        // The screen may be a smaller one now.
        Some((x, y)) => (
            (usable.left + (x * scale).round() as i32).min(usable.right - width).max(usable.left),
            (usable.top + (y * scale).round() as i32).min(usable.bottom - height).max(usable.top),
        ),
        None => (if on_right { right - width } else { left }, top + (bottom - top - height) / 2),
    };
    Rect { left, top, right: left + width, bottom: top + height }
}

/// Side of the number boxes at 96 dpi, for the narrowest taskbar button.
pub fn number_size(narrowest: i32, scale: f32) -> f32 {
    (narrowest as f32 / scale - 4.).clamp(28., 40.)
}

/// The buttons that Win + number reach, in order: one per application of the first row, ten at most.
pub fn numbered(buttons: Vec<(String, Rect)>) -> Vec<Rect> {
    let mut found: Vec<(String, Rect)> = vec![];
    for (app, r) in buttons {
        if let Some((last_app, last)) = found.last() {
            if r.left < last.left || r.top < last.top || found.len() == 10 {
                break;
            }
            if app == *last_app {
                continue;
            }
        }
        found.push((app, r));
    }
    found.into_iter().map(|f| f.1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_name(vk: u32) -> String {
        format!("VK {vk}")
    }
    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect { left, top, right, bottom }
    }

    const MANIFEST: &str = "\u{feff}PackageName: A.B # c\nName: \"App\"\nShortcuts:\n  - SectionName: General\n    Properties:\n      - Name: It's new\n        Recommended: true\n        Shortcut:\n        - Win: true\n          Keys: [N, \"<Left>\"]\n  - SectionName: <TASKBAR1-9>Taskbar\n    Properties:\n      - Name: Open\n        Shortcut:\n          - Win: True\n            Keys:\n              - <TASKBAR1-9>\n";

    #[test]
    fn reads_a_manifest_and_lists_it() {
        let m = Manifest::parse(MANIFEST).unwrap();
        assert_eq!((m.name.as_str(), m.sections.len(), m.uses_taskbar()), ("App", 2, true));
        let entry = m.sections[0].entries[0].clone();
        assert_eq!(entry.name, "It's new");
        assert_eq!(caps(&entry.chords[0], &key_name), [Cap::WindowsLogo, Cap::Text("N".into()), Cap::Glyph("\u{E0E2}")]);
        let shape: Vec<_> = rows(&m, &[], "", &str::to_string, &key_name).into_iter().map(|r| if let Row::Shortcut(e) = r { Row::Section(e.name) } else { r }).collect();
        let s = |s: &str| Row::Section(s.into());
        assert_eq!(shape, [Row::Pinned, Row::NothingPinned, Row::Recommended, s("It's new"), s("General"), s("It's new"), Row::Taskbar, Row::TaskbarNote, s("Open")]);
        assert_eq!(rows(&m, &[], "zzzz", &str::to_string, &key_name), []);
        let said = |s: &str| if s == "Open" { "Abrir".into() } else { s.to_string() };
        assert_eq!(rows(&m, &[], "abrir", &said, &key_name).len(), 3, "found in the user's language");
    }

    #[test]
    fn pins_and_unpins() {
        let entry = Manifest::parse(MANIFEST).unwrap().sections[0].entries[0].clone();
        let mut file = json!({});
        toggle_pin(&mut file, "A.B", &entry);
        assert_eq!(pinned(&file, "A.B"), std::slice::from_ref(&entry));
        toggle_pin(&mut file, "A.B", &entry);
        assert_eq!(pinned(&file, "A.B"), []);
    }

    #[test]
    fn picks_the_applications_to_offer() {
        let index = "Index:\n- WindowFilter: '*'\n  BackgroundProcess: true\n  Apps:\n  - 'Shell'\n- WindowFilter: 'a.exe;b.exe'\n  BackgroundProcess: false\n  Apps:\n  - 'Front'\n- WindowFilter: 'c.exe'\n  BackgroundProcess: true\n  Apps:\n  - 'Back'\n";
        let found = applications(index, r"C:\x\B.EXE", |n| (n == "c").then(|| "c-path".into())).unwrap();
        assert_eq!(found, [("Front".into(), Some(r"C:\x\B.EXE".into())), ("Shell".into(), None), ("Back".into(), Some("c-path".into()))]);
        assert_eq!(applications(index, "", |_| None).unwrap(), [("Shell".into(), None)]);
    }

    #[test]
    fn decides_what_to_show() {
        use {Action::*, Source::*, Surface::*};
        let act = |source, excluded, active, key| action(source, excluded, active, key);
        assert_eq!(act(Hotkey, true, None, WinKey::Off), Nothing);
        assert_eq!(act(Hotkey, false, None, WinKey::Off), Show(Guide));
        assert_eq!(act(Hotkey, false, Some((Hotkey, Guide)), WinKey::Off), Close);
        assert_eq!(act(Hotkey, false, Some((WinHold, Guide)), WinKey::Off), Show(Guide));
        assert_eq!(act(WinHold, false, None, WinKey::Indicators), Show(Indicators));
        assert_eq!(act(WinHold, false, None, WinKey::Guide), Show(Guide));
        assert_eq!(act(WinHold, false, Some((Hotkey, Guide)), WinKey::Guide), Nothing);
        assert!(closes_with_win((WinHold, Indicators), false) && !closes_with_win((WinHold, Guide), false) && !closes_with_win((Hotkey, Guide), true));
    }

    #[test]
    fn places_things_around_the_taskbar() {
        let screen = rect(0, 0, 1000, 500);
        assert_eq!(beside_taskbar(screen, Edge::Bottom, 1.5, (1000, 72)), (true, rect(0, 0, 1000, 428)));
        assert_eq!(beside_taskbar(screen, Edge::Left, 1.5, (2, 500)), (false, rect(6, 0, 1000, 500)));
        assert_eq!(margins(Edge::Left, false, true), [70., 16., 16., 62.]);
        assert_eq!(margins(Edge::Right, false, false), [16.; 4]);
        assert_eq!([number_size(30, 1.), number_size(66, 1.5), number_size(200, 1.)], [28., 40., 40.]);
        assert_eq!(pane(screen, Edge::Bottom, false, true, None, 1.), rect(16, 16, 602, 438));
        assert_eq!(pane(screen, Edge::Right, true, false, None, 1.), rect(344, 16, 930, 484));
        let tall = rect(100, 0, 2100, 1032);
        assert_eq!(pane(tall, Edge::Bottom, false, false, None, 1.), rect(116, 196, 702, 836), "no taller than it needs");
        assert_eq!(pane(tall, Edge::Bottom, false, false, Some((300., 50.)), 1.), rect(400, 50, 986, 690));
        assert_eq!(pane(tall, Edge::Bottom, false, false, Some((-9., 5000.)), 1.), rect(100, 392, 686, 1032), "always on the screen");
        let button = |app: &str, x| (app.to_string(), rect(x, 0, x + 40, 40));
        assert_eq!(numbered(vec![button("a", 0), button("a", 40), button("b", 80), button("c", 0)]).len(), 2);
    }
}
