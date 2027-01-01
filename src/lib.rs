//! ToysRust: PowerToys-compatible utilities hosted in one process.
pub mod backup;
pub mod cmdpal;
pub mod color;
#[cfg(windows)]
pub mod editors;
pub mod explorer_ids;
#[cfg(windows)]
pub mod file_explorer;
#[cfg(windows)]
pub mod file_windows;
pub mod input;
pub mod glide;
pub mod gdi;
#[cfg(windows)]
pub mod locksmith;
#[cfg(windows)]
pub mod material;
pub mod logic;
pub mod ocr;
pub mod ocr_text;
pub mod prefs;
pub mod portable;
#[cfg(windows)]
pub mod peek;
#[cfg(windows)]
pub mod power_display;
pub mod schedule;
pub mod selection;
pub mod measure;
#[cfg(windows)]
pub mod mwb;
pub mod settings;
#[cfg(windows)]
pub mod shell_menu;
pub mod shortcuts;
pub mod win;
pub mod window;
pub mod run;
pub mod workspaces;
pub mod zone_store;
pub mod zones;

#[cfg(windows)]
pub mod app;
#[cfg(windows)]
pub mod comp;
#[cfg(windows)]
pub mod gpo;
#[cfg(windows)]
pub mod install;
#[cfg(windows)]
pub mod update;
pub mod lang;
#[cfg(windows)]
pub mod modules;
#[cfg(windows)]
pub mod newplus;
#[cfg(windows)]
pub mod paint;
#[cfg(windows)]
pub mod rename;
#[cfg(windows)]
pub mod resize;
#[cfg(windows)]
pub mod settings_ui;
#[cfg(windows)]
pub mod sys;
#[cfg(windows)]
pub mod ui;
