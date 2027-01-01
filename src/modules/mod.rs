use crate::{editors::Editor, settings::{Hotkey, Props, Store}, shell_menu::Menu, sys::{self, Event}};
use std::rc::Rc;

pub mod advanced_paste;
mod active_window;
pub mod audio_switch;
mod always_on_top;
mod awake;
pub mod awake_cli;
mod button_lock;
pub(crate) mod cmdpal;
mod color_picker;
mod color_picker_editor;
mod crop_and_lock;
mod crosshairs;
mod cursor_wrap;
mod editors;
pub mod fancy_zones;
mod file_explorer;
mod file_menus;
mod find_my_mouse;
mod grab_and_move;
mod grab_fingers;
mod hide_cursor;
mod highlighter;
mod mic_mute;
mod plate;
mod hot_corners;
pub mod mouse_jump;
pub mod mouse_without_borders;
mod peek;
mod power_display;
/// For the settings' "Open Power Display" button.
pub const POWER_DISPLAY_TOGGLE: &str = power_display::SIGNALS[0];
mod window_cycle;
mod workspaces;
pub mod zoomit;
pub mod light_switch;
mod text_extractor;
mod keyboard_manager;
pub use keyboard_manager::processes;
pub mod quick_accent;
mod ruler;
mod run;
mod shortcut_guide;
mod show_keys;

/// What a module gets at creation. Timer ids and hook bits are derived from `index`.
#[derive(Clone)]
pub struct Cx {
    pub index: usize,
    pub store: Rc<Store>,
    /// Running next to a real PowerToys: leave its windows alone.
    pub private: bool,
}

impl Cx {
    pub fn timer(&self, n: usize) -> usize {
        self.index << 8 | n
    }
    /// A notice about programs run as administrator, unless the general settings turn these off.
    fn warn_elevated(&self, title: &str, text: &str) {
        let general = Store::read(&self.store.general_path()).unwrap_or_default();
        if general["enable_warnings_elevated_apps"].as_bool().unwrap_or(true) {
            sys::notify(sys::host(), title, text);
        }
    }
}

/// A utility. It exists only while enabled: dropping it must undo everything it did.
pub trait Module {
    /// Called once after creation and again whenever its settings file changes.
    fn configure(&mut self, p: &Props);
    /// (id passed back in `Event::Hotkey`, keys, repeats while held)
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![]
    }
    /// Some file under the settings folder changed, perhaps another one this module uses.
    fn files_changed(&mut self) {}
    fn event(&mut self, ev: &Event);
    /// Whether it needs to see every key press.
    fn watches_keys(&self) -> bool {
        false
    }
}

pub struct Info {
    /// Name used by PowerToys for the settings folder and the `enabled` map.
    pub key: &'static str,
    pub title: &'static str,
    pub default_on: bool,
    pub create: fn(Cx) -> Box<dyn Module>,
    /// PowerToys' named events that trigger the hotkey with the same position.
    pub signals: &'static [&'static str],
}

/// In tray menu order. Add new modules at the end of their group.
pub const ALL: &[Info] = &[
    Info {
        key: "AlwaysOnTop",
        title: "Always On Top",
        default_on: true,
        create: |cx| Box::new(always_on_top::AlwaysOnTop::new(cx)),
        signals: &[
            "AlwaysOnTopPinEvent-892e0aa2-cfa8-4cc4-b196-ddeb32314ce8",
            "AlwaysOnTopIncreaseOpacityEvent-a1b2c3d4-e5f6-7890-abcd-ef1234567890",
            "AlwaysOnTopDecreaseOpacityEvent-b2c3d4e5-f6a7-8901-bcde-f12345678901",
        ],
    },
    Info { key: "Awake", title: "Awake", default_on: true, create: |cx| Box::new(awake::Awake::new(cx)), signals: &[] },
    Info {
        key: "ColorPicker",
        title: "Color Picker",
        default_on: true,
        create: |cx| Box::new(color_picker::ColorPicker::new(cx)),
        signals: &["ShowColorPickerEvent-8c46be2a-3e05-4186-b56b-4ae986ef2525", color_picker::PICK_EVENT],
    },
    Info {
        key: "FancyZones",
        title: "FancyZones",
        default_on: true,
        create: |cx| Box::new(fancy_zones::FancyZones::new(cx)),
        signals: &["FancyZones-ToggleEditorEvent-1e174338-06a3-472b-874d-073b21c62f14"],
    },
    Info {
        key: "FindMyMouse",
        title: "Find My Mouse",
        default_on: true,
        create: |cx| Box::new(find_my_mouse::FindMyMouse::new(cx)),
        signals: &["FindMyMouseTriggerEvent-5a9dc5f4-1c74-4f2f-a66f-1b9b6a2f9b23"],
    },
    Info {
        key: "MouseHighlighter",
        title: "Mouse Highlighter",
        default_on: true,
        create: |cx| Box::new(highlighter::Highlighter::new(cx)),
        signals: &["MouseHighlighterTriggerEvent-1e3c9c3d-3fdf-4f9a-9a52-31c9b3c3a8f4"],
    },
    Info {
        key: "MousePointerCrosshairs",
        title: "Mouse Pointer Crosshairs",
        default_on: false,
        create: |cx| Box::new(crosshairs::Crosshairs::new(cx)),
        signals: &["MouseCrosshairsTriggerEvent-0d4c7f92-0a5c-4f5c-b64b-8a2a2f7e0b21"],
    },
    Info {
        key: "CursorWrap",
        title: "Cursor Wrap",
        default_on: false,
        create: |cx| Box::new(cursor_wrap::CursorWrap::new(cx)),
        signals: &["CursorWrapTriggerEvent-1f8452b5-4e6e-45b3-8b09-13f14a5900c9"],
    },
    Info { key: "MouseButtonLock", title: "Mouse Button Lock", default_on: false, create: |cx| Box::new(button_lock::ButtonLock::new(cx)), signals: &[] },
    Info { key: "AutoHideCursor", title: "Auto Hide Cursor", default_on: false, create: |cx| Box::new(hide_cursor::HideCursor::new(cx)), signals: &[] },
    Info { key: "AltWindowCycle", title: "Alt Window Cycle", default_on: false, create: |cx| Box::new(window_cycle::WindowCycle::new(cx)), signals: &[] },
    Info { key: "GrabAndMove", title: "Grab And Move", default_on: false, create: |cx| Box::new(grab_and_move::GrabAndMove::new(cx)), signals: &[] },
    Info { key: "MouseJump", title: "Mouse Jump", default_on: false, create: |cx| Box::new(mouse_jump::MouseJump::new(cx)), signals: &["MouseJumpEvent-aa0be051-3396-4976-b7ba-1a9cc7d236a5"] },
    Info {
        key: mouse_without_borders::KEY,
        title: "Mouse Without Borders",
        default_on: false,
        create: |cx| Box::new(mouse_without_borders::MouseWithoutBorders::new(cx)),
        signals: &[
            "PowerToysMWB-ToggleEasyMouseEvent-a9c8d7b6-e5f4-3c2a-1b0d-9e8f7a6b5c4d",
            "PowerToysMWB-ReconnectEvent-b8d7c6a5-f4e3-2b1c-0a9d-8e7f6a5b4c3d",
        ],
    },
    Info {
        key: "LightSwitch",
        title: "Light Switch",
        default_on: false,
        create: |cx| Box::new(light_switch::LightSwitch::new(cx)),
        signals: &["PowerToys-LightSwitch-ToggleEvent-d8dc2f29-8c94-4ca1-8c5f-3e2b1e3c4f5a"],
    },
    Info {
        key: "TextExtractor",
        title: "Text Extractor",
        default_on: false,
        create: |cx| Box::new(text_extractor::TextExtractor::new(cx)),
        signals: &["PowerOCREvent-dc864e06-e1af-4ecc-9078-f98bee745e3a"],
    },
    Info {
        key: "CropAndLock",
        title: "Crop And Lock",
        default_on: false,
        create: |cx| Box::new(crop_and_lock::CropAndLock::new(cx)),
        signals: &[
            "PowerToysCropAndLockReparentEvent-6060860a-76a1-44e8-8d0e-6355785e9c36",
            "PowerToysCropAndLockThumbnailEvent-1637be50-da72-46b2-9220-b32b206b2434",
            "PowerToysCropAndLockScreenshotEvent-ff077ab2-8360-4bd1-864a-637389d35593",
            "PowerToysCropAndLockExitEvent-d995d409-7b70-482b-bad6-e7c8666f375a",
        ],
    },
    Info {
        key: "AdvancedPaste",
        title: "Advanced Paste",
        default_on: false,
        create: |cx| Box::new(advanced_paste::AdvancedPaste::new(cx)),
        signals: &["PowerToys_AdvancedPaste_ShowUI"],
    },
    Info {
        key: keyboard_manager::KEY,
        title: "Keyboard Manager",
        default_on: false,
        create: |cx| Box::new(keyboard_manager::KeyboardManager::new(cx)),
        signals: &["PowerToysOpenNewKeyboardManagerEvent-9c1d2e3f-4b5a-6c7d-8e9f-0a1b2c3d4e5f"],
    },
    Info { key: quick_accent::KEY, title: "Quick Accent", default_on: false, create: |cx| Box::new(quick_accent::QuickAccent::new(cx)), signals: &[] },
    Info {
        key: "Measure Tool",
        title: "Screen Ruler",
        default_on: true,
        create: |cx| Box::new(ruler::Ruler::new(cx)),
        signals: &["MeasureToolEvent-3d46745f-09b3-4671-a577-236be7abd199"],
    },
    Info {
        key: "Shortcut Guide",
        title: "Shortcut Guide",
        default_on: true,
        create: |cx| Box::new(shortcut_guide::ShortcutGuide::new(cx)),
        signals: &["ShortcutGuide-TriggerEvent-d4275ad3-2531-4d19-9252-c0becbd9b496", "ShortcutGuide-WinKeyHoldEvent-b5eb7614-d1c4-49d7-9813-ab277aabdd80"],
    },
    Info { key: "Peek", title: "Peek", default_on: true, create: |cx| Box::new(peek::Peek::new(cx)), signals: &["ShowPeekEvent"] },
    Info { key: "File Explorer", title: "File Explorer add-ons", default_on: true, create: |cx| Box::new(file_explorer::FileExplorer::new(cx)), signals: &[] },
    Info { key: "PowerRename", title: "PowerRename", default_on: true, create: |cx| Box::new(file_menus::FileMenu::new(cx, Menu::Rename)), signals: &[] },
    Info { key: "Image Resizer", title: "Image Resizer", default_on: true, create: |cx| Box::new(file_menus::FileMenu::new(cx, Menu::Resize)), signals: &[] },
    Info { key: "File Locksmith", title: "File Locksmith", default_on: true, create: |cx| Box::new(file_menus::FileMenu::new(cx, Menu::Locksmith)), signals: &[] },
    Info { key: "NewPlus", title: "New+", default_on: false, create: |cx| Box::new(file_menus::FileMenu::new(cx, Menu::NewPlus)), signals: &[] },
    Info {
        key: "Hosts",
        title: "Hosts File Editor",
        default_on: false,
        create: |cx| Box::new(editors::Launcher::new(cx, Editor::Hosts)),
        signals: &["Hosts-ShowHostsEvent-5a0c0aae-5ff5-40f5-95c2-20e37ed671f0", "Hosts-ShowHostsAdminEvent-60ff44e2-efd3-43bf-928a-f4d269f98bec"],
    },
    Info {
        key: "EnvironmentVariables",
        title: "Environment Variables",
        default_on: false,
        create: |cx| Box::new(editors::Launcher::new(cx, Editor::Environment)),
        signals: &["PowerToysEnvironmentVariables-ShowEnvironmentVariablesEvent-1021f616-e951-4d64-b231-a8f972159978", "PowerToysEnvironmentVariables-EnvironmentVariablesAdminEvent-8c95d2ad-047c-49a2-9e8b-b4656326cfb2"],
    },
    Info {
        key: "RegistryPreview",
        title: "Registry Preview",
        default_on: false,
        create: |cx| Box::new(editors::Launcher::new(cx, Editor::Registry)),
        signals: &["RegistryPreviewEvent-4C559468-F75A-4E7F-BC4F-9C9688316687"],
    },
    Info { key: "CmdNotFound", title: "Command Not Found", default_on: false, create: |cx| Box::new(editors::Launcher::new(cx, Editor::CommandNotFound)), signals: &[] },
    Info {
        key: crate::workspaces::KEY,
        title: "Workspaces",
        default_on: false,
        create: |cx| Box::new(workspaces::Workspaces::new(cx)),
        signals: &[crate::workspaces::EDITOR_EVENT, crate::workspaces::HOTKEY_EVENT],
    },
    Info {
        key: crate::run::KEY,
        title: "PowerToys Run",
        default_on: true,
        create: |cx| Box::new(run::Run::new(cx)),
        signals: &[crate::run::EVENT, crate::run::HOOK_EVENT],
    },
    Info {
        key: crate::power_display::data::KEY,
        title: "Power Display",
        default_on: false,
        create: |cx| Box::new(power_display::PowerDisplay::new(cx)),
        signals: power_display::SIGNALS,
    },
    Info {
        key: crate::cmdpal::KEY,
        title: "Command Palette",
        default_on: true,
        create: |cx| Box::new(cmdpal::CmdPal::new(cx)),
        signals: &[crate::cmdpal::SHOW_EVENT, crate::cmdpal::EXIT_EVENT],
    },
    Info { key: "HotCorners", title: "Hot Corners", default_on: false, create: |cx| Box::new(hot_corners::HotCorners::new(cx)), signals: &[] },
    Info { key: "MicMute", title: "Mute Microphone", default_on: false, create: |cx| Box::new(mic_mute::MicMute::new(cx)), signals: &["ToysRust-MicMuteEvent-3f0b8c55-2c0e-4a53-9d0c-7a1f5e6b2d48"] },
    Info {
        key: audio_switch::KEY,
        title: "Audio Switch",
        default_on: false,
        create: |cx| Box::new(audio_switch::AudioSwitch::new(cx)),
        signals: &["ToysRust-AudioSwitchPlaybackEvent-6a1f0c7e-9b54-4d0a-8f37-c25e41d7b390", "ToysRust-AudioSwitchRecordingEvent-e83d52b6-17fc-4a69-b0c8-5d9a2f60e714"],
    },
    Info { key: "ActiveWindow", title: "Active Window", default_on: false, create: |cx| Box::new(active_window::ActiveWindow::new(cx)), signals: &[] },
    Info { key: "KeysOnScreen", title: "Keys On Screen", default_on: false, create: |cx| Box::new(show_keys::ShowKeys::new(cx)), signals: &["ToysRust-KeysOnScreenEvent-b0d6f5a1-7a55-4c38-8d57-2f1c9b6e4a90"] },
    Info { key: zoomit::KEY, title: "ZoomIt", default_on: false, create: |cx| Box::new(zoomit::ZoomIt::new(cx)), signals: zoomit::SIGNALS },
];

pub fn index_of(key: &str) -> usize {
    ALL.iter().position(|m| m.key == key).unwrap()
}

const fn keys(win: bool, ctrl: bool, shift: bool, alt: bool, key: u8) -> Hotkey {
    Hotkey { win, ctrl, shift, alt, key }
}

pub use awake::{set_mode as awake_set_mode, toggle_display as awake_toggle_display};
pub use awake::menu as awake_menu;
pub use color_picker_editor::{Editor as ColorEditor, Format as ColorFormat, formats as color_formats, save_formats as save_color_formats};
pub use keyboard_manager::{EDITOR_SHORTCUT as KEYBOARD_EDITOR_SHORTCUT, Editor as KeyboardEditor};
