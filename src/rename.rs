//! The PowerRename engine: what every selected file and folder would be called, and renaming them.
//!
//! A window calls `collect` once, `preview` in a worker thread at every change of the text boxes
//! (cancelling the previous one) and `apply` at the end. All of them need COM in their thread.
pub mod history;
pub mod metadata;
pub(crate) mod names;
pub mod regex;

use metadata::{Patterns, Source};
pub use names::{expand_time, wide};
use names::{Case, Part, Scope};
use regex::{Dialect, Regex};
use std::os::windows::{ffi::{OsStrExt, OsStringExt}, fs::MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows::Win32::Foundation::{FILETIME, HWND, SYSTEMTIME};
use windows::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::SystemServices::{SFGAO_CANRENAME, SFGAO_FOLDER, SFGAO_STREAM};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Shell::*;
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, Result, implement};

/// Stored as a number in the file of the last options, so these values are PowerToys' own.
pub mod flags {
    pub const CASE_SENSITIVE: u32 = 0x1;
    pub const MATCH_ALL: u32 = 0x2;
    pub const REGEX: u32 = 0x4;
    pub const ENUMERATE: u32 = 0x8;
    pub const EXCLUDE_FILES: u32 = 0x10;
    pub const EXCLUDE_FOLDERS: u32 = 0x20;
    pub const EXCLUDE_SUBFOLDERS: u32 = 0x40;
    pub const NAME_ONLY: u32 = 0x80;
    pub const EXTENSION_ONLY: u32 = 0x100;
    pub const UPPERCASE: u32 = 0x200;
    pub const LOWERCASE: u32 = 0x400;
    pub const TITLE_CASE: u32 = 0x800;
    pub const CAPITALIZED: u32 = 0x1000;
    pub const RANDOMIZE: u32 = 0x2000;
    pub const CREATION_TIME: u32 = 0x4000;
    pub const MODIFICATION_TIME: u32 = 0x8000;
    pub const ACCESS_TIME: u32 = 0x10000;
    pub const METADATA_EXIF: u32 = 0x20000;
    pub const METADATA_XMP: u32 = 0x40000;
    pub const SENTENCE_CASE: u32 = 0x80000;
}
use flags::*;

/// What to search and write, compiled once for all the items.
pub struct Rules { flags: u32, search: Vec<u16>, regex: Option<Regex>, parts: Vec<Part>, needs_time: bool, needs_metadata: bool }

impl Rules {
    pub fn new(flags: u32, search: &str, replace: &str, dialect: Dialect) -> Rules {
        let (search, on) = (names::normalize(&wide(search)), |f| flags & f != 0);
        let parts = names::parse_parts(&names::normalize(&wide(replace)), on(ENUMERATE), on(RANDOMIZE));
        let mut rules = Rules { flags, regex: None, needs_time: false, needs_metadata: false, search, parts };
        if on(REGEX) { rules.regex = Regex::new(&rules.search, dialect, !on(CASE_SENSITIVE)); }
        let texts = || rules.parts.iter().filter_map(|p| if let Part::Text(t) = p { Some(t) } else { None });
        (rules.needs_time, rules.needs_metadata) = (texts().any(|t| names::uses_time(t)), texts().any(|t| metadata::uses_tokens(t, rules.source())));
        rules
    }

    /// False while the user is still writing an expression: nothing is renamed then.
    pub fn is_valid(&self) -> bool { self.flags & REGEX == 0 || self.search.is_empty() || self.regex.is_some() }
    fn source(&self) -> Source { if self.flags & METADATA_XMP != 0 { Source::Xmp } else { Source::Exif } }
    fn case(&self) -> Option<Case> {
        [(UPPERCASE, Case::Upper), (LOWERCASE, Case::Lower), (TITLE_CASE, Case::Title), (CAPITALIZED, Case::Capitalized), (SENTENCE_CASE, Case::Sentence)].into_iter().find(|c| self.flags & c.0 != 0).map(|c| c.1)
    }
    fn scope(&self) -> Scope { if self.flags & NAME_ONLY != 0 { Scope::Name } else if self.flags & EXTENSION_ONLY != 0 { Scope::Extension } else { Scope::Whole } }

    fn find(&self, text: &[u16], from: usize) -> Option<usize> {
        let same = |a: u16, b: u16| a == b || self.flags & CASE_SENSITIVE == 0 && regex::lower(a) == regex::lower(b);
        (from..(text.len() + 1).saturating_sub(self.search.len())).find(|&i| self.search.iter().zip(&text[i..]).all(|(&a, &b)| same(a, b)))
    }

    /// `text` with what was searched replaced. `replacement` runs only if it is there.
    fn replace(&self, text: &[u16], replacement: impl FnOnce() -> Vec<u16>) -> std::result::Result<Vec<u16>, regex::TooComplex> {
        let first_only = self.flags & MATCH_ALL == 0;
        if let Some(regex) = &self.regex {
            return if regex.is_match(text)? { regex.replace(text, &names::escape_groups(&replacement()), first_only) } else { Ok(text.to_vec()) };
        }
        let (mut text, Some(mut at)) = (text.to_vec(), self.find(text, 0)) else { return Ok(text.to_vec()) };
        let new = replacement();
        loop {
            text.splice(at..at + self.search.len(), new.iter().copied());
            match self.find(&text, at + new.len()) { Some(next) if !first_only => at = next, _ => return Ok(text) }
        }
    }

    fn replacement(&self, index: u32, time: Option<&SYSTEMTIME>, metadata: Option<&Patterns>, parent: &[u16]) -> Vec<u16> {
        self.parts.iter().flat_map(|part| {
            let mut text = part.print(index);
            if let Part::Text(_) = part {
                if let Some(t) = time.and_then(|t| names::expand_time(&text, t, None)) { text = t; }
                if let Some(t) = metadata.and_then(|m| metadata::expand(&text, m)) { text = t; }
                // Last, so that nothing in the name of the folder is taken for another of these.
                text = names::expand_parent(&text, parent, self.regex.is_some());
            }
            text
        }).collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Status { #[default] Init, ShouldRename, NameTooLong, InvalidChar, Unavailable }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Filter { #[default] None, Selected, FlagsApplicable, ShouldRename }

#[derive(Clone, Debug)]
pub struct Item {
    pub path: PathBuf,
    /// In UTF-16, as Windows has it: it may not be valid Unicode.
    pub name: Vec<u16>,
    pub is_folder: bool,
    pub can_rename: bool,
    /// 0 for what the user selected, more for what is inside it. The contents follow their folder.
    pub depth: u32,
    pub selected: bool,
    pub new_name: Option<Vec<u16>>,
    pub status: Status,
    time: Option<(u32, SYSTEMTIME)>,
    /// Failures are kept too, not to open the file at every keystroke.
    metadata: Option<(Source, Patterns)>,
}

impl Item {
    pub fn new(path: PathBuf, is_folder: bool, depth: u32) -> Item {
        let name = path.file_name().unwrap_or(path.as_os_str()).encode_wide().collect();
        Item { path, name, is_folder, depth, can_rename: true, selected: true, new_name: None, status: Status::Init, time: None, metadata: None }
    }

    fn is_excluded(&self, flags: u32) -> bool {
        let excluded = if self.is_folder { EXCLUDE_FOLDERS } else { EXCLUDE_FILES } | if self.depth > 0 { EXCLUDE_SUBFOLDERS } else { 0 };
        flags & excluded != 0
    }

    pub fn should_rename(&self, flags: u32) -> bool {
        self.selected && self.can_rename && !self.is_excluded(flags) && self.status == Status::ShouldRename && self.new_name.as_ref().is_some_and(|n| !n.is_empty() && *n != self.name)
    }

    fn file_time(&mut self, flags: u32) -> Option<SYSTEMTIME> {
        let kind = [MODIFICATION_TIME, ACCESS_TIME].into_iter().find(|f| flags & f != 0).unwrap_or(CREATION_TIME);
        if let Some((_, time)) = self.time.filter(|t| t.0 == kind) { return Some(time); }
        let file = std::fs::metadata(&self.path).ok()?;
        let time = match kind { MODIFICATION_TIME => file.last_write_time(), ACCESS_TIME => file.last_access_time(), _ => file.creation_time() };
        let (mut utc, mut local) = Default::default();
        unsafe {
            FileTimeToSystemTime(&FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 }, &mut utc).ok()?;
            SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        }
        self.time = Some((kind, local));
        Some(local)
    }

    /// Fills `new_name` and `status`; `index` is the next number of the counters.
    fn plan(&mut self, rules: &Rules, index: &mut u32, volume: &mut Volume) {
        (self.new_name, self.status) = (None, Status::Init);
        if !rules.is_valid() || self.is_excluded(rules.flags) || self.is_folder && rules.flags & EXTENSION_ONLY != 0 { return; }
        let scope = if self.is_folder { Scope::Whole } else { rules.scope() };
        let name = self.name.clone();
        let (stem, extension) = name.split_at(names::extension_at(&name));
        let source = match scope { Scope::Whole => &name, Scope::Name => stem, Scope::Extension => extension.get(1..).unwrap_or(&[]) };
        let parent: Vec<u16> = self.path.parent().and_then(Path::file_name).map_or(vec![], |n| n.encode_wide().collect());
        let replaced = if rules.search.is_empty() || source.is_empty() { None } else {
            let mut unavailable = false;
            let result = rules.replace(&names::normalize(source), || {
                let time = if rules.needs_time { self.file_time(rules.flags) } else { None };
                unavailable = rules.needs_time && time.is_none();
                let number = *index;
                *index += 1;
                rules.replacement(number, time.as_ref(), self.metadata(rules), &parent)
            });
            let Ok(new) = result else { return };
            if unavailable { self.status = Status::Unavailable; return; }
            Some(new)
        };
        self.status = Status::ShouldRename;
        let case = rules.case();
        let Some(new) = replaced.or_else(|| case.map(|_| source.to_vec())) else { return };
        let new = match scope {
            Scope::Whole => new,
            Scope::Name => [&new, extension].concat(),
            Scope::Extension if extension.is_empty() => name.clone(),
            Scope::Extension => [stem, &[b'.' as u16], &new].concat(),
        };
        let mut new = names::trim(&new).to_vec();
        if let Some(case) = case { new = names::change_case(&new, case, rules.scope(), self.is_folder); }
        if names::nfc(&new) == names::nfc(&name) { return; }
        let length = self.path.as_os_str().encode_wide().count() - name.len() + new.len();
        self.status = if new.iter().any(|&c| wide(r#"<>:"\/|?*"#).contains(&c)) { Status::InvalidChar }
            else if length > if self.is_folder { 247 } else { 260 } { Status::NameTooLong }
            else { match volume.max_name(&self.path) { None => { self.status = Status::Unavailable; return } Some(max) if new.len() > max => Status::NameTooLong, _ => Status::ShouldRename } };
        self.new_name = Some(new);
    }

    fn metadata(&mut self, rules: &Rules) -> Option<&Patterns> {
        if !rules.needs_metadata || self.is_folder || !metadata::supports(&self.path) { return None; }
        let source = rules.source();
        if self.metadata.as_ref().is_none_or(|m| m.0 != source) { self.metadata = Some((source, metadata::read(&self.path, source).unwrap_or_default())); }
        self.metadata.as_ref().map(|m| &m.1)
    }
}

/// How long names can be in the last folder asked about.
#[derive(Default)]
struct Volume { folder: PathBuf, max: Option<usize> }

impl Volume {
    fn max_name(&mut self, path: &Path) -> Option<usize> {
        let folder = path.parent()?;
        if self.folder != folder { *self = Volume { folder: folder.to_path_buf(), max: volume_max(folder) }; }
        self.max
    }
}

fn volume_max(folder: &Path) -> Option<usize> {
    let (mut root, mut max) = ([0; names::MAX_PATH], 0);
    unsafe {
        GetVolumePathNameW(&HSTRING::from(folder), &mut root).ok()?;
        GetVolumeInformationW(PCWSTR(root.as_ptr()), None, None, Some(&mut max), None, None).ok()?;
    }
    Some(max as usize)
}

/// Computes the new names. False if `cancel` stopped it. `progress` gets how many are done.
pub fn preview(items: &mut [Item], rules: &Rules, cancel: &AtomicBool, mut progress: impl FnMut(usize)) -> bool {
    let (mut index, mut volume) = (0, Volume::default());
    for (i, item) in items.iter_mut().enumerate() {
        if cancel.load(Relaxed) { return false; }
        item.plan(rules, &mut index, &mut volume);
        progress(i + 1);
    }
    true
}

/// The items a list with this filter shows: also the folders with something visible inside.
pub fn visible(items: &[Item], filter: Filter, rules: &Rules) -> Vec<bool> {
    let (mut out, mut last_depth) = (vec![false; items.len()], 0);
    for (item, out) in items.iter().zip(&mut out).rev() {
        *out = match filter {
            Filter::None => true,
            Filter::Selected => item.selected,
            Filter::FlagsApplicable => !item.is_excluded(rules.flags),
            Filter::ShouldRename => rules.search.is_empty() || item.should_rename(rules.flags),
        } || last_depth == item.depth + 1;
        if *out { last_depth = item.depth; }
    }
    out
}

/// The shell items of some paths; those that do not exist are left out.
pub fn shell_items(paths: &[PathBuf]) -> Vec<IShellItem> {
    paths.iter().filter_map(|p| unsafe { SHCreateItemFromParsingName(&HSTRING::from(p.as_path()), None) }.ok()).collect()
}

/// The selection, in the order of Explorer, and all that its folders have inside.
/// `None` if `cancel` stopped it. `progress` gets how many there are so far.
pub fn collect(mut selection: Vec<IShellItem>, cancel: &AtomicBool, mut progress: impl FnMut(usize)) -> Option<Vec<Item>> {
    selection.sort_by(|a, b| unsafe { a.Compare(b, SICHINT_DISPLAY.0 as u32) }.unwrap_or(0).cmp(&0));
    let (mut out, mut pending) = (vec![], selection.into_iter().rev().map(|i| (i, 0)).collect::<Vec<_>>());
    while let Some((shell, depth)) = pending.pop() {
        if cancel.load(Relaxed) { return None; }
        let Ok(item) = item_of(&shell, depth) else { continue }; // things without a path, like devices
        // Junctions could go round in circles
        if item.is_folder && depth < names::MAX_PATH as u32 / 2 {
            let inside = pending.len();
            if let Ok(list) = unsafe { shell.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) } {
                loop {
                    let mut next = [None];
                    if cancel.load(Relaxed) || unsafe { list.Next(&mut next, None) }.is_err() { break; }
                    let [Some(next)] = next else { break };
                    pending.push((next, depth + 1));
                }
            }
            pending[inside..].reverse();
        }
        out.push(item);
        progress(out.len());
    }
    Some(out)
}

fn item_of(shell: &IShellItem, depth: u32) -> Result<Item> {
    unsafe {
        let name = shell.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = std::ffi::OsString::from_wide(name.as_wide());
        CoTaskMemFree(Some(name.0 as _));
        let is = shell.GetAttributes(SFGAO_STREAM | SFGAO_FOLDER | SFGAO_CANRENAME)?;
        // Zip files are both folders and streams
        Ok(Item { can_rename: is.contains(SFGAO_CANRENAME), ..Item::new(path.into(), is.contains(SFGAO_FOLDER) && !is.contains(SFGAO_STREAM), depth) })
    }
}

/// The name an item got: with a collision the shell chooses another one, and on an error there is none.
#[implement(IFileOperationProgressSink)]
struct Given(Arc<OnceLock<std::ffi::OsString>>);
#[rustfmt::skip]
impl IFileOperationProgressSink_Impl for Given_Impl {
    fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, done: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        if let (true, Some(new)) = (done.is_ok(), new.as_ref()) {
            unsafe {
                let name = new.GetDisplayName(SIGDN_FILESYSPATH)?;
                if let Some(name) = Path::new(&std::ffi::OsString::from_wide(name.as_wide())).file_name() { _ = self.0.set(name.into()); }
                CoTaskMemFree(Some(name.0 as _));
            }
        }
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> { Ok(()) }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> { Ok(()) }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreDeleteItem(&self, _: u32, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> { Ok(()) }
    fn ResetTimer(&self) -> Result<()> { Ok(()) }
    fn PauseTimer(&self) -> Result<()> { Ok(()) }
    fn ResumeTimer(&self) -> Result<()> { Ok(()) }
}

/// Renames what the last preview says, contents before their folders, as one operation that
/// Ctrl+Z in Explorer undoes. The shell shows its own progress, conflicts and elevation over
/// `owner`; `silent` shows nothing and leaves no undo. Needs a single-threaded apartment.
/// Afterwards the items have their new paths. Answers how many it was asked to rename.
pub fn apply(items: &mut [Item], rules: &Rules, owner: Option<HWND>, silent: bool) -> Result<usize> {
    if !rules.is_valid() { return Ok(0); }
    let mut order: Vec<usize> = (0..items.len()).filter(|&i| items[i].should_rename(rules.flags)).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(items[i].depth));
    let given: Vec<Arc<OnceLock<std::ffi::OsString>>> = items.iter().map(|_| Arc::default()).collect();
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        operation.SetOperationFlags(if silent { FOF_NO_UI | FOF_RENAMEONCOLLISION } else { FOF_ALLOWUNDO | FOF_RENAMEONCOLLISION | FOFX_ADDUNDORECORD | FOFX_SHOWELEVATIONPROMPT })?;
        if let Some(owner) = owner { operation.SetOwnerWindow(owner)?; }
        order.retain(|&i| {
            let item = &items[i];
            let shell = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(item.path.as_path()), None);
            let sink: IFileOperationProgressSink = Given(given[i].clone()).into();
            shell.and_then(|s| operation.RenameItem(&s, &HSTRING::from_wide(item.new_name.as_deref().unwrap_or_default()), &sink)).is_ok()
        });
        if !order.is_empty() { _ = operation.PerformOperations(); } // the shell has told the user
    }
    // Folders first now, so that their contents are looked for where they are
    for &i in order.iter().rev() {
        items[i].new_name = None;
        // What was not renamed keeps its path: something else may have the name it asked for.
        let Some(new) = given[i].get() else { continue };
        let (old, path) = (items[i].path.clone(), items[i].path.with_file_name(new));
        let end = items[i + 1..].iter().position(|n| n.depth <= items[i].depth).map_or(items.len(), |n| i + 1 + n);
        for item in &mut items[i + 1..end] { if let Ok(rest) = item.path.strip_prefix(&old) { item.path = path.join(rest); } }
        items[i] = Item { selected: items[i].selected, can_rename: items[i].can_rename, ..Item::new(path, items[i].is_folder, items[i].depth) };
    }
    Ok(order.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

    fn planned(flags: u32, search: &str, replace: &str, names: &[(&str, bool, u32)]) -> Vec<(Option<String>, Status)> {
        // The folder is real so that the volume can say how long names may be
        let root = std::env::temp_dir();
        let mut items: Vec<_> = names.iter().map(|&(n, folder, depth)| Item::new(root.join(n), folder, depth)).collect();
        assert!(preview(&mut items, &Rules::new(flags, search, replace, Dialect::Std), &AtomicBool::new(false), |_| ()));
        items.into_iter().map(|i| (i.new_name.map(|n| String::from_utf16(&n).unwrap()), i.status)).collect()
    }
    fn renamed(flags: u32, search: &str, replace: &str, name: &str) -> Option<String> { planned(flags, search, replace, &[(name, false, 0)]).remove(0).0 }

    #[test]
    fn plans_names() {
        for (flags, search, replace, name, expected) in [
            (0, "foo", "bar", "foo foo.txt", Some("bar foo.txt")), (MATCH_ALL, "foo", "bar", "Foo foo.foo", Some("bar bar.bar")),
            (CASE_SENSITIVE | MATCH_ALL, "foo", "bar", "Foo foo.txt", Some("Foo bar.txt")), (NAME_ONLY, "txt", "x", "txt.txt", Some("x.txt")),
            (EXTENSION_ONLY, "txt", "md", "txt.txt", Some("txt.md")), (EXTENSION_ONLY, "a", "b", "a", None),
            (REGEX, "(\\d+)-(\\d+)", "$2-$1", "10-20.txt", Some("20-10.txt")), (REGEX, "(", "x", "(.txt", None),
            (0, "a", " b . ", "a", Some("b")), (UPPERCASE | NAME_ONLY, "", "", "abc.txt", Some("ABC.txt")),
            (0, "missing", "x", "abc.txt", None), (0, "", "x", "abc.txt", None), (0, "a b", "c", "a\u{a0}b", Some("c")),
            (MATCH_ALL | ENUMERATE, "a", "${start=1}", "aaa", Some("111")),
        ] {
            assert_eq!(renamed(flags, search, replace, name).as_deref(), expected, "{flags:x} {search} {replace} {name}");
        }
        assert_eq!(planned(0, "a", "?", &[("a.txt", false, 0)])[0].1, Status::InvalidChar);
        assert_eq!(planned(0, "a", &"b".repeat(256), &[("a", false, 0)])[0].1, Status::NameTooLong);
    }

    #[test]
    fn the_folder_gives_its_name() {
        let renamed = |flags, search: &str, replace: &str| {
            let root = std::env::temp_dir().join("a $1 $YYYY");
            let mut item = Item::new(root.join("b.txt"), false, 0);
            let rules = Rules::new(flags, search, replace, Dialect::Std);
            // It does not exist, so the volume is not asked how long names can be.
            let mut volume = Volume { folder: root, max: Some(255) };
            item.plan(&rules, &mut 0, &mut volume);
            item.new_name.map(|n| String::from_utf16(&n).unwrap())
        };
        assert_eq!(renamed(0, "b", "$PARENT_FOLDER_NAME-b").as_deref(), Some("a $1 $YYYY-b.txt"));
        assert_eq!(renamed(REGEX, "(b)", "$1 $PARENT_FOLDER_NAME").as_deref(), Some("b a $1 $YYYY.txt"));
        assert_eq!(renamed(REGEX, "b", "$$PARENT_FOLDER_NAME").as_deref(), Some("$PARENT_FOLDER_NAME.txt"));
    }

    #[test]
    fn counts_only_what_matches_and_excludes() {
        let items = [("x1", false, 0), ("other", false, 0), ("x-folder", true, 0), ("x2", false, 1)];
        let names = |flags| planned(flags | ENUMERATE, "x", "n${}", &items).into_iter().map(|p| p.0).collect::<Vec<_>>();
        let some = |s: &str| Some(s.to_string());
        assert_eq!(names(0), [some("n01"), None, some("n1-folder"), some("n22")]);
        assert_eq!(names(EXCLUDE_FOLDERS), [some("n01"), None, None, some("n12")]);
        assert_eq!(names(EXCLUDE_FILES | EXCLUDE_SUBFOLDERS), [None, None, some("n0-folder"), None]);
    }

    #[test]
    fn filters_keep_the_folders_above() {
        let mut items = vec![Item::new("a".into(), true, 0), Item::new("a\\b".into(), true, 1), Item::new("a\\b\\c".into(), false, 2), Item::new("d".into(), false, 0)];
        (items[0].selected, items[1].selected, items[3].selected) = (false, false, false);
        let rules = Rules::new(0, "", "", Dialect::Std);
        assert_eq!(visible(&items, Filter::Selected, &rules), [true, true, true, false]);
        assert_eq!(visible(&items, Filter::None, &rules), [true; 4]);
    }

    #[test]
    fn renames_temporary_files() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().unwrap();
        let root = std::env::temp_dir().join(format!("toysrust-rename-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("old dir")).unwrap();
        for file in ["old dir\\old.txt", "old.txt", "keep.md"] { std::fs::write(root.join(file), file).unwrap(); }
        let cancel = AtomicBool::new(false);
        let mut items = collect(shell_items(&[root.join("old.txt"), root.join("old dir"), root.join("keep.md")]), &cancel, |_| ()).unwrap();
        assert_eq!(items.len(), 4);
        let rules = Rules::new(0, "old", "new", Dialect::Std);
        preview(&mut items, &rules, &cancel, |_| ());
        assert_eq!(apply(&mut items, &rules, None, true).unwrap(), 3);
        for (file, content) in [("new dir\\new.txt", "old dir\\old.txt"), ("new.txt", "old.txt"), ("keep.md", "keep.md")] {
            assert_eq!(std::fs::read_to_string(root.join(file)).unwrap(), content);
        }
        assert!(items.iter().all(|i| i.path.exists()), "items follow their files");

        // The name is taken by a file that was not asked for: ours gets another, and is still ours.
        std::fs::write(root.join("mine.md"), "mine").unwrap();
        let mut taken = collect(shell_items(&[root.join("mine.md")]), &cancel, |_| ()).unwrap();
        let rules = Rules::new(0, "mine", "keep", Dialect::Std);
        preview(&mut taken, &rules, &cancel, |_| ());
        apply(&mut taken, &rules, None, true).unwrap();
        assert_ne!(taken[0].path, root.join("keep.md"));
        assert_eq!((std::fs::read_to_string(&taken[0].path).unwrap(), std::fs::read_to_string(root.join("keep.md")).unwrap()), ("mine".into(), "keep.md".into()));

        // A file in use is not renamed, and the item does not move to the one that has the name.
        let path = taken[0].path.clone();
        let held = std::os::windows::fs::OpenOptionsExt::share_mode(std::fs::File::options().read(true), 1).open(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let rules = Rules::new(0, &name, "new.txt", Dialect::Std);
        preview(&mut taken, &rules, &cancel, |_| ());
        apply(&mut taken, &rules, None, true).unwrap();
        assert_eq!(taken[0].path, path);
        drop(held);
        cancel.store(true, Relaxed);
        assert!(collect(shell_items(std::slice::from_ref(&root)), &cancel, |_| ()).is_none() && !preview(&mut items, &rules, &cancel, |_| ()));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
