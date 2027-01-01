//! New+: a new file or folder from a template, offered on the background of an Explorer folder.
use crate::{rename, settings::{Props, Store}, sys};
use std::{io, os::windows::{ffi::{OsStrExt, OsStringExt}, fs::MetadataExt}, path::{Path, PathBuf}, time::SystemTime};
use windows::{
    Win32::{Foundation::SYSTEMTIME, Storage::FileSystem::*, System::SystemInformation::GetLocalTime, UI::Shell::{Common::ITEMIDLIST, *}},
    core::PCWSTR,
};

pub struct Settings {
    pub templates: PathBuf,
    pub hide_extension: bool,
    pub hide_digits: bool,
    pub variables: bool,
}

impl Settings {
    /// `root` is the folder of PowerToys' settings.
    pub fn load(root: &Path) -> Settings {
        let folder = root.join("NewPlus");
        let file = Store::read(&folder.join("settings.json")).unwrap_or_default();
        let p = Props(&file);
        Settings {
            templates: p.str("TemplateLocation").filter(|s| !s.is_empty()).map_or_else(|| folder.join("Templates"), PathBuf::from),
            hide_extension: p.bool("HideFileExtension", true),
            hide_digits: p.bool("HideStartingDigits", true),
            variables: p.bool("ReplaceVariables", false),
        }
    }
}

/// Something to start with, when there is no templates folder yet.
pub fn ensure_templates(folder: &Path) -> io::Result<()> {
    if folder.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(folder.join("Folder"))?;
    std::fs::write(folder.join("Text document.txt"), "")
}

fn hidden(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| m.file_attributes() & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0)
}

/// Folders first, then the files that are not hidden, each sorted by name.
pub fn templates(folder: &Path) -> Vec<PathBuf> {
    let mut all: Vec<(bool, PathBuf)> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path())
        .filter_map(|p| { let file = !p.is_dir(); (!(file && hidden(&p))).then_some((file, p)) })
        .collect();
    all.sort_by_cached_key(|a| (a.0, a.1.as_os_str().encode_wide().collect::<Vec<_>>()));
    all.into_iter().map(|a| a.1).collect()
}

/// The dot that starts the extension, as C++ paths see it.
fn extension_at(name: &str) -> usize {
    name.rfind('.').filter(|&i| i > 0 && name != "..").unwrap_or(name.len())
}

/// "01. Report.txt" gives "Report.txt": the digits only order the templates.
fn without_digits(name: &str, is_folder: bool) -> &str {
    let (stem, extension) = name.split_at(extension_at(name));
    if !stem.is_empty() && stem.bytes().all(|c| c.is_ascii_digit()) && (!is_folder || extension.is_empty()) {
        return name;
    }
    let rest = name.trim_start_matches(|c: char| c.is_ascii_digit());
    if rest.len() == name.len() {
        return name;
    }
    match rest.strip_prefix('.') {
        Some(r) => r.strip_prefix(' ').unwrap_or(r),
        None => rest.strip_prefix(' ').map_or(rest, |r| r.strip_prefix('.').unwrap_or(r)),
    }
}

/// `%NAME%` from the environment; what is not defined stays.
fn environment(text: &str, var: impl Fn(&str) -> Option<String>) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(open) = rest.find('%') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('%') else { return out + &rest[open..] };
        if close == 0 {
            out.push('%');
            rest = after;
            continue;
        }
        match var(&after[..close]).filter(|v| !v.is_empty()) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&rest[open..open + close + 2]),
        }
        rest = &after[close + 1..];
    }
    out + rest
}

fn resolve(name: &str, parent: &str, now: &SYSTEMTIME) -> String {
    let mut name = name.to_string();
    if name.contains('$') && let Some(dated) = rename::expand_time(&rename::wide(&name), now, None) {
        name = String::from_utf16_lossy(&dated);
    }
    name = environment(&name, |v| std::env::var(v).ok());
    if !parent.is_empty() {
        name = name.replace("$PARENT_FOLDER_NAME", parent);
    }
    name.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], " ")
}

fn now() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// How a template reads in the menu.
pub fn title(template: &Path, s: &Settings) -> String {
    let (name, is_folder) = (file_name(template), template.is_dir());
    let mut title = if s.hide_digits { without_digits(&name, is_folder).to_string() } else { name };
    if s.variables {
        title = resolve(&title, "$PARENT_FOLDER_NAME", &now());
    }
    if s.hide_extension && !is_folder {
        title.truncate(extension_at(&title));
    }
    title
}

/// `path`, or else with " (1)", " (2)"… before the extension.
fn unique(path: PathBuf) -> PathBuf {
    let name = file_name(&path);
    let (stem, extension) = name.split_at(extension_at(&name));
    let mut candidates = (1..).map(|n| path.with_file_name(format!("{stem} ({n}){extension}")));
    if path.exists() { candidates.find(|p| !p.exists()).unwrap_or(path.clone()) } else { path.clone() }
}

fn target(template: &Path, folder: &Path, s: &Settings) -> PathBuf {
    let name = file_name(template);
    let mut name = if s.hide_digits { without_digits(&name, template.is_dir()).to_string() } else { name };
    if s.variables {
        name = resolve(&name, &file_name(folder), &now());
    }
    unique(folder.join(name))
}

/// Variables in the names inside a copied folder, the deepest first.
fn resolve_inside(folder: &Path, now: &SYSTEMTIME) -> io::Result<()> {
    for entry in std::fs::read_dir(folder)?.collect::<io::Result<Vec<_>>>()? {
        let path = entry.path();
        if path.is_dir() {
            resolve_inside(&path, now)?;
        }
        let name = file_name(&path);
        let new = resolve(&name, &file_name(folder), now);
        if !hidden(&path) && !new.eq_ignore_ascii_case(&name) {
            std::fs::rename(&path, unique(folder.join(new)))?;
        }
    }
    Ok(())
}

/// The files of a new item were not written when the template was.
fn touch(path: &Path, time: SystemTime) {
    if path.is_dir() {
        std::fs::read_dir(path).into_iter().flatten().flatten().for_each(|e| touch(&e.path(), time));
    } else if let Ok(file) = std::fs::File::options().write(true).open(path) {
        let _ = file.set_modified(time);
    }
}

/// Copies as Explorer does, with its progress, errors and Ctrl+Z.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let list = |p: &Path| p.as_os_str().encode_wide().chain([0, 0]).collect::<Vec<u16>>();
    let (from, to) = (list(from), list(to));
    let mut operation = SHFILEOPSTRUCTW { wFunc: FO_COPY, pFrom: PCWSTR(from.as_ptr()), pTo: PCWSTR(to.as_ptr()), fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR | FOF_NOCOPYSECURITYATTRIBS).0 as u16, ..Default::default() };
    match unsafe { SHFileOperationW(&mut operation) } {
        0 => Ok(()),
        e => Err(io::Error::other(format!("copy failed ({e})"))),
    }
}

/// The new file or folder, with its variables resolved.
pub fn create(template: &Path, folder: &Path, s: &Settings) -> io::Result<PathBuf> {
    let target = target(template, folder, s);
    copy(template, &target)?;
    if s.variables && target.is_dir() {
        resolve_inside(&target, &now())?;
    }
    touch(&target, SystemTime::now());
    Ok(target)
}

/// Selects it in its Explorer window, ready to type its name.
pub fn edit_name(path: &Path) {
    let id = |p: &Path| {
        let wide = sys::wide(&p.to_string_lossy());
        unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) }
    };
    let (Some(folder), item) = (path.parent().map(id), id(path)) else { return };
    unsafe {
        if !folder.is_null() && !item.is_null() {
            let items: [*const ITEMIDLIST; 1] = [ILFindLastID(item)];
            let _ = SHOpenFolderAndSelectItems(folder, Some(&items), OFASI_EDIT);
        }
        ILFree(Some(folder));
        ILFree(Some(item));
    }
}

/// A template travels in a command line of the registry, where `%` means something: it goes as `|`,
/// which no file name has.
pub fn escape(template: &Path) -> String {
    template.to_string_lossy().replace('%', "|")
}

pub fn unescape(arg: &Path) -> PathBuf {
    let wide: Vec<u16> = arg.as_os_str().encode_wide().map(|c| if c == u16::from(b'|') { u16::from(b'%') } else { c }).collect();
    std::ffi::OsString::from_wide(&wide).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starting_digits() {
        for (name, is_folder, expected) in [
            ("01. Report.txt", false, "Report.txt"), ("1 .x", false, "x"), ("10 Notes", false, "Notes"), ("2025.txt", false, "2025.txt"), ("2025", true, "2025"),
            ("01.folder", true, "folder"), ("Plan 9.txt", false, "Plan 9.txt"), ("7-zip", false, "-zip"),
        ] {
            assert_eq!(without_digits(name, is_folder), expected, "{name}");
        }
    }

    #[test]
    fn variables() {
        let var = |v: &str| (v == "USER").then(|| "ana".to_string());
        for (text, expected) in [("%USER%.txt", "ana.txt"), ("%NOPE% %USER%", "%NOPE% ana"), ("100%", "100%"), ("a%%USER%", "a%ana")] {
            assert_eq!(environment(text, var), expected, "{text}");
        }
        let time = SYSTEMTIME { wYear: 2030, wMonth: 1, wDay: 5, ..Default::default() };
        assert_eq!(resolve("$YYYY-$MM $PARENT_FOLDER_NAME?", "docs", &time), "2030-01 docs ");
        assert_eq!(unescape(Path::new(&escape(Path::new(r"C:\t\50% %V.txt")))), Path::new(r"C:\t\50% %V.txt"));
    }

    #[test]
    fn templates_and_new_names() {
        let root = std::env::temp_dir().join(format!("toysrust-newplus-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut s = Settings::load(&root);
        assert_eq!((s.templates.clone(), s.hide_extension, s.hide_digits, s.variables), (root.join("NewPlus").join("Templates"), true, true, false));
        ensure_templates(&s.templates).unwrap();
        std::fs::write(s.templates.join("01. Letter.docx"), b"x").unwrap();
        let list = templates(&s.templates);
        assert_eq!(list.iter().map(|p| title(p, &s)).collect::<Vec<_>>(), ["Folder", "Letter", "Text document"]);
        assert_eq!(target(&list[1], &root, &s), root.join("Letter.docx"));
        std::fs::write(root.join("Letter.docx"), b"x").unwrap();
        std::fs::write(root.join("Letter (1).docx"), b"x").unwrap();
        assert_eq!(target(&list[1], &root, &s), root.join("Letter (2).docx"));
        (s.hide_digits, s.hide_extension) = (false, false);
        assert_eq!(title(&list[1], &s), "01. Letter.docx");
        s.hide_digits = true;
        assert_eq!(create(&list[1], &root, &s).unwrap(), root.join("Letter (2).docx"));
        assert_eq!(std::fs::read(root.join("Letter (2).docx")).unwrap(), b"x");
        assert!(create(&list[0], &root, &s).unwrap().is_dir());

        let made = root.join("made");
        std::fs::create_dir_all(made.join("sub")).unwrap();
        std::fs::create_dir_all(made.join("of $PARENT_FOLDER_NAME")).unwrap();
        std::fs::write(made.join("sub").join("$PARENT_FOLDER_NAME.txt"), b"x").unwrap();
        resolve_inside(&made, &now()).unwrap();
        assert!(made.join("sub").join("sub.txt").exists() && made.join("of made").is_dir());
        std::fs::remove_dir_all(root).unwrap();
    }
}
