//! Entries in the Explorer context menu: verbs under `HKCU\Software\Classes`, which need no DLL and
//! no rights. What to write is computed apart from writing it, so that it can be tested.
use crate::{app::tr, editors::Editor, file_windows::Tool, newplus, settings::{Props, Store}, sys};
use serde_json::json;
use std::{ffi::c_void, io, path::Path};
use windows::{
    Win32::{Foundation::*, System::Registry::*, UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify}},
    core::PCWSTR,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Menu { Rename, Resize, Locksmith, NewPlus, Registry }

#[derive(Clone, PartialEq, Debug)]
pub enum Value { Text(String), Number(u32) }

/// A key under `Software\Classes` and its values; the empty name is the default value.
#[derive(Clone, PartialEq, Debug)]
pub struct Key { pub path: String, pub values: Vec<(&'static str, Value)> }

const CLASSES: &str = "Software\\Classes\\";

impl Menu {
    pub const ALL: [Menu; 5] = [Menu::Rename, Menu::Resize, Menu::Locksmith, Menu::NewPlus, Menu::Registry];

    /// Everything this menu ever writes is inside these.
    fn roots(self) -> &'static [&'static str] {
        match self {
            Menu::Rename => &[r"AllFilesystemObjects\shell\ToysRust.PowerRename"],
            // Explorer offers it for what Windows perceives as pictures, as PowerToys does.
            Menu::Resize => &[r"SystemFileAssociations\image\shell\ToysRust.ImageResizer"],
            Menu::Locksmith => &[r"AllFilesystemObjects\shell\ToysRust.FileLocksmith", r"Drive\shell\ToysRust.FileLocksmith"],
            Menu::NewPlus => &[r"Directory\Background\shell\ToysRust.NewPlus"],
            Menu::Registry => &[r"SystemFileAssociations\.reg\shell\ToysRust.RegistryPreview"],
        }
    }
}

/// A setting of the modules that keep them in a flat file of their own.
fn flag(root: &Path, module: &str, file: &str, key: &str, default: bool) -> bool {
    let doc = json!({ "properties": Store::read(&root.join(module).join(file)).unwrap_or_default() });
    Props(&doc).bool(key, default)
}

/// What `menu` should have in the registry. `root` is the folder of PowerToys' settings.
pub fn keys(menu: Menu, root: &Path, exe: &Path) -> Vec<Key> {
    let exe = exe.display();
    if menu == Menu::NewPlus {
        return new_menu(root, &exe.to_string());
    }
    if menu == Menu::Registry {
        let path = menu.roots()[0];
        let values = vec![("MUIVerb", Value::Text(tr("Preview with Registry Preview", "Ver con Vista previa del Registro").into())), ("Icon", Value::Text(format!("\"{exe}\",0")))];
        let command = Value::Text(format!("\"{exe}\" {} \"%1\"", Editor::Registry.flag()));
        return vec![Key { path: path.into(), values }, Key { path: format!("{path}\\command"), values: vec![("", command)] }];
    }
    let (tool, title, icon, extended) = match menu {
        Menu::Rename => (
            Tool::Rename,
            tr("Rename with Pow&erRename", "Cambiar nombre con Pow&erRename"),
            flag(root, "PowerRename", "power-rename-settings.json", "ShowIcon", true),
            flag(root, "PowerRename", "power-rename-settings.json", "ExtendedContextMenuOnly", false),
        ),
        Menu::Resize => (Tool::Resize, tr("Resize with Image Resizer", "Cambiar tamaño con Image Resizer"), true, false),
        Menu::Locksmith => (Tool::Locksmith, tr("Unlock with File Locksmith", "Desbloquear con File Locksmith"), true, flag(root, "File Locksmith", "file-locksmith-settings.json", "showInExtendedContextMenu", false)),
        Menu::NewPlus | Menu::Registry => unreachable!("written above"),
    };
    menu.roots().iter().flat_map(|path| {
        let mut values = vec![("MUIVerb", Value::Text(title.into())), ("MultiSelectModel", Value::Text("Player".into()))];
        if icon {
            values.push(("Icon", Value::Text(format!("\"{exe}\",0"))));
        }
        if extended {
            values.push(("Extended", Value::Text(String::new())));
        }
        let command = Value::Text(format!("\"{exe}\" {} \"%1\"", tool.flag()));
        [Key { path: path.to_string(), values }, Key { path: format!("{path}\\command"), values: vec![("", command)] }]
    }).collect()
}

/// Explorer shows at most this many entries in a submenu written in the registry.
const SUBMENU: usize = 16;

fn new_menu(root: &Path, exe: &str) -> Vec<Key> {
    let s = newplus::Settings::load(root);
    let path = Menu::NewPlus.roots()[0];
    let text = |t: String| Value::Text(t);
    let mut keys = vec![Key { path: path.into(), values: vec![("MUIVerb", text("New+".into())), ("SubCommands", text(String::new())), ("Icon", text(format!("\"{exe}\",0")))] }];
    let mut entry = |n: usize, values: Vec<(&'static str, Value)>, command: String| {
        keys.push(Key { path: format!("{path}\\shell\\{n:02}"), values });
        keys.push(Key { path: format!("{path}\\shell\\{n:02}\\command"), values: vec![("", Value::Text(command))] });
    };
    let templates = newplus::templates(&s.templates);
    let shown = templates.len().min(SUBMENU - 1);
    for (n, template) in templates.iter().take(shown).enumerate() {
        // A single & would be read as the letter to press.
        let title = newplus::title(template, &s).replace('&', "&&");
        entry(n, vec![("MUIVerb", text(title))], format!("\"{exe}\" {} \"{}\" \"%V\"", Tool::NewPlus.flag(), newplus::escape(template)));
    }
    // 0x20 draws a line above.
    entry(shown, vec![("MUIVerb", text(tr("Open templates", "Abrir plantillas").into())), ("CommandFlags", Value::Number(0x20))], format!("explorer.exe \"{}\"", s.templates.display()));
    keys
}

fn done(r: WIN32_ERROR) -> io::Result<()> {
    match r {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        e => Err(io::Error::from_raw_os_error(e.0 as i32)),
    }
}

fn delete(menu: Menu) -> io::Result<()> {
    menu.roots().iter().try_for_each(|root| {
        let path = sys::wide(&format!("{CLASSES}{root}"));
        done(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr())) })?;
        done(unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr())) })
    })
}

fn write(key: &Key) -> io::Result<()> {
    let path = sys::wide(&format!("{CLASSES}{}", key.path));
    key.values.iter().try_for_each(|(name, value)| {
        let name = sys::wide(name);
        let (kind, data): (_, Vec<u8>) = match value {
            Value::Text(text) => (REG_SZ, sys::wide(text).iter().flat_map(|c| c.to_le_bytes()).collect()),
            Value::Number(n) => (REG_DWORD, n.to_le_bytes().to_vec()),
        };
        // Creates the key too.
        done(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), PCWSTR(name.as_ptr()), kind.0, Some(data.as_ptr() as *const c_void), data.len() as u32) })
    })
}

fn notify() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// Whether its entry is in the registry.
pub fn registered(menu: Menu) -> bool {
    let path = sys::wide(&format!("{CLASSES}{}", menu.roots()[0]));
    unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), PCWSTR::null(), RRF_RT_ANY, None, None, None) }.is_ok()
}

/// Replaces what the menu had by `keys`. Never call it for a private instance.
pub fn install(menu: Menu, keys: &[Key]) -> io::Result<()> {
    let r = delete(menu).and_then(|()| keys.iter().try_for_each(write));
    notify();
    r
}

pub fn remove(menu: Menu) -> io::Result<()> {
    let r = delete(menu);
    notify();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(key: &Key, name: &str) -> Option<String> {
        key.values.iter().find(|v| v.0 == name).map(|v| match &v.1 { Value::Text(t) => t.clone(), Value::Number(n) => n.to_string() })
    }

    #[test]
    fn verbs_follow_the_settings() {
        let root = std::env::temp_dir().join(format!("toysrust-menu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let exe = Path::new(r"C:\a b\toysrust.exe");

        let rename = keys(Menu::Rename, &root, exe);
        assert_eq!(rename.iter().map(|k| k.path.as_str()).collect::<Vec<_>>(), [r"AllFilesystemObjects\shell\ToysRust.PowerRename", r"AllFilesystemObjects\shell\ToysRust.PowerRename\command"]);
        assert_eq!(text(&rename[0], "MultiSelectModel").as_deref(), Some("Player"));
        assert_eq!(text(&rename[0], "Icon").as_deref(), Some(r#""C:\a b\toysrust.exe",0"#));
        assert_eq!((text(&rename[0], "Extended"), text(&rename[1], "").unwrap()), (None, r#""C:\a b\toysrust.exe" --rename "%1""#.to_string()));

        std::fs::create_dir_all(root.join("PowerRename")).unwrap();
        std::fs::write(root.join("PowerRename").join("power-rename-settings.json"), r#"{"ShowIcon":false,"ExtendedContextMenuOnly":true}"#).unwrap();
        let rename = keys(Menu::Rename, &root, exe);
        assert_eq!((text(&rename[0], "Icon"), text(&rename[0], "Extended")), (None, Some(String::new())));

        std::fs::create_dir_all(root.join("File Locksmith")).unwrap();
        std::fs::write(root.join("File Locksmith").join("file-locksmith-settings.json"), r#"{"showInExtendedContextMenu":true}"#).unwrap();
        let locksmith = keys(Menu::Locksmith, &root, exe);
        assert_eq!(locksmith.len(), 4);
        assert!(text(&locksmith[2], "Extended").is_some() && locksmith[2].path.starts_with("Drive"));
        // Nothing outside what is removed with the module.
        for menu in Menu::ALL {
            assert!(keys(menu, &root, exe).iter().all(|k| menu.roots().iter().any(|r| k.path.starts_with(r))));
        }
        let preview = keys(Menu::Registry, &root, exe);
        assert_eq!(text(&preview[1], "").unwrap(), r#""C:\a b\toysrust.exe" --registry "%1""#);
        let templates = root.join("NewPlus").join("Templates");
        std::fs::create_dir_all(&templates).unwrap();
        std::fs::write(templates.join("A & B.txt"), b"").unwrap();
        let new = keys(Menu::NewPlus, &root, exe);
        assert_eq!(new.len(), 5);
        assert_eq!(text(&new[0], "SubCommands").as_deref(), Some(""));
        assert_eq!(text(&new[1], "MUIVerb").as_deref(), Some("A && B"));
        assert_eq!(text(&new[2], "").unwrap(), format!(r#""C:\a b\toysrust.exe" --newplus "{}" "%V""#, templates.join("A & B.txt").display()));
        assert_eq!(text(&new[3], "CommandFlags").as_deref(), Some("32"));
        for n in 0..20 {
            std::fs::write(templates.join(format!("{n}x.txt")), b"").unwrap();
        }
        assert_eq!(keys(Menu::NewPlus, &root, exe).len(), 1 + 2 * SUBMENU);
        std::fs::remove_dir_all(root).unwrap();
    }
}
