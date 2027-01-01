//! A small toolkit for ToysRust's own windows. The interface is described anew on every pass by a
//! `View`; `Ui` keeps what must survive between passes (focus, scrolling, animations, text being
//! edited) and records what to draw. Every input event runs one pass; one more pass paints. Nothing
//! runs while nothing happens.
pub mod access;
pub mod edit;
pub mod gfx;
pub mod glass;
pub mod hotkey;
mod markdown;
mod quiet;
pub mod theme;
pub mod widgets;
pub mod window;

use crate::settings::Argb;
use edit::Edit;
use gfx::*;
use std::{collections::HashMap, rc::Rc};
use theme::{Mode, Theme};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

pub type Id = u64;

pub fn id_of(parent: Id, name: impl std::hash::Hash) -> Id {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (parent, name).hash(&mut h);
    h.finish() | 1
}

pub trait View {
    fn view(&mut self, ui: &mut Ui);
    /// Something happened to the window itself.
    fn notice(&mut self, _ui: &mut Ui, _n: Notice) {}
}

pub enum Notice {
    /// The window became the active one, or stopped being it.
    Active(bool),
    /// The handle given to `window::run` was signaled.
    Signal,
    /// The window was moved.
    Moved,
    /// The user has finished moving or resizing it.
    Placed,
    /// Another launch sent its command line.
    Message(String),
    /// Colors or animation settings of Windows changed.
    SystemColors,
    /// For a bar of the screen's edge: another program fills the screen, or has stopped.
    FullScreen(bool),
    Closing,
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ev {
    Press { id: Id, at: (f32, f32), clicks: u32, shift: bool },
    Drag { id: Id, at: (f32, f32) },
    /// Mouse, Space or Enter, or an assistive program.
    Click(Id),
    Key { vk: u16, mods: Mods },
    Char(u16),
    SetText(Id, String),
    SetNumber(Id, f64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Role {
    Button,
    Link,
    Toggle(bool),
    /// One of several; `true` if chosen.
    Choice(bool),
    ListItem(bool),
    Nav(bool),
    Combo { open: bool, value: String },
    Expander(bool),
    Edit(String),
    Slider { value: f64, min: f64, max: f64, step: f64 },
    Text,
    /// A message that appears, such as the result of an action: read out when it shows up.
    Alert,
    Heading,
    /// Covers what is below a popup.
    Barrier,
    Handle,
}

/// Something on screen that reacts to the user or that assistive programs should know about.
#[derive(Clone, Debug)]
pub struct Node {
    pub id: Id,
    /// Visible part.
    pub rect: Rect,
    pub role: Role,
    pub name: String,
    pub help: String,
    pub enabled: bool,
    pub focusable: bool,
    /// Members of a group are one Tab stop and are walked with the arrows.
    pub group: Id,
    pub layer: usize,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub struct State {
    pub hover: bool,
    pub press: bool,
    pub focus: bool,
}

#[derive(Clone, Copy)]
struct Anim {
    from: f32,
    to: f32,
    start: f64,
    ms: f32,
}

#[derive(Clone, Copy, Default)]
struct Scroll {
    pos: f32,
    max: f32,
}

struct Popup {
    owner: Id,
    /// Closed by clicking elsewhere, unlike a dialog.
    light: bool,
    opened: f64,
    return_to: Id,
    shown: bool,
}

struct Editing {
    id: Id,
    edit: Edit,
    scroll: (f32, f32),
    /// The mouse is selecting text.
    selecting: bool,
    since: f64,
}

pub enum Clipboard {
    System,
    /// For tests, which must not touch the user's.
    Local(String),
}

const LAYERS: usize = 5;
const TIP: usize = LAYERS - 1;

pub struct Ui {
    pub text: TextEngine,
    pub th: Theme,
    /// For a flyout that can be moved and resized: heights of its top and bottom strips, whose empty
    /// parts drag it.
    pub strips: Option<(f32, f32)>,
    /// The user is moving or resizing the window.
    pub sizing: bool,
    /// Alt is held, alone.
    pub alt: bool,
    /// A material other than the one chosen for all windows.
    pub material: Option<crate::material::Kind>,
    /// Which theme the view wants; the window loads it again when Windows changes its colors.
    pub mode: Mode,
    /// `prefs::look` when the theme was made.
    look: (usize, u32, bool),
    pub size: (f32, f32),
    /// The window goes from right to left. Views, nodes and the mouse work as if it did not: what is drawn is
    /// mirrored at the end of a pass, and the points of the window with `flip`.
    pub rtl: bool,
    pub scale: f32,
    /// Whether the user wants animations.
    pub motion: bool,
    pub maximized: bool,
    pub active_window: bool,
    /// Milliseconds.
    pub now: f64,
    pub clipboard: Clipboard,
    /// The view asks for the window to close.
    pub close: bool,
    /// The view does not want the window to close now: it has something to ask first.
    pub keep: bool,
    /// The view wants to cover this area of the screen, without any frame: left, top, right, bottom.
    pub full: Option<(i32, i32, i32, i32)>,
    /// The view draws something that follows the pointer. Cleared at every pass.
    pub follow: bool,
    /// Multiplies the opacity of what is drawn.
    pub fade: f32,
    /// Name and description of the next control, for assistive programs.
    pub label: (String, String),
    pub event: Option<Ev>,
    pub nodes: Vec<Node>,
    prev: Vec<Node>,
    layers: [Vec<Cmd>; LAYERS],
    layer: usize,
    clips: Vec<Rect>,
    scopes: Vec<Id>,
    hot: Id,
    hot_since: f64,
    active: Id,
    pub focus: Id,
    /// The focus came from the keyboard, so it must be visible.
    pub focus_ring: bool,
    reveal: Id,
    mouse: (f32, f32),
    last_press: (f64, (f32, f32), u32),
    anims: HashMap<Id, Anim>,
    scrolls: HashMap<Id, Scroll>,
    areas: Vec<(Id, Rect, usize)>,
    prev_areas: Vec<(Id, Rect, usize)>,
    in_area: Option<(Id, Rect)>,
    popups: Vec<Popup>,
    editing: Option<Editing>,
    /// Text of the box that has just lost the focus.
    blurred: Option<(Id, String)>,
    used: bool,
    moving: bool,
    wake: Option<f64>,
    /// Where the text caret is, for the IME window.
    pub caret: Option<Rect>,
    /// Wheel lines turned where no scroll area took them, positive upwards, for the view to use.
    pub spin: f32,
    /// The same in notches of a mouse wheel.
    pub notches: f32,
    /// Work that moves or creates windows, done after painting because it sends messages.
    pub after: Vec<Box<dyn FnOnce()>>,
    /// Texts that did not fit, to find them in tests.
    pub cut: Vec<String>,
}

/// cubic-bezier(0.1, 0.9, 0.2, 1): starts fast and settles, like the rest of Windows.
fn ease(x: f32) -> f32 {
    let b = |t: f32, a: f32, c: f32| 3. * (1. - t) * (1. - t) * t * a + 3. * (1. - t) * t * t * c + t * t * t;
    let (mut lo, mut hi) = (0., 1.);
    for _ in 0..12 {
        let t = (lo + hi) / 2.;
        if b(t, 0.1, 0.2) < x { lo = t } else { hi = t }
    }
    b(lo, 0.9, 1.)
}

/// The arrow that goes the other way. With Alt they are "back" and "forward", whatever the language.
fn other_arrow(vk: u16, mods: Mods) -> u16 {
    match VIRTUAL_KEY(vk) {
        VK_LEFT if !mods.alt => VK_RIGHT.0,
        VK_RIGHT if !mods.alt => VK_LEFT.0,
        _ => vk,
    }
}

impl Ui {
    /// The view's own choice of theme.
    pub fn set_mode(&mut self, mode: Mode) {
        let look = crate::prefs::look();
        if mode != self.mode || look != self.look {
            (self.mode, self.look, self.th) = (mode, look, Theme::load(mode));
        }
    }
    pub fn new(th: Theme) -> windows::core::Result<Self> {
        Ok(Self {
            text: TextEngine::new()?,
            th,
            strips: None,
            sizing: false,
            alt: false,
            material: None,
            mode: Mode::System,
            look: crate::prefs::look(),
            size: (0., 0.),
            rtl: false,
            scale: 1.,
            motion: true,
            maximized: false,
            active_window: true,
            now: 0.,
            clipboard: Clipboard::System,
            close: false, keep: false,
            full: None,
            follow: false,
            fade: 1.,
            label: Default::default(),
            event: None,
            nodes: vec![],
            prev: vec![],
            layers: Default::default(),
            layer: 0,
            clips: vec![],
            scopes: vec![1],
            hot: 0,
            hot_since: 0.,
            active: 0,
            focus: 0,
            focus_ring: false,
            reveal: 0,
            mouse: (-1., -1.),
            last_press: (-1e9, (0., 0.), 0),
            anims: HashMap::new(),
            scrolls: HashMap::new(),
            areas: vec![],
            prev_areas: vec![],
            in_area: None,
            popups: vec![],
            editing: None,
            blurred: None,
            used: false,
            moving: false,
            wake: None,
            caret: None,
            spin: 0.,
            notches: 0.,
            after: vec![],
            cut: vec![],
        })
    }

    // ---- passes ------------------------------------------------------------

    /// Runs the view once. Afterwards `layers()` holds the drawing.
    pub fn pass(&mut self, view: &mut dyn View) {
        self.rtl = crate::lang::rtl();
        self.prev = std::mem::take(&mut self.nodes);
        self.prev_areas = std::mem::take(&mut self.areas);
        self.layers.iter_mut().for_each(Vec::clear);
        self.cut.clear();
        (self.layer, self.fade, self.moving, self.wake, self.caret) = (0, 1., false, None, None);
        self.clips = vec![rect(0., 0., self.size.0, self.size.1)];
        self.follow = false;
        self.popups.iter_mut().for_each(|p| p.shown = false);
        self.text.next_frame();
        view.view(self);
        self.blurred = None;
        self.reveal = 0;
        // A popup whose control is gone goes with it.
        if let Some(i) = self.popups.iter().position(|p| !p.shown && p.opened < self.now) {
            self.popups.truncate(i);
        }
        let node = self.nodes.iter().find(|n| n.id == self.focus);
        if self.focus != 0 && node.is_none_or(|n| n.layer < self.popups.len()) && self.popups.last().is_none_or(|p| p.shown) {
            let inside = |n: &&Node| n.focusable && n.layer == self.popups.len();
            let chosen = |n: &&Node| inside(n) && matches!(n.role, Role::ListItem(true) | Role::Choice(true));
            let next = if self.popups.is_empty() { None } else { self.nodes.iter().find(chosen).or_else(|| self.nodes.iter().find(inside)) };
            self.set_focus(next.map_or(0, |n| n.id), self.focus_ring);
            self.reveal = self.focus;
        }
        if self.editing.as_ref().is_some_and(|e| e.id != self.focus) {
            self.editing = None;
        }
        if self.rtl {
            let w = self.size.0;
            self.layers.iter_mut().flatten().for_each(|c| c.mirror(w));
            self.caret = self.caret.map(|r| r.mirror(w));
        }
    }
    /// From a point of the window to where the view has it.
    pub fn flip(&self, (x, y): (f32, f32)) -> (f32, f32) {
        (if self.rtl { self.size.0 - x } else { x }, y)
    }
    /// `f` draws in `r` something that is the same in every language, such as a picture of the screen: neither what
    /// it draws nor the mouse nor the arrow keys are mirrored there.
    pub fn straight<R>(&mut self, r: Rect, f: impl FnOnce(&mut Self) -> R) -> R {
        if !self.rtl {
            return f(self);
        }
        let axis = r.x + r.right();
        let (mouse, event, caret) = (self.mouse, self.event.clone(), self.caret.take());
        let from = (self.layers.each_ref().map(Vec::len), self.nodes.len(), self.areas.len());
        // Out of the window there is nothing to mirror.
        if mouse != (-1., -1.) {
            self.mouse.0 = axis - mouse.0;
        }
        match &mut self.event {
            Some(Ev::Press { at, .. } | Ev::Drag { at, .. }) => at.0 = axis - at.0,
            Some(Ev::Key { vk, mods }) => *vk = other_arrow(*vk, *mods),
            _ => {}
        }
        self.clips.push(self.clip_rect().mirror(axis));
        self.rtl = false;
        let out = f(self);
        self.rtl = true;
        self.clips.pop();
        (self.mouse, self.event) = (mouse, event);
        for (layer, from) in self.layers.iter_mut().zip(from.0) {
            layer[from..].iter_mut().for_each(|c| c.mirror(axis));
        }
        self.nodes[from.1..].iter_mut().for_each(|n| n.rect = n.rect.mirror(axis));
        self.areas[from.2..].iter_mut().for_each(|a| a.1 = a.1.mirror(axis));
        self.caret = self.caret.map(|r| r.mirror(axis)).or(caret);
        out
    }
    fn send(&mut self, view: &mut dyn View, ev: Ev) -> bool {
        self.used = false;
        self.event = Some(ev);
        self.pass(view);
        self.event = None;
        if self.blurred.is_some() {
            self.pass(view);
        }
        self.used
    }
    pub fn layers(&self) -> &[Vec<Cmd>] {
        &self.layers
    }
    /// When to paint again if nothing else happens: now, at some time, or never.
    pub fn next_paint(&self) -> Option<f64> {
        if self.moving { Some(self.now) } else { self.wake }
    }
    pub fn wake_at(&mut self, t: f64) {
        self.wake = Some(self.wake.map_or(t, |w| w.min(t)));
    }

    // ---- input -------------------------------------------------------------

    fn hit(&self, pt: (f32, f32)) -> Option<&Node> {
        self.nodes.iter().enumerate().filter(|(_, n)| n.rect.has(pt) && !matches!(n.role, Role::Text | Role::Heading)).max_by_key(|(i, n)| (n.layer, *i)).map(|(_, n)| n)
    }
    /// Whether the title bar can be dragged from here.
    pub fn is_free(&self, pt: (f32, f32)) -> bool {
        self.hit(pt).is_none_or(|n| n.role == Role::Barrier)
    }
    pub fn node_at(&self, pt: (f32, f32)) -> Option<&Node> {
        self.hit(pt).filter(|n| n.role != Role::Barrier)
    }
    /// Whether a click outside closes what is open.
    pub fn light_popup(&self) -> bool {
        self.popups.last().is_some_and(|p| p.light)
    }
    pub fn hot_role(&self) -> Option<&Role> {
        let n = self.nodes.iter().find(|n| n.id == self.hot && n.enabled)?;
        Some(&n.role)
    }
    /// Returns whether something must be painted again.
    pub fn mouse_move(&mut self, view: &mut dyn View, pt: (f32, f32)) -> bool {
        self.mouse = pt;
        let hot = self.hit(pt).map_or(0, |n| n.id);
        let changed = hot != self.hot;
        if changed {
            (self.hot, self.hot_since) = (hot, self.now);
        }
        if self.active != 0 {
            self.send(view, Ev::Drag { id: self.active, at: pt });
            return true;
        }
        changed || self.follow
    }
    pub fn mouse_down(&mut self, view: &mut dyn View, pt: (f32, f32), shift: bool) {
        self.mouse_move(view, pt);
        let Some(n) = self.hit(pt).cloned() else { return self.focus_to(view, 0, false) };
        if n.role == Role::Barrier {
            if self.light_popup() {
                self.close_popup();
            }
            return;
        }
        if !n.enabled {
            return;
        }
        let (t, at, clicks) = self.last_press;
        let near = (at.0 - pt.0).abs() < 4. && (at.1 - pt.1).abs() < 4.;
        let clicks = if self.now - t < unsafe { GetDoubleClickTime() } as f64 && near { clicks + 1 } else { 1 };
        self.last_press = (self.now, pt, clicks);
        self.active = n.id;
        if n.focusable {
            self.set_focus(n.id, false);
        } else if n.role != Role::Handle {
            self.set_focus(0, false);
        }
        self.send(view, Ev::Press { id: n.id, at: pt, clicks, shift });
    }
    pub fn mouse_up(&mut self, view: &mut dyn View, pt: (f32, f32)) {
        let active = std::mem::take(&mut self.active);
        self.mouse_move(view, pt);
        if active != 0 && active == self.hot {
            self.click(view, active);
        } else if active != 0 {
            // Lets a slider know that the drag is over.
            self.send(view, Ev::Click(0));
        }
    }
    /// The capture was lost: whatever was pressed is no longer.
    pub fn mouse_cancel(&mut self) {
        self.active = 0;
    }
    /// Whether the mouse button is held down on something.
    pub fn holding(&self) -> bool {
        self.active != 0
    }
    pub fn mouse_leave(&mut self) {
        self.mouse = (-1., -1.);
        self.hot = 0;
    }
    pub fn click(&mut self, view: &mut dyn View, id: Id) {
        if self.nodes.iter().any(|n| n.id == id && n.enabled) {
            self.send(view, Ev::Click(id));
        }
    }
    pub fn set_value(&mut self, view: &mut dyn View, ev: Ev) {
        self.send(view, ev);
    }
    /// `lines` is positive upwards.
    pub fn wheel(&mut self, pt: (f32, f32), lines: f32, notches: f32) {
        let area = self.areas.iter().filter(|(id, r, _)| r.has(pt) && self.scrolls.get(id).is_some_and(|s| s.max > 0.)).max_by_key(|a| a.2);
        // What is below a popup does not scroll.
        if let Some(&(id, _, layer)) = area
            && layer == self.popups.len()
        {
            self.scroll_by(id, -lines * 40.);
        } else {
            self.spin += lines;
            self.notches += notches;
        }
    }
    fn scroll_by(&mut self, id: Id, dy: f32) {
        let s = self.scrolls.entry(id).or_default();
        s.pos = (s.pos + dy).clamp(0., s.max);
    }
    pub fn scroll_to(&mut self, id: Id, pos: f32) {
        self.scrolls.entry(id).or_default().pos = pos;
        self.anims.remove(&id_of(id, "scroll"));
    }
    /// Returns whether the key was used.
    pub fn key(&mut self, view: &mut dyn View, vk: u16, mods: Mods) -> bool {
        // Towards the end of the line is to the left.
        let vk = if self.rtl { other_arrow(vk, mods) } else { vk };
        if self.send(view, Ev::Key { vk, mods }) {
            return true;
        }
        let vk = VIRTUAL_KEY(vk);
        let node = self.nodes.iter().find(|n| n.id == self.focus).cloned();
        match (vk, node) {
            (VK_TAB, _) if !mods.ctrl && !mods.alt => {
                let next = self.tab_stop(!mods.shift);
                self.focus_to(view, next, true);
            }
            (VK_ESCAPE, _) if !self.popups.is_empty() => self.close_popup(),
            (VK_SPACE | VK_RETURN, Some(n)) if !matches!(n.role, Role::Edit(_)) => self.click(view, n.id),
            (VK_UP | VK_LEFT | VK_DOWN | VK_RIGHT | VK_HOME | VK_END, Some(n)) if n.group != 0 => {
                let group: Vec<Id> = self.nodes.iter().filter(|m| m.group == n.group && m.enabled).map(|m| m.id).collect();
                let at = group.iter().position(|i| *i == n.id).unwrap_or(0);
                let to = match vk {
                    VK_HOME => 0,
                    VK_END => group.len() - 1,
                    VK_UP | VK_LEFT => at.saturating_sub(1),
                    _ => (at + 1).min(group.len() - 1),
                };
                if to != at {
                    self.focus_to(view, group[to], true);
                    if matches!(n.role, Role::Choice(_)) {
                        self.click(view, group[to]);
                    }
                }
            }
            (VK_PRIOR | VK_NEXT | VK_UP | VK_DOWN | VK_HOME | VK_END, _) => {
                let Some(&(id, r, _)) = self.areas.iter().rfind(|a| a.2 == self.popups.len()) else { return false };
                let dy = match vk {
                    VK_PRIOR => -r.h * 0.9,
                    VK_NEXT => r.h * 0.9,
                    VK_UP => -40.,
                    VK_DOWN => 40.,
                    VK_HOME => -1e6,
                    _ => 1e6,
                };
                self.scroll_by(id, dy);
            }
            _ => return false,
        }
        true
    }
    pub fn char(&mut self, view: &mut dyn View, c: u16) {
        if self.editing.is_some() {
            self.send(view, Ev::Char(c));
        }
    }

    fn tab_stop(&self, forward: bool) -> Id {
        let layer = self.popups.len();
        let mut stops: Vec<&Node> = vec![];
        for n in self.nodes.iter().filter(|n| n.focusable && n.enabled && n.layer == layer) {
            match stops.iter_mut().find(|s| n.group != 0 && s.group == n.group) {
                // The focused or chosen member stands for its group.
                Some(s) => {
                    if s.id != self.focus && (n.id == self.focus || matches!(n.role, Role::Choice(true) | Role::Nav(true) | Role::ListItem(true))) {
                        *s = n;
                    }
                }
                None => stops.push(n),
            }
        }
        if stops.is_empty() {
            return 0;
        }
        let at = stops.iter().position(|n| n.id == self.focus);
        let i = match (at, forward) {
            (Some(i), true) => (i + 1) % stops.len(),
            (Some(i), false) => (i + stops.len() - 1) % stops.len(),
            (None, true) => 0,
            (None, false) => stops.len() - 1,
        };
        stops[i].id
    }
    pub fn focus_to(&mut self, view: &mut dyn View, id: Id, ring: bool) {
        self.set_focus(id, ring);
        self.reveal = if ring { id } else { 0 };
        self.pass(view);
    }
    pub fn set_focus(&mut self, id: Id, ring: bool) {
        self.focus_ring = ring;
        if self.focus != id {
            if let Some(e) = self.editing.take() {
                self.blurred = Some((e.id, e.edit.string()));
            }
            self.focus = id;
        }
    }

    // ---- what widgets are made of ------------------------------------------

    pub fn id(&self, name: impl std::hash::Hash) -> Id {
        id_of(*self.scopes.last().unwrap(), name)
    }
    /// Names used by `f` do not clash with the same names elsewhere.
    pub fn scope<R>(&mut self, name: impl std::hash::Hash, f: impl FnOnce(&mut Self) -> R) -> R {
        let id = self.id(name);
        self.scopes.push(id);
        let r = f(self);
        self.scopes.pop();
        r
    }
    pub fn pointer(&self) -> (f32, f32) {
        self.mouse
    }
    pub fn clip_rect(&self) -> Rect {
        *self.clips.last().unwrap()
    }

    /// Registers something interactive. `label` gives its name unless `name` does.
    pub fn node(&mut self, id: Id, r: Rect, role: Role, name: &str, enabled: bool, group: Id) -> State {
        let focusable = !matches!(role, Role::Text | Role::Alert | Role::Heading | Role::Barrier | Role::Handle);
        let (label, help) = self.label.clone();
        let name = match (label.is_empty(), name.is_empty()) {
            (false, false) if label != name => format!("{label}: {name}"),
            (false, _) => label,
            _ => name.to_string(),
        };
        let visible = r.intersect(&self.clip_rect());
        if self.reveal == id
            && let Some((area, view)) = self.in_area
        {
            let margin = 48f32.min(view.h / 4.);
            let up = r.y - margin - view.y;
            let down = r.bottom() + margin - view.bottom();
            self.scroll_by(area, if up < 0. { up } else { down.max(0.) });
        }
        self.nodes.push(Node { id, rect: visible, role, name, help, enabled, focusable: focusable && enabled, group, layer: self.layer });
        if !enabled {
            return State::default();
        }
        let hover = self.hot == id && (self.active == 0 || self.active == id);
        State { hover, press: self.active == id && (hover || self.hot == id), focus: self.focus == id }
    }
    pub fn clicked(&mut self, id: Id) -> bool {
        let yes = self.event == Some(Ev::Click(id));
        self.used |= yes;
        yes
    }
    /// The key pressed while `id` has the focus. Call `take_key` if it is used.
    pub fn key_for(&self, id: Id) -> Option<(VIRTUAL_KEY, Mods)> {
        match self.event {
            Some(Ev::Key { vk, mods }) if self.focus == id && !self.used => Some((VIRTUAL_KEY(vk), mods)),
            _ => None,
        }
    }
    pub fn take_key(&mut self) {
        self.used = true;
    }
    /// A key combination that works anywhere in the window.
    pub fn shortcut(&mut self, key: VIRTUAL_KEY, ctrl: bool) -> bool {
        let hit = self.popups.is_empty() && !self.used && matches!(self.event, Some(Ev::Key { vk, mods }) if vk == key.0 && mods == Mods { ctrl, ..Default::default() });
        self.used |= hit;
        hit
    }

    /// Follows `target` smoothly.
    pub fn anim(&mut self, id: Id, target: f32, ms: f32) -> f32 {
        let (now, motion) = (self.now, self.motion);
        let a = self.anims.entry(id).or_insert(Anim { from: target, to: target, start: now - 1e6, ms });
        let at = |a: &Anim| {
            let t = ((now - a.start) as f32 / a.ms.max(1.)).clamp(0., 1.);
            if t >= 1. { a.to } else { a.from + (a.to - a.from) * ease(t) }
        };
        if a.to != target {
            *a = Anim { from: at(a), to: target, start: if motion { now } else { now - 1e6 }, ms };
        }
        let v = at(a);
        self.moving |= v != a.to;
        v
    }
    /// Starts an animation from 0 to 1 the next time it is asked for.
    pub fn replay(&mut self, id: Id, ms: f32) {
        self.anims.insert(id, Anim { from: 0., to: 1., start: if self.motion { self.now } else { self.now - 1e6 }, ms });
    }

    // ---- drawing -----------------------------------------------------------

    fn push(&mut self, r: Rect, cmd: Cmd) {
        if !r.intersect(&self.clip_rect()).is_empty() {
            self.layers[self.layer].push(cmd);
        }
    }
    pub fn fill(&mut self, r: Rect, radius: f32, c: Argb) {
        let c = c.alpha(self.fade);
        if c.a > 0 {
            self.push(r, Cmd::Fill { r, radius, c });
        }
    }
    pub fn stroke(&mut self, r: Rect, radius: f32, c: Argb, w: f32) {
        let c = c.alpha(self.fade);
        self.push(r, Cmd::Stroke { r, radius, c, w });
    }
    pub fn gradient(&mut self, r: Rect, radius: f32, from: Argb, to: Argb, down: bool) {
        self.push(r, Cmd::Gradient { r, radius, from: from.alpha(self.fade), to: to.alpha(self.fade), down });
    }
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), c: Argb, w: f32) {
        let r = rect(a.0.min(b.0) - w, a.1.min(b.1) - w, (a.0 - b.0).abs() + 2. * w, (a.1 - b.1).abs() + 2. * w);
        self.push(r, Cmd::Line { a, b, c: c.alpha(self.fade), w });
    }
    pub fn image(&mut self, r: Rect, image: &Image) {
        self.push(r, Cmd::Image { r, image: image.clone() });
    }
    pub fn custom(&mut self, r: Rect, draw: impl Fn(&windows::Win32::Graphics::Direct2D::ID2D1DeviceContext) -> windows::core::Result<()> + 'static) {
        self.push(r, Cmd::Custom { r, key: None, draw: Rc::new(draw) });
    }
    /// The same for a drawing that stays within `r` and is told from others by `look`, so that it is only painted
    /// again when it changes.
    pub fn custom_as(&mut self, r: Rect, look: impl std::hash::Hash, draw: impl Fn(&windows::Win32::Graphics::Direct2D::ID2D1DeviceContext) -> windows::core::Result<()> + 'static) {
        self.push(r, Cmd::Custom { r, key: Some(id_of(1, look)), draw: Rc::new(draw) });
    }
    pub fn put(&mut self, l: &Rc<Layout>, x: f32, y: f32, c: Argb) {
        self.push(rect(x, y, l.w.max(1.), l.h), Cmd::Text { x, y, l: l.clone(), c: c.alpha(self.fade) });
    }
    pub fn measure(&mut self, s: &str, st: Style) -> f32 {
        self.text.layout(s, st.wrap(Wrap::No), 1e5).w
    }
    /// One line, centered vertically at `cy` and cut if longer than `max_w`. Returns its width.
    pub fn say(&mut self, s: &str, st: Style, x: f32, cy: f32, max_w: f32, c: Argb) -> f32 {
        self.say_bold(s, &[], st, x, cy, max_w, c)
    }
    /// The same with semibold runs, each a (start, length) in UTF-16.
    #[allow(clippy::too_many_arguments)]
    pub fn say_bold(&mut self, s: &str, bold: &[(u32, u32)], st: Style, x: f32, cy: f32, max_w: f32, c: Argb) -> f32 {
        let text: Vec<u16> = s.encode_utf16().collect();
        let mut l = self.text.rich(&text, bold, st, max_w);
        // Larger text than the place was made for gives way, down to its usual size, before it is cut.
        if l.cut && text_scale() > 1. {
            let fits = (max_w / self.text.rich(&text, bold, st, 1e5).w * 0.98).max(0.94 / text_scale());
            l = self.text.rich(&text, bold, Style { size: st.size * fits, ..st }, max_w);
        }
        if l.cut {
            self.cut.push(s.to_string());
        }
        self.put(&l, x, cy - l.h / 2., c);
        l.w
    }
    /// One line, or a few of small print around `cy` if it does not fit. Returns its width.
    pub fn say_whole(&mut self, s: &str, x: f32, cy: f32, max_w: f32, c: Argb) -> f32 {
        if self.measure(s, BODY) <= max_w {
            return self.say(s, BODY, x, cy, max_w, c);
        }
        let h = self.paragraph_height(s, CAPTION, max_w);
        self.paragraph(s, CAPTION, x, cy - h / 2., max_w, c);
        max_w
    }
    /// Several lines from `y` down. Returns their height.
    pub fn paragraph(&mut self, s: &str, st: Style, x: f32, y: f32, w: f32, c: Argb) -> f32 {
        let l = self.text.layout(s, st.wrap(Wrap::Words), w);
        self.put(&l, x, y, c);
        l.h
    }
    pub fn paragraph_height(&mut self, s: &str, st: Style, w: f32) -> f32 {
        if s.is_empty() { 0. } else { self.text.layout(s, st.wrap(Wrap::Words), w).h }
    }
    pub fn centered(&mut self, s: &str, st: Style, r: Rect, c: Argb) {
        let w = self.measure(s, st).min(r.w);
        self.say(s, st, r.x + (r.w - w) / 2., r.cy(), r.w, c);
    }
    pub fn icon(&mut self, glyph: char, size: f32, cx: f32, cy: f32, c: Argb) {
        // Arrows and chevrons that mean "back" or "forward".
        let glyph = match glyph {
            '\u{E72A}' if self.rtl => '\u{E72B}',
            '\u{E72B}' if self.rtl => '\u{E72A}',
            '\u{E76B}' if self.rtl => '\u{E76C}',
            '\u{E76C}' if self.rtl => '\u{E76B}',
            _ => glyph,
        };
        let l = self.text.layout(glyph.encode_utf8(&mut [0; 4]), Style { font: Font::Icon, size, weight: 400, wrap: Wrap::No }, 100.);
        self.put(&l, cx - l.w / 2., cy - l.h / 2., c);
    }
    pub fn clipped<R>(&mut self, r: Rect, f: impl FnOnce(&mut Self) -> R) -> R {
        let r = r.intersect(&self.clip_rect());
        self.clips.push(r);
        self.layers[self.layer].push(Cmd::Clip(r));
        let v = f(self);
        self.layers[self.layer].push(Cmd::Unclip);
        self.clips.pop();
        v
    }

    /// `f` draws from the given `y` and returns where it ended.
    pub fn scroll_area(&mut self, id: Id, view: Rect, f: impl FnOnce(&mut Self, f32) -> f32) {
        let s = *self.scrolls.entry(id).or_default();
        let pos = self.anim(id_of(id, "scroll"), s.pos, 160.);
        self.areas.push((id, view.intersect(&self.clip_rect()), self.layer));
        let outer = self.in_area.replace((id, view));
        let top = view.y - (pos * self.scale).round() / self.scale;
        let height = self.clipped(view, |ui| f(ui, top)) - top;
        self.in_area = outer;
        let max = (height - view.h).max(0.);
        let s = self.scrolls.get_mut(&id).unwrap();
        s.max = max;
        if s.pos > max {
            s.pos = max;
            self.moving = true;
        }
        if max > 0. {
            self.scroll_bar(id, view, pos, height);
        }
    }
    fn scroll_bar(&mut self, id: Id, view: Rect, pos: f32, height: f32) {
        let bar = id_of(id, "bar");
        let (track, len) = (view.h - 8., (view.h / height * view.h).max(32.));
        let k = (height - view.h) / (track - len).max(1.);
        let y = view.y + 4. + (pos / k).min(track - len);
        let st = self.node(bar, rect(view.right() - 12., y, 12., len), Role::Handle, "", true, 0);
        match self.event {
            Some(Ev::Press { id: i, at, .. }) if i == bar => {
                self.anims.insert(id_of(bar, "grab"), Anim { from: 0., to: at.1 - pos / k, start: -1e9, ms: 1. });
            }
            Some(Ev::Drag { id: i, at }) if i == bar => {
                let grab = self.anims[&id_of(bar, "grab")].to;
                let max = self.scrolls[&id].max;
                self.scroll_to(id, ((at.1 - grab) * k).clamp(0., max));
                self.moving = true;
            }
            _ => {}
        }
        let wide = self.anim(id_of(bar, "wide"), (st.hover || st.press || crate::prefs::wide_scrollbars()) as u8 as f32, 120.);
        let w = 3. + 3. * wide;
        let c = self.th.strong_line.alpha(0.55 + 0.3 * wide);
        self.fill(rect(view.right() - 3. - w, y, w, len), w / 2., c);
    }

    // ---- popups ------------------------------------------------------------

    pub fn is_open(&self, owner: Id) -> bool {
        self.popups.iter().any(|p| p.owner == owner)
    }
    pub fn any_popup(&self) -> bool {
        !self.popups.is_empty()
    }
    pub fn open(&mut self, owner: Id, light: bool) {
        if !self.is_open(owner) && self.popups.len() + 2 < LAYERS {
            self.popups.push(Popup { owner, light, opened: self.now, return_to: self.focus, shown: true });
            self.replay(id_of(owner, "open"), 160.);
            if self.focus == 0 {
                self.focus = owner;
            }
        }
    }
    pub fn close_popup(&mut self) {
        if let Some(p) = self.popups.pop() {
            let ring = self.focus_ring;
            self.set_focus(p.return_to, ring);
        }
    }
    /// Draws `f` above everything else, if `owner` was opened. Returns None if it was not.
    pub fn popup<R>(&mut self, owner: Id, f: impl FnOnce(&mut Self, f32) -> R) -> Option<R> {
        let i = self.popups.iter().position(|p| p.owner == owner)?;
        self.popups[i].shown = true;
        let light = self.popups[i].light;
        let clips = std::mem::replace(&mut self.clips, vec![rect(0., 0., self.size.0, self.size.1)]);
        let label = std::mem::take(&mut self.label);
        let (layer, area, fade) = (std::mem::replace(&mut self.layer, i + 1), self.in_area.take(), std::mem::replace(&mut self.fade, 1.));
        let all = self.clip_rect();
        self.node(id_of(owner, "barrier"), all, Role::Barrier, "", true, 0);
        let t = self.anim(id_of(owner, "open"), 1., 160.);
        if !light {
            let c = self.th.scrim.alpha(t);
            self.fill(all, 0., c);
        }
        let r = f(self, t);
        (self.layer, self.in_area, self.clips, self.label, self.fade) = (layer, area, clips, label, fade);
        Some(r)
    }
    /// Draws `f`, then puts under it what `back` draws from the value `f` returned: a card
    /// whose height is only known once its content is laid out.
    pub fn behind<R: Copy>(&mut self, f: impl FnOnce(&mut Self) -> R, back: impl FnOnce(&mut Self, R)) -> R {
        let from = self.layers[self.layer].len();
        let r = f(self);
        let drawn = self.layers[self.layer].len();
        back(self, r);
        let added = self.layers[self.layer].len() - drawn;
        self.layers[self.layer][from..].rotate_right(added);
        r
    }
    /// Draws `f` above the page, without taking the keyboard from it as a popup does.
    pub fn overlay<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let clips = std::mem::replace(&mut self.clips, vec![rect(0., 0., self.size.0, self.size.1)]);
        let (layer, area) = (std::mem::replace(&mut self.layer, 1), self.in_area.take());
        let r = f(self);
        (self.layer, self.in_area, self.clips) = (layer, area, clips);
        r
    }

    /// Place for a list or panel of this size next to `anchor`, inside the window.
    pub fn place(&self, anchor: Rect, w: f32, h: f32) -> Rect {
        let (sw, sh) = self.size;
        let h = h.min(sh - 16.);
        let x = (anchor.right() - w).clamp(8., (sw - w - 8.).max(8.));
        let below = anchor.bottom() + 4.;
        let y = if below + h <= sh - 8. { below } else { (anchor.y - 4. - h).max(8.) };
        rect(x, y, w, h)
    }

    /// Shows an explanation when the pointer rests on `id`.
    pub fn tip(&mut self, id: Id, text: &str) {
        self.tip_by(id, text, None);
    }
    /// The same under `by`, for what the pointer would leave covered.
    pub fn tip_by(&mut self, id: Id, text: &str, by: Option<Rect>) {
        const DELAY: f64 = 500.;
        if self.hot != id || self.active != 0 || text.is_empty() {
            return;
        }
        if self.now - self.hot_since < DELAY {
            return self.wake_at(self.hot_since + DELAY);
        }
        let l = self.text.layout(text, CAPTION.wrap(Wrap::Words), 300.);
        let (mx, my) = self.mouse;
        let (w, h) = (l.w + 18., l.h + 12.);
        let (x, below, above) = by.map_or((mx, my + 22., my - h - 8.), |b| (b.cx() - w / 2., b.bottom() + 2., b.y - h - 2.));
        let y = if below + h < self.size.1 { below } else { above };
        let r = rect(x.min(self.size.0 - w - 4.).max(4.), y, w, h);
        let (layer, clips) = (std::mem::replace(&mut self.layer, TIP), std::mem::replace(&mut self.clips, vec![rect(0., 0., self.size.0, self.size.1)]));
        self.fill(r, 5., self.th.flyout);
        self.stroke(r, 5., self.th.flyout_line, 1.);
        self.put(&l, r.x + 9., r.y + 6., self.th.ink);
        (self.layer, self.clips) = (layer, clips);
    }
}

#[cfg(test)]
mod tests {
    use super::{widgets::*, *};

    #[derive(Default)]
    struct Form {
        on: bool,
        choice: usize,
        number: f64,
        text: String,
        pressed: u32,
        rows: usize,
    }
    impl View for Form {
        fn view(&mut self, ui: &mut Ui) {
            let id = |n: u32| id_of(1, n);
            ui.scroll_area(id(0), rect(0., 0., 300., 200.), |ui, top| {
                if ui.toggle(id(1), 100., top + 20., self.on, true) {
                    self.on = !self.on;
                }
                if let Some(i) = ui.segmented(id(2), 290., top + 60., &["One", "Two", "Three"], Some(self.choice), true) {
                    self.choice = i;
                }
                if let Some(i) = ui.dropdown(id(3), rect(10., top + 80., 120., ROW), &["One", "Two", "Three"], Some(self.choice), true) {
                    self.choice = i;
                }
                if let Some(v) = ui.number(id(4), rect(10., top + 120., 100., ROW), self.number, Span { min: 0., max: 10., step: 2. }, true) {
                    self.number = v;
                }
                if let Typed::Done(s) = ui.text_box(id(5), rect(10., top + 160., 200., ROW), &self.text, BoxOpts::default()) {
                    self.text = s;
                }
                for i in 0..self.rows {
                    if ui.button(id(10 + i as u32), rect(10., top + 200. + i as f32 * 40., 100., ROW), "Go", None, Kind::Standard, true) {
                        self.pressed = i as u32 + 1;
                    }
                }
                top + 200. + self.rows as f32 * 40.
            });
        }
    }

    fn start(form: &mut Form) -> Ui {
        let mut ui = Ui::new(Theme::plain(true, Argb::rgb(0x4CC2FF))).unwrap();
        (ui.size, ui.motion, ui.now, ui.clipboard) = ((300., 200.), false, 1000., Clipboard::Local(String::new()));
        ui.pass(form);
        ui
    }
    fn press(ui: &mut Ui, form: &mut Form, keys: &[VIRTUAL_KEY], mods: Mods) {
        for k in keys {
            ui.now += 20.;
            ui.key(form, k.0, mods);
        }
    }
    fn write(ui: &mut Ui, form: &mut Form, s: &str) {
        s.encode_utf16().for_each(|c| ui.char(form, c));
    }
    fn mouse(ui: &mut Ui, form: &mut Form, x: f32, y: f32) {
        ui.now += 1000.;
        ui.mouse_down(form, (x, y), false);
        ui.mouse_up(form, (x, y));
        ui.pass(form);
    }
    const CTRL: Mods = Mods { ctrl: true, shift: false, alt: false };

    #[test]
    fn everything_works_from_the_keyboard() {
        let mut f = Form { rows: 9, ..Default::default() };
        let mut ui = start(&mut f);
        press(&mut ui, &mut f, &[VK_TAB, VK_SPACE], Mods::default());
        assert!(f.on);
        // The arrows choose within the group and Tab leaves it.
        press(&mut ui, &mut f, &[VK_TAB, VK_RIGHT, VK_RIGHT, VK_RIGHT], Mods::default());
        assert_eq!(f.choice, 2);
        press(&mut ui, &mut f, &[VK_TAB, VK_UP], Mods::default());
        assert_eq!(f.choice, 1);
        press(&mut ui, &mut f, &[VK_RETURN, VK_UP, VK_RETURN], Mods::default());
        assert_eq!((f.choice, ui.any_popup()), (0, false));
        press(&mut ui, &mut f, &[VK_TAB, VK_UP, VK_UP], Mods::default());
        assert_eq!(f.number, 4.);
        press(&mut ui, &mut f, &[VK_A], CTRL);
        write(&mut ui, &mut f, "99");
        press(&mut ui, &mut f, &[VK_TAB], Mods::default());
        assert_eq!(f.number, 10., "typed numbers stay in range");
        write(&mut ui, &mut f, "añb");
        press(&mut ui, &mut f, &[VK_A, VK_X, VK_V, VK_V], CTRL);
        press(&mut ui, &mut f, &[VK_TAB], Mods::default());
        assert_eq!(f.text, "añbañb");
        // What gets the focus scrolls into view.
        press(&mut ui, &mut f, &[VK_TAB; 8], Mods::default());
        ui.pass(&mut f);
        let node = ui.nodes.iter().find(|n| n.id == ui.focus).unwrap();
        assert_eq!((node.id, node.rect.h), (id_of(1, 18u32), ROW));
        press(&mut ui, &mut f, &[VK_SPACE], Mods::default());
        assert_eq!(f.pressed, 9);
    }

    #[test]
    fn the_mouse_presses_opens_and_dismisses() {
        let mut f = Form { rows: 3, ..Default::default() };
        let mut ui = start(&mut f);
        mouse(&mut ui, &mut f, 80., 20.);
        assert!(f.on);
        mouse(&mut ui, &mut f, 50., 96.);
        assert!(ui.any_popup());
        // Clicking elsewhere only closes the list.
        mouse(&mut ui, &mut f, 80., 20.);
        assert!(f.on && !ui.any_popup());
        mouse(&mut ui, &mut f, 50., 96.);
        ui.pass(&mut f);
        let item = ui.nodes.iter().find(|n| n.role == Role::ListItem(false) && n.name == "Three").unwrap().rect;
        mouse(&mut ui, &mut f, item.cx(), item.cy());
        assert_eq!((f.choice, ui.any_popup()), (2, false));
        // Released somewhere else, it is not a click.
        ui.mouse_down(&mut f, (80., 20.), false);
        ui.mouse_up(&mut f, (200., 20.));
        assert!(f.on);
        ui.wheel((50., 50.), -50., -1.);
        ui.pass(&mut f);
        assert!(ui.nodes.iter().any(|n| n.id == id_of(1, 12u32) && n.rect.h == ROW), "the wheel reaches the end");
    }

    #[test]
    #[ignore = "changes the language of the whole process"]
    fn arabic_is_mirrored_unlike_in_every_language() {
        crate::lang::set(crate::lang::Lang::Ar);
        let mut f = Form::default();
        let mut ui = start(&mut f);
        // What is drawn, against a view that knows nothing of it.
        let face = |ui: &Ui| ui.layers()[0].iter().find_map(|c| if let Cmd::Fill { r, .. } = c { Some(*r) } else { None }).unwrap();
        let toggle = ui.nodes[0].rect;
        assert_eq!(face(&ui).cx(), 300. - toggle.cx());
        let at = ui.flip((300. - toggle.cx(), 20.));
        mouse(&mut ui, &mut f, at.0, at.1);
        assert!(f.on);
        // The next one is at the left.
        press(&mut ui, &mut f, &[VK_TAB, VK_LEFT], Mods::default());
        assert_eq!(f.choice, 1);
        // In a text to the right, left is forwards; the caret starts at the right end of the box.
        press(&mut ui, &mut f, &[VK_TAB, VK_TAB, VK_TAB], Mods::default());
        assert_eq!(ui.caret.unwrap().x, 300. - 10. - 11.);
        write(&mut ui, &mut f, "\u{627}\u{628}\u{62a}");
        assert!(ui.caret.unwrap().x < 279.);
        press(&mut ui, &mut f, &[VK_HOME, VK_LEFT, VK_DELETE, VK_TAB], Mods::default());
        assert_eq!(f.text, "\u{627}\u{62a}");
        // A picture of the screen is where the mirror puts it, but not turned around.
        let r = rect(20., 0., 100., 50.);
        ui.mouse = (30., 10.);
        ui.layers[0].clear();
        let inside = ui.straight(r, |ui| {
            ui.fill(rect(20., 0., 10., 10.), 0., Argb::rgb(0));
            ui.pointer().0
        });
        assert_eq!((inside, ui.pointer().0, face(&ui).x), (110., 30., 110.));
        crate::lang::set(crate::lang::Lang::En);
    }

    #[test]
    fn nothing_is_painted_when_nothing_changes() {
        let mut f = Form { rows: 3, ..Default::default() };
        let mut ui = start(&mut f);
        assert_eq!(ui.next_paint(), None);
        ui.motion = true;
        ui.now += 10.;
        mouse(&mut ui, &mut f, 80., 20.);
        assert_eq!(ui.next_paint(), Some(ui.now));
        ui.mouse_leave();
        for _ in 0..3 {
            ui.now += 1000.;
            ui.pass(&mut f);
        }
        assert_eq!(ui.next_paint(), None);
    }
}
