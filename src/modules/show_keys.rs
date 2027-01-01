//! Keys On Screen: the shortcuts pressed, written large for whoever is watching.
use super::{plate::{INK, Plate}, *};
use crate::{app::{log_err, tr}, ui::hotkey};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const T_FADE: usize = 0;
const T_FADED: usize = 1;
const KEYBOARD: char = '\u{E765}';
/// Of what is being typed, the end is what matters.
const LONGEST: usize = 32;

/// What a key writes, if anything.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
enum Writes {
    #[default]
    Nothing,
    Letter(char),
    /// It goes on the next letter.
    Accent(char),
}

/// What to write for the keys pressed so far.
#[derive(Default)]
struct Typed {
    /// Ctrl, Alt, Shift, Win and AltGr.
    held: [bool; 5],
    /// The last key, while it stays down.
    down: u32,
    text: String,
    times: u32,
    /// `text` is something being written, which the next letter continues.
    writing: bool,
    /// Letters too, not only shortcuts.
    letters: bool,
    /// The accent waiting for its letter.
    accent: Option<char>,
}

fn modifier(vk: u32) -> Option<usize> {
    Some(match VIRTUAL_KEY(vk as u16) {
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL => 0,
        VK_MENU | VK_LMENU => 1,
        VK_SHIFT | VK_LSHIFT | VK_RSHIFT => 2,
        VK_LWIN | VK_RWIN => 3,
        VK_RMENU => 4,
        _ => return None,
    })
}

/// Both keys of each modifier, in the order of `Typed::held`.
const MODIFIERS: [[VIRTUAL_KEY; 2]; 5] = [[VK_LCONTROL, VK_RCONTROL], [VK_LMENU; 2], [VK_LSHIFT, VK_RSHIFT], [VK_LWIN, VK_RWIN], [VK_RMENU; 2]];

/// The letter with its accent, or both one after the other when there is no such letter.
fn accented(accent: char, c: char) -> String {
    let over = match accent {
        '´' => '\u{301}',
        '`' => '\u{300}',
        '^' => '\u{302}',
        '~' => '\u{303}',
        '¨' => '\u{308}',
        _ => ' ',
    };
    let whole = crate::rename::names::nfc(&format!("{c}{over}").encode_utf16().collect::<Vec<_>>());
    match (c, &whole[..]) {
        (' ', _) => accent.to_string(),
        (_, [one]) => String::from_utf16_lossy(&[*one]),
        _ => format!("{accent}{c}"),
    }
}

impl Typed {
    /// A key went down or up; `writes` is what it writes. Whether there is something new to show.
    fn key(&mut self, vk: u32, down: bool, writes: Writes, name: impl Fn(u32) -> String) -> bool {
        if let Some(m) = modifier(vk) {
            self.held[m] = down;
            return false;
        }
        if !down {
            self.down = 0;
            return false;
        }
        let again = std::mem::replace(&mut self.down, vk) == vk;
        let [ctrl, alt, shift, win, alt_gr] = self.held;
        // Windows says Ctrl too for AltGr, which on many keyboards only writes other letters.
        let shortcut = win || (!alt_gr && (ctrl || alt)) || (alt_gr && writes == Writes::Nothing);
        // Alt and the numeric keypad write a character by its number.
        if alt && !ctrl && !win && (VK_NUMPAD0.0..=VK_NUMPAD9.0).contains(&(vk as u16)) {
            return false;
        }
        if let (Writes::Accent(c), false) = (writes, shortcut) {
            self.accent = Some(c);
            return false;
        }
        let accent = self.accent.take();
        if let (Writes::Letter(c), false) = (writes, shortcut) {
            if !self.letters {
                return false;
            }
            if !std::mem::replace(&mut self.writing, true) {
                self.text.clear();
            }
            self.text += &accent.map_or(c.into(), |a| accented(a, c));
            let extra = self.text.chars().count().saturating_sub(LONGEST);
            self.text = self.text.chars().skip(extra).collect();
            self.times = 1;
            return true;
        }
        // Without letters, the keys that only correct them say nothing.
        if again || (!shortcut && !self.letters && vk == VK_BACK.0 as u32) {
            return false;
        }
        let mut parts = vec![];
        for (on, m) in [(win, "Win"), (ctrl && !alt_gr, "Ctrl"), (alt, "Alt"), (alt_gr, "AltGr"), (shift, tr("Shift", "Mayús"))] {
            if on {
                parts.push(m.to_string());
            }
        }
        parts.push(name(vk));
        let text = parts.join(" + ");
        self.times = if !self.writing && self.text == text { self.times + 1 } else { 1 };
        (self.text, self.writing) = (text, false);
        true
    }
    fn shown(&self) -> String {
        if self.times > 1 { format!("{}  ×{}", self.text, self.times) } else { self.text.clone() }
    }
    /// The plate has gone: what comes next is something new.
    fn forget(&mut self) {
        self.text.clear();
        (self.writing, self.times) = (false, 0);
    }
}

/// What the key writes with the keyboard of the window in use, and the Shift, Caps Lock and AltGr held now.
fn writes(vk: u32, held: [bool; 5]) -> Writes {
    let mut keys = [0u8; 256];
    let [_, _, shift, _, alt_gr] = held;
    for (on, k) in [(shift, VK_SHIFT), (alt_gr, VK_CONTROL), (alt_gr, VK_MENU)] {
        keys[k.0 as usize] = if on { 0x80 } else { 0 };
    }
    let mut out = [0u16; 8];
    let n = unsafe {
        keys[VK_CAPITAL.0 as usize] = GetKeyState(VK_CAPITAL.0 as i32) as u8 & 1;
        let layout = GetKeyboardLayout(crate::win::thread_and_process(windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow()).0);
        // 4: without disturbing an accent waiting for its letter.
        ToUnicodeEx(vk, MapVirtualKeyExW(vk, MAPVK_VK_TO_VSC, Some(layout)), &keys, &mut out, 4, Some(layout))
    };
    match char::from_u32(out[0] as u32).filter(|c| n != 0 && !c.is_control()) {
        Some(c) if n < 0 => Writes::Accent(c),
        Some(c) => Writes::Letter(c),
        None => Writes::Nothing,
    }
}

pub struct ShowKeys {
    cx: Cx,
    hotkey: Hotkey,
    on: bool,
    started: bool,
    size: f32,
    place: i32,
    time: u32,
    typed: Typed,
    plate: Option<Plate>,
}

impl ShowKeys {
    pub fn new(cx: Cx) -> Self {
        Self { cx, hotkey: Hotkey::default(), on: false, started: false, size: 28., place: 4, time: 2000, typed: Typed::default(), plate: None }
    }
    fn turn(&mut self, on: bool) {
        self.on = on;
        // Those of the shortcut are still down.
        let held = [VK_CONTROL, VK_LMENU, VK_SHIFT, VK_LWIN, VK_RMENU].map(sys::is_down);
        self.typed = Typed { letters: self.typed.letters, held, ..Default::default() };
        sys::watch_keys_for(self.cx.index, on);
    }
    fn show(&mut self, icon: Option<char>, text: &str) {
        sys::kill_timer(self.cx.timer(T_FADED));
        if self.plate.is_none() {
            self.plate = Plate::new().map_err(|e| log_err("keys on screen", Err::<(), _>(e))).ok();
        }
        if let Some(p) = &self.plate {
            log_err("keys on screen", p.show(icon.map(|i| (i, INK)), text, self.size, self.place));
        }
        sys::set_timer(self.cx.timer(T_FADE), self.time);
    }
}

impl Module for ShowKeys {
    fn configure(&mut self, p: &Props) {
        self.hotkey = p.hotkey("activation_shortcut", keys(true, false, true, false, b'K'));
        self.typed.letters = p.bool("letters", false);
        self.size = p.int("size", 28, 12..=96) as f32;
        self.place = p.int("position", 4, 0..=5);
        self.time = p.int("duration_ms", 2000, 500..=20_000) as u32;
        if !std::mem::replace(&mut self.started, true) && p.bool("auto_activate", false) {
            self.turn(true);
        }
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false)]
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Hotkey { .. } => {
                self.turn(!self.on);
                self.show(Some(KEYBOARD), if self.on { tr("Keys on screen: on", "Teclas en pantalla: activado") } else { tr("Keys on screen: off", "Teclas en pantalla: desactivado") });
            }
            Event::Key { vk, down } if self.on => {
                // Released where Windows does not tell, as in the box that asks for an administrator:
                // what is typed later would pass for a shortcut, a password too.
                if down && modifier(vk).is_none() {
                    for (held, keys) in self.typed.held.iter_mut().zip(MODIFIERS) {
                        *held &= keys.iter().any(|k| sys::is_down(*k));
                    }
                }
                // Its own shortcut arrives here too.
                let own = down && Hotkey { win: self.typed.held[3], ctrl: self.typed.held[0], shift: self.typed.held[2], alt: self.typed.held[1], key: vk as u8 } == self.hotkey;
                let writes = if down && modifier(vk).is_none() { writes(vk, self.typed.held) } else { Writes::Nothing };
                if self.typed.key(vk, down, writes, |vk| hotkey::key_name(vk as u8)) && !own {
                    let text = self.typed.shown();
                    self.show(None, &text);
                }
            }
            // The keys held then were released where we could not see it.
            Event::SessionLock(_) if self.on => self.turn(true),
            Event::Timer(t) if t == self.cx.timer(T_FADE) => {
                sys::kill_timer(t);
                self.typed.forget();
                if let Some(p) = &self.plate {
                    log_err("keys on screen", p.fade(250));
                    sys::set_timer(self.cx.timer(T_FADED), 300);
                }
            }
            Event::Timer(t) if t == self.cx.timer(T_FADED) => {
                sys::kill_timer(t);
                self.plate = None;
            }
            _ => {}
        }
    }
}

impl Drop for ShowKeys {
    fn drop(&mut self) {
        self.turn(false);
        sys::kill_timer(self.cx.timer(T_FADE));
        sys::kill_timer(self.cx.timer(T_FADED));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: u32 = VK_LCONTROL.0 as u32;
    const ENTER: u32 = VK_RETURN.0 as u32;

    fn press(t: &mut Typed, vk: u32) -> bool {
        let c = if (0x41..=0x5A).contains(&vk) { Writes::Letter(char::from_u32(vk + 32).unwrap()) } else { Writes::Nothing };
        let new = t.key(vk, true, c, |vk| format!("<{vk}>"));
        t.key(vk, false, Writes::Nothing, |_| String::new());
        new
    }

    #[test]
    fn letters_are_kept_out_unless_asked_for() {
        let mut t = Typed::default();
        assert!(!press(&mut t, 0x41) && t.shown().is_empty(), "a password could be read");
        assert!(press(&mut t, ENTER));
        t.key(CTRL, true, Writes::Nothing, |_| String::new());
        assert!(press(&mut t, 0x43) && press(&mut t, 0x43));
        assert_eq!(t.shown(), "Ctrl + <67>  ×2");
        // Held down it is one press.
        assert!(t.key(0x56, true, Writes::Nothing, |_| "V".into()) && !t.key(0x56, true, Writes::Nothing, |_| "V".into()));
        assert_eq!(t.shown(), "Ctrl + V");
    }

    #[test]
    fn with_letters_a_word_is_written_and_alt_gr_is_no_shortcut() {
        let mut t = Typed { letters: true, ..Default::default() };
        for vk in [0x48, 0x49] {
            assert!(press(&mut t, vk));
        }
        assert_eq!(t.shown(), "hi");
        // Windows sends Ctrl and then AltGr.
        t.key(CTRL, true, Writes::Nothing, |_| String::new());
        t.key(VK_RMENU.0 as u32, true, Writes::Nothing, |_| String::new());
        assert!(t.key(0x32, true, Writes::Letter('@'), |_| String::new()));
        assert_eq!(t.shown(), "hi@");
        t.forget();
        assert!(t.shown().is_empty());
    }

    #[test]
    fn an_accent_waits_for_its_letter() {
        let acute = |t: &mut Typed| t.key(VK_OEM_7.0 as u32, true, Writes::Accent('´'), |_| "´".into());
        let mut t = Typed::default();
        assert!(!acute(&mut t) && !press(&mut t, 0x41) && t.shown().is_empty(), "a password could be read");
        t.letters = true;
        assert!(press(&mut t, 0x43) && !acute(&mut t) && press(&mut t, 0x41) && press(&mut t, 0x4E));
        assert_eq!(t.shown(), "cán");
        assert_eq!([accented('´', ' '), accented('`', 'x'), accented('¨', 'u')], ["´", "`x", "ü"]);
        // A character by its number.
        t.key(VK_LMENU.0 as u32, true, Writes::Nothing, |_| String::new());
        assert!(!press(&mut t, VK_NUMPAD6.0 as u32));
    }
}
