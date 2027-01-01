//! Hosts File Editor and its kin are windows of their own: while one is enabled, PowerToys' events
//! open it. Registry Preview also has its entry in the menu of .reg files.
use super::{Cx, Module, file_menus::FileMenu};
use crate::{editors::{self, Editor}, settings::Props, shell_menu::Menu, sys::Event};

pub struct Launcher {
    cx: Cx,
    editor: Editor,
    menu: Option<FileMenu>,
}

impl Launcher {
    pub fn new(cx: Cx, editor: Editor) -> Self {
        let menu = (editor == Editor::Registry).then(|| FileMenu::new(cx.clone(), Menu::Registry));
        Self { cx, editor, menu }
    }
}

impl Module for Launcher {
    fn configure(&mut self, _: &Props) {}

    fn files_changed(&mut self) {
        if let Some(m) = &mut self.menu {
            m.files_changed();
        }
    }

    /// Signal 0 opens it as we are, signal 1 as administrator.
    fn event(&mut self, ev: &Event) {
        if let Event::Hotkey { id, .. } = *ev {
            editors::open(self.editor, &self.cx.store.root, self.cx.private, Some(id == 1));
        }
    }
}
