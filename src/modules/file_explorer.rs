//! File Explorer add-ons: while enabled, each switch of PowerToys' "File Explorer" settings has its
//! preview handler or thumbnail provider registered. The work is done by the DLL of `explorer/`.
use super::{Cx, Module};
use crate::{app::log_err, explorer_ids::HANDLERS, file_explorer::{self, Wanted}, gpo, settings::Props, sys::Event};

pub struct FileExplorer {
    cx: Cx,
    written: Option<Wanted>,
}

impl FileExplorer {
    pub fn new(cx: Cx) -> Self {
        Self { cx, written: None }
    }
}

impl Module for FileExplorer {
    fn configure(&mut self, p: &Props) {
        // A private instance never touches the registry.
        if self.cx.private {
            return;
        }
        let wanted = std::array::from_fn(|i| {
            let h = &HANDLERS[i];
            gpo::file_explorer(h.policy).unwrap_or_else(|| p.bool(h.setting, h.default_on))
        });
        if self.written == Some(wanted) {
            return;
        }
        let dll = match std::env::current_exe().and_then(|exe| file_explorer::dll_beside(&exe)) {
            Ok(dll) => dll,
            Err(e) => return log_err("File Explorer add-ons", Err::<(), _>(e)),
        };
        if !dll.is_file() {
            return log_err("File Explorer add-ons", Err::<(), _>(format!("{} is not there", dll.display())));
        }
        log_err("File Explorer add-ons", file_explorer::install(&wanted, &dll));
        self.written = Some(wanted);
    }

    fn event(&mut self, _: &Event) {}
}

impl Drop for FileExplorer {
    fn drop(&mut self) {
        if self.written.is_some() {
            log_err("File Explorer add-ons", file_explorer::uninstall());
        }
    }
}
