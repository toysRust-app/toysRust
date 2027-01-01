//! PowerRename, Image Resizer, File Locksmith and New+ live in Explorer's context menu: while one is
//! enabled its entry is there, and each use starts a process of its own.
use super::{Cx, Module};
use crate::{app::log_err, newplus, settings::Props, shell_menu::{self, Key, Menu}, sys::Event};

pub struct FileMenu {
    cx: Cx,
    menu: Menu,
    written: Option<Vec<Key>>,
}

impl FileMenu {
    pub fn new(cx: Cx, menu: Menu) -> Self {
        Self { cx, menu, written: None }
    }
}

impl Module for FileMenu {
    fn configure(&mut self, _: &Props) {}

    /// The settings of the menus are in several files, so it looks at every change.
    fn files_changed(&mut self) {
        // A private instance never touches the registry.
        if self.cx.private {
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        if self.menu == Menu::NewPlus {
            log_err("templates folder", newplus::ensure_templates(&newplus::Settings::load(&self.cx.store.root).templates));
        }
        let keys = shell_menu::keys(self.menu, &self.cx.store.root, &exe);
        if self.written.as_ref() != Some(&keys) {
            log_err("context menu", shell_menu::install(self.menu, &keys));
            self.written = Some(keys);
        }
    }

    fn event(&mut self, _: &Event) {}
}

impl Drop for FileMenu {
    fn drop(&mut self) {
        if self.written.is_some() {
            log_err("context menu", shell_menu::remove(self.menu));
        }
    }
}
