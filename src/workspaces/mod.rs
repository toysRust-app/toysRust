//! PowerToys' Workspaces: captures the open applications with their places and opens them again.
//! The files are PowerToys' own (`Workspaces\workspaces.json`), so a workspace made by one program
//! works in the other. The editor and the launcher are processes of their own.
pub mod arrange;
pub mod data;
#[cfg(windows)]
pub mod desktop;
#[cfg(windows)]
pub mod editor;
#[cfg(windows)]
pub mod launcher;
#[cfg(windows)]
pub mod shortcut;
#[cfg(test)]
mod tests;

/// Name of the settings folder and of the module.
pub const KEY: &str = "Workspaces";

/// PowerToys' events: show the editor, and its shortcut.
pub const EDITOR_EVENT: &str = "Workspaces-LaunchEditorEvent-a55ff427-cf62-4994-a2cd-9f72139296bf";
pub const HOTKEY_EVENT: &str = "PowerToys-Workspaces-HotkeyEvent-2625C3C8-BAC9-4DB3-BCD6-3B4391A26FD0";
