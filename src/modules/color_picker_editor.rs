//! Color Picker's editor: the history, the picked color in every format, its shades, and the list of
//! formats. It runs in a process of its own and only reads and writes PowerToys' files.
use super::color_picker::{PICK_EVENT, remember};
use crate::{
    app::{log_err, tr},
    color::{self, Rgb},
    settings::{Argb, Props, Store},
    settings_ui::{self, Window},
    sys,
    ui::{gfx::*, widgets::*, window, *},
};
use serde_json::{Value, json};
use std::path::PathBuf;
use windows::{
    Win32::{Foundation::*, System::Threading::*, UI::{Input::KeyboardAndMouse::VK_ESCAPE, WindowsAndMessaging::*}},
    core::PCWSTR,
};

const KEY: &str = "ColorPicker";

#[derive(Clone, PartialEq, Debug)]
pub struct Format {
    pub name: String,
    pub shown: bool,
    pub text: String,
}

/// `visiblecolorformats`: an object whose order is the list's.
pub fn formats(p: &Props) -> Vec<Format> {
    match p.0["properties"]["visiblecolorformats"].as_object() {
        Some(o) => o.iter().map(|(name, v)| {
            let text = v["Value"].as_str().filter(|t| !t.is_empty()).or_else(|| color::default_format(name));
            Format { name: name.clone(), shown: v["Key"] == true, text: text.unwrap_or_default().into() }
        }).collect(),
        None => color::NAMES.iter().enumerate().map(|(i, &n)| Format { name: n.into(), shown: i < 3, text: color::default_format(n).unwrap_or_default().into() }).collect(),
    }
}

pub fn save_formats(store: &Store, formats: &[Format], copied: &str) -> std::io::Result<()> {
    Store::update(&store.module_path(KEY), |d| {
        if d.as_object().is_some_and(|o| o.is_empty()) {
            *d = json!({"properties": {}, "name": KEY, "version": "2.1"});
        }
        let map = formats.iter().map(|f| (f.name.clone(), json!({"Key": f.shown, "Value": f.text}))).collect();
        d["properties"]["visiblecolorformats"] = Value::Object(map);
        d["properties"]["copiedcolorrepresentation"] = json!(copied);
    })
}

fn parse_history(v: &Value) -> Vec<Rgb> {
    let parse = |s: &str| {
        let mut p = s.split('|').skip(1).map(str::parse::<u8>);
        Some(Rgb(p.next()?.ok()?, p.next()?.ok()?, p.next()?.ok()?))
    };
    v.as_array().into_iter().flatten().filter_map(|e| parse(e.as_str()?)).collect()
}

fn hex(c: &str) -> Option<Rgb> {
    let c = c.trim().trim_start_matches('#');
    let digits: Vec<u8> = c.chars().map(|d| d.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    match digits[..] {
        [r, g, b] => Some(Rgb(r * 17, g * 17, b * 17)),
        [a, b, c, d, e, f] => Some(Rgb(a << 4 | b, c << 4 | d, e << 4 | f)),
        _ => None,
    }
}

fn argb(Rgb(r, g, b): Rgb) -> Argb {
    Argb { a: 255, r, g, b }
}

/// A format being written.
struct Form {
    at: Option<usize>,
    name: String,
    text: String,
}

pub struct Editor {
    store: Store,
    private: bool,
    host: HWND,
    pub history: Vec<Rgb>,
    pub formats: Vec<Format>,
    copied: String,
    limit: usize,
    on_top: bool,
    /// What the window was last told about staying on top.
    applied: Option<bool>,
    pub selected: usize,
    /// The color being adjusted, as hue, saturation and value.
    adjust: Option<(f64, f64, f64)>,
    pub managing: bool,
    form: Option<Form>,
    error: Option<String>,
}

impl Editor {
    pub fn new(root: PathBuf, private: bool, host: HWND) -> Self {
        let mut e = Self { store: Store { root }, private, host, history: vec![], formats: vec![], copied: String::new(), limit: 20, on_top: true, applied: None, selected: 0, adjust: None, managing: false, form: None, error: None };
        e.reload();
        e
    }
    fn reload(&mut self) {
        // A file being written keeps what was read before.
        if let Ok(doc) = Store::read(&self.store.module_path(KEY)) {
            let p = Props(&doc);
            self.formats = formats(&p);
            self.copied = p.str("copiedcolorrepresentation").unwrap_or("HEX").into();
            self.limit = p.int("colorhistorylimit", 20, 0..=1000) as usize;
            self.on_top = p.bool("editoralwaysontop", true);
        }
        if let Ok(v) = Store::read(&self.history_path()) {
            let history = parse_history(&v);
            // A color just picked is the one to show.
            if history.first() != self.history.first() {
                (self.selected, self.adjust) = (0, None);
            }
            self.history = history;
            self.selected = self.selected.min(self.history.len().saturating_sub(1));
        }
    }
    fn history_path(&self) -> PathBuf {
        self.store.root.join(KEY).join("colorHistory.json")
    }
    fn done(&mut self, r: std::io::Result<()>) {
        self.error = r.as_ref().err().map(ToString::to_string);
        log_err("save the color picker files", r);
        self.reload();
    }
    pub fn add(&mut self, c: Rgb) {
        let r = remember(&self.store, c, self.limit);
        (self.selected, self.adjust) = (0, None);
        self.done(r);
    }
    pub fn delete(&mut self, i: usize) {
        let mut list = self.history.clone();
        list.remove(i);
        let v: Vec<Value> = list.iter().map(|Rgb(r, g, b)| json!(format!("255|{r}|{g}|{b}"))).collect();
        let r = Store::write(&self.history_path(), &Value::Array(v));
        self.adjust = None;
        self.done(r);
    }
    /// Writes the list of formats, and which one is copied.
    fn save_formats(&mut self, formats: Vec<Format>, copied: String) {
        let r = save_formats(&self.store, &formats, &copied);
        self.done(r);
    }
    /// Returns why it cannot be accepted.
    fn accept(&mut self) -> Option<&'static str> {
        let f = self.form.as_ref()?;
        let name = f.name.trim().to_string();
        if name.is_empty() || f.text.is_empty() {
            return Some(tr("Give the format a name and a text.", "Pon un nombre y un texto al formato."));
        }
        if self.formats.iter().enumerate().any(|(i, o)| Some(i) != f.at && o.name.eq_ignore_ascii_case(&name)) {
            return Some(tr("There is already a format with that name.", "Ya hay un formato con ese nombre."));
        }
        let (mut list, mut copied) = (self.formats.clone(), self.copied.clone());
        match f.at {
            Some(i) => {
                if list[i].name == copied {
                    copied.clone_from(&name);
                }
                (list[i].name, list[i].text) = (name, f.text.clone());
            }
            None => list.push(Format { name, shown: true, text: f.text.clone() }),
        }
        self.form = None;
        self.save_formats(list, copied);
        None
    }

    fn pick(&self, ui: &mut Ui) {
        let name = sys::wide(&format!("Local\\{PICK_EVENT}{}", if self.private { "-private" } else { "" }));
        // It only exists while ToysRust is running.
        match unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) } {
            Ok(event) => unsafe {
                let _ = SetEvent(event);
                let _ = CloseHandle(event);
                ui.close = true;
            },
            Err(e) => log_err("ask for a color", Err(e)),
        }
    }

    fn colors(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        const CELL: f32 = 40.;
        let pick = tr("Pick a color", "Elegir un color");
        let pw = ui.button_width(pick, Some('\u{EF3C}'));
        if ui.button(ui.id("pick"), rect(x, y, pw, ROW), pick, Some('\u{EF3C}'), Kind::Accent, true) {
            self.pick(ui);
        }
        let manage = tr("Formats", "Formatos");
        let mw = ui.button_width(manage, Some('\u{E8FD}'));
        if ui.button(ui.id("manage"), rect(x + w - mw - 40., y, mw, ROW), manage, Some('\u{E8FD}'), Kind::Standard, true) {
            (self.managing, self.error) = (true, None);
        }
        if ui.button(ui.id("settings"), rect(x + w - 32., y, 32., ROW), "", Some('\u{E713}'), Kind::Subtle, true) {
            settings_ui::open_window(Window::Settings, &self.store.root, self.private, self.host);
        }
        y += ROW + 16.;
        if let Some(e) = &self.error {
            y += ui.info(x, y, w, Tone::Bad, e) + 8.;
        }
        if self.history.is_empty() {
            return y + ui.paragraph(tr("No colors picked yet.", "Todavía no se ha elegido ningún color."), BODY, x, y, w, ui.th.ink2);
        }

        let per_row = ((w + 8.) / (CELL + 8.)).floor().max(1.) as usize;
        let mut chosen = None;
        for (i, &c) in self.history.iter().enumerate() {
            let r = rect(x + (i % per_row) as f32 * (CELL + 8.), y + (i / per_row) as f32 * (CELL + 8.), CELL, CELL);
            let id = ui.id(("history", i));
            if swatch(ui, id, r, c, i == self.selected) {
                chosen = Some(i);
            }
        }
        y += self.history.len().div_ceil(per_row) as f32 * (CELL + 8.) + 8.;
        if let Some(i) = chosen {
            (self.selected, self.adjust) = (i, None);
        }

        let c = self.adjust.map_or(self.history[self.selected], |(h, s, v)| Rgb::from_hsv(h, s, v));
        let big = rect(x, y, 96., 96.);
        ui.fill(big, 8., argb(c));
        ui.stroke(big, 8., ui.th.line, 1.);
        let title = tr(color::name(c).0, color::name(c).1);
        ui.say(title, HEADING, x + 112., y + 16., w - 112., ui.th.ink);
        let mut shade = None;
        for (i, v) in c.variations().into_iter().enumerate() {
            let id = ui.id(("shade", i));
            if swatch(ui, id, rect(x + 112. + i as f32 * 48., y + 36., 40., 28.), v, false) {
                shade = Some(v);
            }
        }
        let del = tr("Delete from history", "Quitar del historial");
        let dw = ui.button_width(del, Some('\u{E74D}'));
        let delete = ui.button(ui.id("delete"), rect(x + 112., y + 70., dw, 28.), del, Some('\u{E74D}'), Kind::Subtle, self.adjust.is_none());
        y += 112.;

        for f in self.formats.iter().filter(|f| f.shown) {
            let text = color::format_named(c, &f.text, tr);
            let r = rect(x, y, w, 40.);
            ui.card(r);
            ui.say(&f.name, STRONG, x + PAD, r.cy(), 90., ui.th.ink2);
            ui.say(&text, MONO, x + PAD + 100., r.cy(), w - PAD * 2. - 140., ui.th.ink);
            if ui.button(ui.id(("copy", &f.name)), rect(r.right() - 40., y + 4., 32., 32.), "", Some('\u{E8C8}'), Kind::Subtle, true) && !sys::set_clipboard(&text) {
                self.error = Some(tr("The clipboard is in use by another program.", "Otro programa está usando el portapapeles.").into());
            }
            if let Some(n) = ui.nodes.last_mut() {
                n.name = format!("{} {}", tr("Copy", "Copiar"), f.name);
            }
            y += 44.;
        }

        y += 12.;
        ui.heading(tr("Adjust", "Ajustar"), HEADING, x, y + 10., w);
        y += 28.;
        let (mut h, mut s, mut v) = self.adjust.unwrap_or_else(|| c.hsv());
        for (title, value, max) in [(tr("Hue", "Tono"), &mut h, 360.), (tr("Saturation", "Saturación"), &mut s, 1.), (tr("Brightness", "Brillo"), &mut v, 1.)] {
            ui.say(title, BODY, x, y + 16., 100., ui.th.ink);
            ui.label = (title.to_string(), String::new());
            if let Some(n) = ui.slider(ui.id(title), rect(x + 110., y, w - 110., ROW), *value, Span { min: 0., max, step: if max > 1. { 1. } else { 0.01 } }, true) {
                *value = n;
                self.adjust = Some((0., 0., 0.));
            }
            y += ROW + 4.;
        }
        if self.adjust.is_some() {
            self.adjust = Some((h, s, v));
        }
        ui.say("HEX", BODY, x, y + 16., 100., ui.th.ink);
        ui.label = ("HEX".into(), String::new());
        let value = format!("#{:02X}{:02X}{:02X}", c.0, c.1, c.2);
        if let Typed::Done(t) = ui.text_box(ui.id("hex"), rect(x + 110., y, 140., ROW), &value, BoxOpts { mono: true, ..Default::default() })
            && let Some(typed) = hex(&t).filter(|&t| t != c)
        {
            self.adjust = Some(typed.hsv());
        }
        ui.label = Default::default();
        let add = tr("Add to history", "Añadir al historial");
        let aw = ui.button_width(add, None);
        let added = ui.button(ui.id("add"), rect(x + 262., y, aw, ROW), add, None, Kind::Accent, self.adjust.is_some());
        y += ROW;

        if let Some(v) = shade {
            self.add(v);
        } else if added {
            self.add(c);
        } else if delete {
            self.delete(self.selected);
        }
        y
    }

    fn manage(&mut self, ui: &mut Ui, x: f32, mut y: f32, w: f32) -> f32 {
        if ui.button(ui.id("back"), rect(x, y, 32., ROW), "", Some('\u{E72B}'), Kind::Subtle, true) {
            (self.managing, self.form, self.error) = (false, None, None);
        }
        if let Some(n) = ui.nodes.last_mut() {
            n.name = tr("Back", "Atrás").into();
        }
        ui.heading(tr("Color formats", "Formatos de color"), TITLE, x + 44., y + 16., w - 44.);
        y += ROW + 16.;
        if let Some(e) = &self.error {
            y += ui.info(x, y, w, Tone::Bad, e) + 8.;
        }
        if let Some(f) = &mut self.form {
            for (title, value) in [(tr("Name", "Nombre"), &mut f.name), (tr("Format", "Formato"), &mut f.text)] {
                ui.say(title, BODY, x, y + 16., 90., ui.th.ink);
                ui.label = (title.to_string(), String::new());
                if let Typed::Changed(t) | Typed::Done(t) = ui.text_box(ui.id(title), rect(x + 100., y, w - 100., ROW), value, BoxOpts { mono: true, ..Default::default() }) {
                    *value = t;
                }
                y += ROW + 8.;
            }
            ui.label = Default::default();
            let sample = self.history.get(self.selected).copied().unwrap_or(Rgb(255, 128, 0));
            ui.say(&color::format_named(sample, &f.text, tr), MONO, x + 100., y + 8., w - 100., ui.th.ink2);
            y += 24.;
            y += ui.paragraph(
                tr("%Re %Gr %Bl red, green, blue; %Hu hue; %Sl %Ll HSL; %Sb %Br HSB; %Cy %Ma %Ye %Bk CMYK; %Na name. A letter after them changes the style: %ReX is FF.",
                    "%Re %Gr %Bl rojo, verde, azul; %Hu tono; %Sl %Ll HSL; %Sb %Br HSB; %Cy %Ma %Ye %Bk CMYK; %Na nombre. Una letra detrás cambia el estilo: %ReX es FF."),
                CAPTION, x, y, w, ui.th.ink2,
            ) + 12.;
            let (save, cancel) = (tr("Save", "Guardar"), tr("Cancel", "Cancelar"));
            let sw = ui.button_width(save, None).max(96.);
            let cw = ui.button_width(cancel, None).max(96.);
            let saved = ui.button(ui.id("save"), rect(x, y, sw, ROW), save, None, Kind::Accent, true);
            if ui.button(ui.id("cancel"), rect(x + sw + 8., y, cw, ROW), cancel, None, Kind::Standard, true) {
                (self.form, self.error) = (None, None);
            } else if saved {
                self.error = self.accept().map(Into::into);
            }
            return y + ROW;
        }
        let (mut list, mut copied, mut edit) = (self.formats.clone(), self.copied.clone(), None);
        let count = list.len();
        let mut change = None;
        for (i, f) in self.formats.iter().enumerate() {
            let r = rect(x, y, w, 48.);
            ui.card(r);
            ui.scope(("format", &f.name), |ui| {
                ui.label = (f.name.clone(), String::new());
                if ui.toggle(ui.id("shown"), x + PAD + 40., r.cy(), f.shown, true) {
                    change = Some((i, '!'));
                }
                ui.say(&f.name, STRONG, x + PAD + 52., r.cy() - 9., w - 260., ui.th.ink);
                ui.say(&f.text, CAPTION, x + PAD + 52., r.cy() + 10., w - 260., ui.th.ink2);
                let buttons = [
                    ('c', if f.name == copied { '\u{E73E}' } else { '\u{E8C8}' }, tr("Copy this one when picking", "Copiar este al elegir"), true),
                    ('u', '\u{E70E}', tr("Move up", "Subir"), i > 0),
                    ('d', '\u{E70D}', tr("Move down", "Bajar"), i + 1 < count),
                    ('e', '\u{E70F}', tr("Edit", "Editar"), true),
                    ('x', '\u{E74D}', tr("Delete", "Eliminar"), count > 1),
                ];
                for (n, (what, icon, tip, enabled)) in buttons.into_iter().enumerate() {
                    let id = ui.id(what);
                    let kind = if what == 'c' && f.name == copied { Kind::Accent } else { Kind::Subtle };
                    if ui.button(id, rect(r.right() - 176. + n as f32 * 34., r.y + 8., 32., 32.), "", Some(icon), kind, enabled) {
                        change = Some((i, what));
                    }
                    if let Some(node) = ui.nodes.last_mut() {
                        node.name = format!("{tip}: {}", f.name);
                    }
                    ui.tip(id, tip);
                }
            });
            y += 52.;
        }
        ui.label = Default::default();
        let new = tr("New format", "Nuevo formato");
        let nw = ui.button_width(new, Some('\u{E710}'));
        if ui.button(ui.id("new"), rect(x, y + 4., nw, ROW), new, Some('\u{E710}'), Kind::Accent, true) {
            (self.form, self.error) = (Some(Form { at: None, name: String::new(), text: String::new() }), None);
        }
        if let Some((i, what)) = change {
            match what {
                '!' => list[i].shown ^= true,
                'c' => copied.clone_from(&list[i].name),
                'u' => list.swap(i, i - 1),
                'd' => list.swap(i, i + 1),
                'x' => {
                    if list.remove(i).name == copied {
                        copied.clone_from(&list[0].name);
                    }
                }
                _ => edit = Some(i),
            }
            match edit {
                Some(i) => (self.form, self.error) = (Some(Form { at: Some(i), name: list[i].name.clone(), text: list[i].text.clone() }), None),
                None => self.save_formats(list, copied),
            }
        }
        y + 4. + ROW
    }
}

/// A clickable square of color.
fn swatch(ui: &mut Ui, id: Id, r: Rect, c: Rgb, chosen: bool) -> bool {
    let name = format!("#{:02X}{:02X}{:02X}", c.0, c.1, c.2);
    let pressed = ui.button(id, r, "", None, Kind::Subtle, true);
    ui.fill(r, 6., argb(c));
    ui.stroke(r, 6., if chosen { ui.th.ink } else { ui.th.line }, if chosen { 2.5 } else { 1. });
    if let Some(n) = ui.nodes.last_mut() {
        n.name = name.clone();
    }
    ui.tip(id, &name);
    pressed
}

impl View for Editor {
    fn view(&mut self, ui: &mut Ui) {
        if self.applied != Some(self.on_top) {
            self.applied = Some(self.on_top);
            let z = if self.on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
            let _ = unsafe { SetWindowPos(sys::host(), Some(z), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
        }
        let (w, h) = ui.size;
        ui.icon('\u{E790}', 16., 24., window::CAPTION / 2., ui.th.accent);
        ui.say("Color Picker", STRONG, 42., window::CAPTION / 2., 200., ui.th.ink);
        let panel = rect(8., window::CAPTION, w - 16., h - window::CAPTION - 8.);
        ui.card(panel);
        let page = if self.managing { "formats" } else { "colors" };
        ui.scroll_area(ui.id(page), panel.inset(1., 1.), |ui, top| {
            let cw = (panel.w - 40.).min(720.);
            let x = panel.x + (panel.w - cw) / 2.;
            let y = if self.managing { self.manage(ui, x, top + 16., cw) } else { self.colors(ui, x, top + 16., cw) };
            y + 24.
        });
        ui.caption_buttons();
        if ui.shortcut(VK_ESCAPE, false) {
            if self.managing {
                (self.managing, self.form, self.error) = (false, None, None);
            } else {
                ui.close = true;
            }
        }
    }

    fn notice(&mut self, _ui: &mut Ui, n: Notice) {
        match n {
            Notice::Signal | Notice::Active(true) => self.reload(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::Theme;
    use std::fs;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("toysrust-colors-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(KEY)).unwrap();
        dir
    }
    fn sample(root: &std::path::Path) {
        Store::write(&root.join(KEY).join("colorHistory.json"), &json!(["255|255|128|0", "255|0|120|215", "255|16|124|16"])).unwrap();
    }
    fn start(view: &mut Editor, size: (f32, f32)) -> Ui {
        let mut ui = Ui::new(Theme::plain(true, Argb::rgb(0x4CC2FF))).unwrap();
        (ui.size, ui.motion, ui.now, ui.clipboard) = (size, false, 1000., Clipboard::Local(String::new()));
        ui.pass(view);
        ui
    }
    fn click(ui: &mut Ui, view: &mut Editor, name: &str) {
        let found = ui.nodes.iter().find(|n| n.name == name);
        let id = found.unwrap_or_else(|| panic!("{name}: {:?}", ui.nodes.iter().map(|n| &n.name).collect::<Vec<_>>())).id;
        ui.click(view, id);
        ui.pass(view);
    }

    #[test]
    fn history_and_formats_are_edited_in_powertoys_files() {
        let root = temp("edit");
        sample(&root);
        let mut view = Editor::new(root.clone(), true, HWND::default());
        assert_eq!((view.history.len(), view.formats.len(), view.formats.iter().filter(|f| f.shown).count()), (3, 16, 3));
        let mut ui = start(&mut view, (720., 3000.));
        assert!(ui.cut.is_empty(), "{:?}", ui.cut);
        // A shade goes to the history, and becomes the selected color.
        view.add(view.history[0].variations()[2]);
        assert_eq!(view.history.len(), 4);
        click(&mut ui, &mut view, tr("Delete from history", "Quitar del historial"));
        assert_eq!(view.history[0], Rgb(255, 128, 0));

        click(&mut ui, &mut view, tr("Formats", "Formatos"));
        click(&mut ui, &mut view, &format!("{}: RGB", tr("Move up", "Subir")));
        click(&mut ui, &mut view, &format!("{}: RGB", tr("Copy this one when picking", "Copiar este al elegir")));
        click(&mut ui, &mut view, &format!("{}: HEX", tr("Delete", "Eliminar")));
        click(&mut ui, &mut view, tr("New format", "Nuevo formato"));
        click(&mut ui, &mut view, tr("Save", "Guardar"));
        assert!(view.error.is_some());
        let f = view.form.as_mut().unwrap();
        (f.name, f.text) = ("rgb".into(), "%Na".into());
        click(&mut ui, &mut view, tr("Save", "Guardar"));
        assert!(view.form.is_some(), "the name is taken");
        view.form.as_mut().unwrap().name = "Named".into();
        click(&mut ui, &mut view, tr("Save", "Guardar"));
        let doc = Store::read(&root.join(KEY).join("settings.json")).unwrap();
        let saved = formats(&Props(&doc));
        assert_eq!((saved.len(), saved[0].name.as_str(), saved.last().unwrap().name.as_str()), (16, "RGB", "Named"));
        assert_eq!(doc["properties"]["copiedcolorrepresentation"], "RGB");
        assert_eq!(doc["properties"]["visiblecolorformats"]["Named"], json!({"Key": true, "Value": "%Na"}));
        assert!(ui.cut.is_empty(), "{:?}", ui.cut);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn typed_hex_colors() {
        assert_eq!((hex("#ff8000"), hex("F80"), hex("12345")), (Some(Rgb(255, 128, 0)), Some(Rgb(255, 136, 0)), None));
    }

    #[test]
    #[ignore = "needs a desktop: opens windows off screen"]
    fn color_windows() {
        let root = temp("capture");
        sample(&root);
        for (name, managing) in [("colors", false), ("color-formats", true)] {
            let data = root.clone();
            crate::settings_ui::tests::capture::shot(name, (720., 700.), false, move || {
                let mut view = Editor::new(data, true, HWND::default());
                view.managing = managing;
                view.applied = Some(view.on_top);
                Box::new(view)
            });
        }
        fs::remove_dir_all(root).unwrap();
    }
}
