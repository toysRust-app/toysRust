//! "Backup & restore" of PowerToys' General page, with its files: `settings_<filetime>.ptb`, a zip of
//! the settings that are worth keeping (`backup_restore_settings.json`).
use crate::settings::Store;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, fs, path::{Path, PathBuf}};
use windows::{Win32::{System::{Com::CoTaskMemFree, Registry::*}, UI::Shell::*}, core::{PCWSTR, w}};

/// Where PowerToys remembers the folder of its backups.
pub const KEY: PCWSTR = w!("Software\\Microsoft\\PowerToys");
pub const VALUE: PCWSTR = w!("SettingsBackupAndRestoreDir");

/// Settings by their path inside the settings folder, with backslashes.
pub type Files = BTreeMap<String, String>;

#[derive(Debug, PartialEq)]
pub enum Done {
    /// Something was written.
    Yes,
    /// Everything is already the same.
    Nothing,
    /// There are no settings, or no backup.
    Missing,
}

/// Replaced when restoring instead of merged, as their lists do not merge well.
const OVERWRITE: [&str; 2] = ["Keyboard Manager\\default.json", "Keyboard Manager\\editorSettings.json"];
const OTHERS: [&str; 4] = ["FancyZones\\custom-layouts.json", "FancyZones\\layout-hotkeys.json", "FancyZones\\layout-templates.json", "Workspaces\\workspaces.json"];
const LIMIT: usize = 16 << 20;

/// Nothing that could leave the folder, whatever a backup says. Windows drops trailing dots and spaces.
fn safe(path: &str) -> bool {
    !path.contains([':', '/']) && path.split('\\').all(|p| !p.is_empty() && !p.ends_with(['.', ' ']) && !p.chars().any(char::is_control))
}

fn included(path: &str) -> bool {
    safe(path) && path != "log_settings.json" && path != "oobe_settings.json" && (path.ends_with("settings.json") || OVERWRITE.contains(&path) || OTHERS.contains(&path))
}

/// The form a file has inside a backup: top properties in order, without the ignored ones.
fn export(path: &str, text: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("{path}: {e}"))?;
    let Value::Object(map) = v else { return Ok(format!("{v:#}")) };
    let mut entries: Vec<_> = map.into_iter().filter(|(k, _)| !(path == "settings.json" && k == "powertoys_version")).collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(format!("{:#}", Value::Object(entries.into_iter().collect::<Map<_, _>>())))
}

fn current(root: &Path) -> Result<Files, String> {
    fn walk(root: &Path, dir: &Path, out: &mut Files) -> Result<(), String> {
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if let Some(name) = path.strip_prefix(root).ok().map(|p| p.to_string_lossy().replace('/', "\\")).filter(|n| included(n)) {
                let text = fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))?;
                let text = export(&name, &text)?;
                out.insert(name, text);
            }
        }
        Ok(())
    }
    let mut out = Files::new();
    walk(root, root, &mut out)?;
    Ok(out)
}

/// The backups in `dir` with the time in their name, oldest first.
fn backups(dir: &Path) -> Vec<(u64, PathBuf)> {
    let mut all: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| {
        let name = e.file_name().into_string().ok()?;
        let time = name.strip_prefix("settings_")?.strip_suffix(".ptb")?.parse().ok()?;
        Some((time, e.path()))
    }).collect();
    all.sort();
    all
}

fn latest(dir: &Path) -> Result<Option<Files>, String> {
    let Some((_, path)) = backups(dir).pop() else { return Ok(None) };
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let entries = unzip(&bytes).ok_or("damaged backup file")?;
    let mut files = Files::new();
    for (name, data) in entries {
        let name = name.replace('/', "\\");
        if included(&name) {
            files.insert(name, String::from_utf8_lossy(&data).into_owned());
        }
    }
    Ok(Some(files))
}

/// Windows' file time: tenths of a microsecond since 1601.
fn filetime(unix: i64) -> u64 {
    (unix as u64 + 11_644_473_600) * 10_000_000
}

/// Marks in the manifest a copy made on its own: only those are ever deleted to make room.
const AUTOMATIC: &str = "ToysRustAutomatic";
/// How many of those can be kept.
pub const KEEP: [u64; 3] = [5, 10, 20];

#[derive(Clone, Copy, PartialEq)]
pub enum By {
    Hand,
    /// Before something replaces the settings: nothing is deleted.
    Safety,
    /// On its own, keeping this many such copies.
    Itself(usize),
}

pub fn back_up(root: &Path, dir: &Path, now: i64, computer: &str) -> Result<Done, String> {
    back_up_as(root, dir, now, computer, By::Hand)
}

fn manifest(now: i64, computer: &str, updated: &[String], unchanged: &[String], by: By) -> String {
    let date = crate::logic::format_iso(now).replace('T', " ").replace("+00:00", "Z");
    let mut manifest = json!({"CreateDateTime": date, "Version": env!("CARGO_PKG_VERSION"), "UpdatedFiles": updated, "BackupSource": computer, "UnchangedFiles": unchanged});
    if matches!(by, By::Itself(_)) {
        manifest[AUTOMATIC] = json!(true);
    }
    manifest.to_string()
}

/// Under another name until it is whole.
fn save_zip(path: &Path, files: &Files, manifest: &str) -> Result<(), String> {
    let entries: Vec<(&str, &[u8])> = files.iter().map(|(n, t)| (n.as_str(), t.as_bytes())).chain([("manifest.json", manifest.as_bytes())]).collect();
    let part = path.with_extension("part");
    fs::write(&part, zip(&entries)).and_then(|_| fs::rename(&part, path)).map_err(|e| e.to_string())
}

/// Compared by whole folder names, as Windows does: without regard to case.
fn lower(path: &Path) -> PathBuf {
    path.to_string_lossy().to_lowercase().into()
}

pub fn back_up_as(root: &Path, dir: &Path, now: i64, computer: &str, by: By) -> Result<Done, String> {
    if lower(dir).starts_with(lower(root)) || !dir.is_absolute() {
        return Err("the backup folder cannot be inside the settings folder".into());
    }
    let files = current(root)?;
    if files.is_empty() {
        return Ok(Done::Missing);
    }
    // One that cannot be read must not keep a good one from being made.
    let last = latest(dir).ok().flatten().unwrap_or_default();
    let (mut updated, mut unchanged) = (vec![], vec![]);
    for (name, text) in &files {
        let same = last.get(name).is_some_and(|old| export(name, old).is_ok_and(|old| old == *text));
        if same { &mut unchanged } else { &mut updated }.push(format!("\\{name}"));
    }
    if updated.is_empty() {
        return Ok(Done::Nothing);
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // PowerToys' own rule, for a copy asked for: keeps at least ten; older than sixty days go.
    let old = backups(dir);
    if by == By::Hand && old.len() > 10 {
        old.iter().filter(|(t, _)| *t < filetime(now - 60 * 86400)).for_each(|(_, p)| drop(fs::remove_file(p)));
    }
    // Two in the same second must not be one.
    let name = |t: u64| dir.join(format!("settings_{t}.ptb"));
    let mut time = filetime(now);
    while name(time).exists() {
        time += 1;
    }
    save_zip(&name(time), &files, &manifest(now, computer, &updated, &unchanged, by))?;
    if let By::Itself(keep) = by {
        backups(dir).iter().rev().filter(|(_, p)| automatic(p)).skip(keep).for_each(|(_, p)| crate::app::log_err("delete an old copy", fs::remove_file(p)));
    }
    Ok(Done::Yes)
}

/// The entries of a zip no bigger than a copy of the settings can be.
fn entries(path: &Path) -> Option<Vec<(String, Vec<u8>)>> {
    let meta = fs::symlink_metadata(path).ok()?;
    (meta.is_file() && meta.len() <= LIMIT as u64).then(|| unzip(&fs::read(path).ok()?))?
}

fn automatic(path: &Path) -> bool {
    let manifest = entries(path).and_then(|e| e.into_iter().find(|e| e.0 == "manifest.json"));
    manifest.and_then(|m| serde_json::from_slice::<Value>(&m.1).ok()).is_some_and(|v| v[AUTOMATIC] == true)
}

/// The copies of a folder with their time in Unix seconds, newest first.
pub fn copies(dir: &Path) -> Vec<(i64, PathBuf)> {
    backups(dir).into_iter().rev().map(|(t, p)| ((t / 10_000_000) as i64 - 11_644_473_600, p)).collect()
}

/// `backup_every` and `backup_keep`: makes a copy if one is due and something changed.
pub fn automatic_run(root: &Path, dir: &Path, own: &Value, now: i64, computer: &str) -> Result<Done, String> {
    let days = match own["backup_every"].as_str() {
        Some("day") => 1,
        Some("week") => 7,
        _ => return Ok(Done::Nothing),
    };
    if copies(dir).iter().find(|c| automatic(&c.1)).is_some_and(|c| now - c.0 < days * 86400) {
        return Ok(Done::Nothing);
    }
    let keep = own["backup_keep"].as_u64().filter(|k| KEEP.contains(k)).unwrap_or(10);
    back_up_as(root, dir, now, computer, By::Itself(keep as usize))
}

/// The settings of a copy or of an exported file, which may come from anywhere: a path that leaves the
/// folder refuses the whole file, and what is not a settings file is left out.
pub fn load(path: &Path) -> Result<Files, String> {
    let mut files = Files::new();
    for (name, data) in entries(path).ok_or("not a copy of settings")? {
        let name = name.replace('/', "\\");
        // A folder of its own in the zip.
        if let Some(folder) = name.strip_suffix('\\') && safe(folder) {
            continue;
        }
        if !safe(&name) {
            return Err(format!("unsafe path: {name}"));
        }
        if included(&name) {
            let text = String::from_utf8(data).map_err(|e| e.to_string())?;
            if !serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).is_ok_and(|v| v.is_object()) {
                return Err(format!("{name}: not settings"));
            }
            files.insert(name.clone(), export(&name, &text)?);
        }
    }
    if files.is_empty() { Err("no settings in it".into()) } else { Ok(files) }
}

/// Puts the files of a copy as they were in it; what it does not have stays.
pub fn replace(root: &Path, files: &Files) -> Result<(), String> {
    for (name, text) in files {
        let path = root.join(name);
        let mut value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        // Copies do not carry it.
        if name == "settings.json" && let Ok(old) = Store::read(&path) && let Some(version) = old.get("powertoys_version") {
            value["powertoys_version"] = version.clone();
        }
        Store::write(&path, &value).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

/// All the settings in one file, to take them to another computer.
pub fn export_to(root: &Path, path: &Path, now: i64, computer: &str) -> Result<Done, String> {
    let files = current(root)?;
    if files.is_empty() {
        return Ok(Done::Missing);
    }
    let all: Vec<_> = files.keys().map(|n| format!("\\{n}")).collect();
    save_zip(path, &files, &manifest(now, computer, &all, &[], By::Hand))?;
    Ok(Done::Yes)
}

/// Where the copies go: where PowerToys remembers it, or in Documents.
pub fn folder() -> PathBuf {
    if let Some(folder) = crate::app::portable() {
        return folder.join("Backups");
    }
    let mut buf = [0u16; 1024];
    let mut size = 2048;
    let found = unsafe { RegGetValueW(HKEY_CURRENT_USER, KEY, VALUE, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)) }.is_ok();
    if found {
        return PathBuf::from(String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]));
    }
    let documents = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None).ok().map(|p| {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            s
        })
    };
    PathBuf::from(documents.unwrap_or_default()).join("PowerToys").join("Backup")
}

/// PowerToys' `JsonMergeHelper`: what the backup has wins; what only the file has stays.
fn merge(old: &Value, new: &Value) -> Value {
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => {
            let mut out = Map::new();
            for (k, v) in a {
                out.insert(k.clone(), match b.get(k).filter(|n| !n.is_null()) {
                    None => v.clone(),
                    Some(n) if (n.is_object() && v.is_object()) || (n.is_array() && v.is_array()) => merge(v, n),
                    Some(n) => n.clone(),
                });
            }
            for (k, v) in b.iter().filter(|(k, _)| !a.contains_key(*k)) {
                out.insert(k.clone(), v.clone());
            }
            Value::Object(out)
        }
        (Value::Array(a), Value::Array(b)) => {
            let mut out: Vec<Value> = vec![];
            for v in a.iter().chain(b) {
                if !out.contains(v) {
                    out.push(v.clone());
                }
            }
            Value::Array(out)
        }
        _ => old.clone(),
    }
}

pub fn restore(root: &Path, dir: &Path) -> Result<Done, String> {
    let Some(files) = latest(dir)?.filter(|f| !f.is_empty()) else { return Ok(Done::Missing) };
    let mut done = Done::Nothing;
    // Everything is read before anything is written.
    let mut writes = vec![];
    for (name, text) in files {
        let wanted = export(&name, &text)?;
        let path = root.join(&name);
        let value: Value = serde_json::from_str(&wanted).map_err(|e| e.to_string())?;
        // A damaged file is what a backup is for.
        let old = Store::read(&path).or_else(|e| if e.kind() == std::io::ErrorKind::Other { Ok(Value::Null) } else { Err(format!("{name}: {e}")) })?;
        let value = match old {
            Value::Null => value,
            old if export(&name, &old.to_string())? == wanted => continue,
            _ if OVERWRITE.contains(&name.as_str()) => value,
            old => merge(&old, &value),
        };
        writes.push((path, value));
    }
    for (path, value) in writes {
        Store::write(&path, &value).map_err(|e| e.to_string())?;
        done = Done::Yes;
    }
    Ok(done)
}

// ---- the zip format ----------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| (0..8).fold(c ^ b as u32, |c, _| (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())))
}

pub(crate) fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut out, mut index) = (vec![], vec![]);
    for (name, data) in entries {
        let name = name.replace('\\', "/");
        let packed = miniz_oxide::deflate::compress_to_vec(data, 6);
        let at = out.len() as u32;
        // Version needed, UTF-8 names, deflate, 1980-01-01, sizes, name length, no extra field.
        let mut head = vec![];
        for v in [20u16, 0x800, 8, 0, 0x21] {
            head.extend(v.to_le_bytes());
        }
        for v in [crc32(data), packed.len() as u32, data.len() as u32] {
            head.extend(v.to_le_bytes());
        }
        head.extend((name.len() as u16).to_le_bytes());
        head.extend([0, 0]);
        out.extend(0x0403_4B50u32.to_le_bytes());
        out.extend(&head);
        out.extend(name.as_bytes());
        out.extend(&packed);
        index.extend(0x0201_4B50u32.to_le_bytes());
        index.extend(20u16.to_le_bytes());
        index.extend(&head);
        // Comment length, disk and attributes.
        index.extend([0; 10]);
        index.extend(at.to_le_bytes());
        index.extend(name.as_bytes());
    }
    let (at, size, count) = (out.len() as u32, index.len() as u32, entries.len() as u16);
    out.extend(index);
    out.extend(0x0605_4B50u32.to_le_bytes());
    out.extend([0; 4]);
    out.extend(count.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend(size.to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0; 2]);
    out
}

/// Stored or deflated entries; None if the file is damaged.
pub(crate) fn unzip(zip: &[u8]) -> Option<Vec<(String, Vec<u8>)>> {
    let number = |at: usize, n: usize| Some(zip.get(at..at.checked_add(n)?)?.iter().rev().fold(0usize, |v, &b| v << 8 | b as usize));
    let end = (0..=zip.len().checked_sub(22)?).rev().find(|&i| number(i, 4) == Some(0x0605_4B50))?;
    let (count, mut at) = (number(end + 10, 2)?, number(end + 16, 4)?);
    let (mut out, mut total) = (vec![], 0);
    for _ in 0..count {
        if number(at, 4)? != 0x0201_4B50 {
            return None;
        }
        let (method, crc, packed, size) = (number(at + 10, 2)?, number(at + 16, 4)?, number(at + 20, 4)?, number(at + 24, 4)?);
        let (name, extra, comment, local) = (number(at + 28, 2)?, number(at + 30, 2)?, number(at + 32, 2)?, number(at + 42, 4)?);
        total += size;
        if total > 4 * LIMIT {
            return None;
        }
        let text = String::from_utf8_lossy(zip.get(at + 46..at + 46 + name)?).into_owned();
        let start = local + 30 + number(local + 26, 2)? + number(local + 28, 2)?;
        let data = zip.get(start..start.checked_add(packed)?)?;
        let data = match method {
            0 => data.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, size.min(LIMIT)).ok()?,
            _ => return None,
        };
        if data.len() != size || crc32(&data) as usize != crc {
            return None;
        }
        out.push((text, data));
        at += 46 + name + extra + comment;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("toysrust-backup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }
    fn put(root: &Path, name: &str, v: Value) {
        Store::write(&root.join(name), &v).unwrap();
    }

    #[test]
    fn backs_up_and_restores() {
        let (root, dir) = (temp("root"), temp("dir"));
        assert_eq!(back_up(&root.join("none"), &dir, 0, "PC").ok(), None);
        put(&root, "settings.json", json!({"powertoys_version": "1", "b": [1, 2], "a": 1}));
        put(&root, "Keyboard Manager\\default.json", json!({"keys": [1]}));
        put(&root, "log_settings.json", json!({}));
        put(&root, "Other\\data.json", json!({}));
        assert_eq!(restore(&root, &dir), Ok(Done::Missing));
        assert_eq!(back_up(&root, &dir, 1_700_000_000, "PC"), Ok(Done::Yes));
        assert_eq!(back_up(&root, &dir, 1_700_000_100, "PC"), Ok(Done::Nothing));
        let files = latest(&dir).unwrap().unwrap();
        assert_eq!(files.keys().collect::<Vec<_>>(), ["Keyboard Manager\\default.json", "settings.json"]);
        assert_eq!(files["settings.json"], "{\n  \"a\": 1,\n  \"b\": [\n    1,\n    2\n  ]\n}");
        assert_eq!(restore(&root, &dir), Ok(Done::Nothing));

        put(&root, "settings.json", json!({"a": 5, "b": [3], "new": true}));
        put(&root, "Keyboard Manager\\default.json", json!({"keys": [2], "more": 1}));
        assert_eq!(restore(&root, &dir), Ok(Done::Yes));
        assert_eq!(Store::read(&root.join("settings.json")).unwrap(), json!({"a": 1, "b": [3, 1, 2], "new": true}));
        assert_eq!(Store::read(&root.join("Keyboard Manager\\default.json")).unwrap(), json!({"keys": [1]}));
        assert!(back_up(&root, &root.join("inside"), 0, "PC").is_err());
        // Damaged settings are replaced, and a damaged backup does not prevent the next one.
        fs::write(root.join("settings.json"), "{\"half").unwrap();
        assert_eq!(restore(&root, &dir), Ok(Done::Yes));
        assert_eq!(Store::read(&root.join("settings.json")).unwrap(), json!({"a": 1, "b": [1, 2]}));
        fs::write(dir.join(format!("settings_{}.ptb", filetime(1_700_000_200))), "half").unwrap();
        assert!(restore(&root, &dir).is_err());
        assert_eq!(back_up(&root, &dir, 1_700_000_300, "PC"), Ok(Done::Yes));
        assert!(latest(&dir).unwrap().is_some());
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn zips() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let z = zip(&[("a\\b.json", b"{}{}{}{}{}{}"), ("c", b"")]);
        assert_eq!(unzip(&z).unwrap(), [("a/b.json".to_string(), b"{}{}{}{}{}{}".to_vec()), ("c".to_string(), vec![])]);
        assert_eq!(unzip(&z[..z.len() - 4]), None);
        assert_eq!(unzip(b""), None);
        // Made by .NET's ZipFile, as PowerToys does.
        let theirs = unzip(include_bytes!("../tests/data/backup_dotnet.ptb")).unwrap();
        let names: Vec<_> = theirs.iter().map(|e| e.0.replace('/', "\\")).collect();
        assert!(names.contains(&"FancyZones\\custom-layouts.json".to_string()) && names.len() == 2, "{names:?}");
        assert!(!included("..\\settings.json") && !included("C:\\settings.json"));
    }
}
