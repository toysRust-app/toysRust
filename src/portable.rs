//! Portable mode: the settings, log, downloads and copies in a folder beside the program, to carry it all on a
//! drive. Also read by the Explorer DLL, which lives beside the program too.
use std::{fs, io, path::{Path, PathBuf}};

const FOLDER: &str = "ToysRust-data";
const SETTINGS: &str = "Settings";
/// While this file is in the folder the computer's settings are used, and nothing of the folder is lost.
const OFF: &str = "off";

/// The folder that `program` uses, if it is portable.
pub fn of(program: &Path) -> Option<PathBuf> {
    let folder = program.with_file_name(FOLDER);
    (folder.is_dir() && !folder.join(OFF).exists()).then_some(folder)
}

/// Where the settings are inside that folder.
pub fn settings(folder: &Path) -> PathBuf {
    folder.join(SETTINGS)
}

/// What is not worth carrying: logs, downloads and what the web view keeps.
fn skipped(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "updates" || name == "ebwebview" || name.ends_with("logs")
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let (entry, name) = entry.map(|e| (e.path(), e.file_name()))?;
        let kind = fs::symlink_metadata(&entry)?.file_type();
        if kind.is_dir() && !skipped(&name.to_string_lossy()) {
            copy(&entry, &to.join(name))?;
        } else if kind.is_file() {
            fs::copy(&entry, to.join(name))?;
        }
    }
    Ok(())
}

/// Turns it on for `program`, with a copy of the settings in `root` and of Command Palette's in `palette`. The settings
/// already in the folder, from another time, are used as they are.
pub fn turn_on(program: &Path, root: &Path, palette: &Path) -> io::Result<()> {
    let folder = program.with_file_name(FOLDER);
    let part = folder.join("Settings.part");
    fs::create_dir_all(&folder)?;
    // Not on until everything is there.
    fs::write(folder.join(OFF), "")?;
    if !settings(&folder).is_dir() {
        if part.exists() {
            fs::remove_dir_all(&part)?;
        }
        fs::create_dir_all(&part)?;
        if root.is_dir() {
            copy(root, &part)?;
        }
        if palette.is_dir() {
            copy(palette, &part.join(PALETTE))?;
        }
        fs::rename(&part, settings(&folder))?;
    }
    fs::remove_file(folder.join(OFF))
}

/// Command Palette's folder inside the settings.
pub const PALETTE: &str = "Microsoft.CmdPal";

pub fn turn_off(folder: &Path) -> io::Result<()> {
    fs::write(folder.join(OFF), "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_settings_along_and_leaves_them_when_turned_off() {
        let dir = std::env::temp_dir().join(format!("toysrust-portable-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (program, root, palette) = (dir.join("usb").join("toysrust.exe"), dir.join("root"), dir.join("palette"));
        for (path, text) in [(root.join("settings.json"), "1"), (root.join("Peek").join("settings.json"), "2"), (root.join("RunnerLogs").join("a.txt"), "x"), (palette.join("settings.json"), "3")] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        assert_eq!(of(&program), None);
        // One that was cut short is made again.
        fs::create_dir_all(dir.join("usb").join(FOLDER).join("Settings.part").join("half")).unwrap();
        turn_on(&program, &root, &palette).unwrap();
        let folder = of(&program).unwrap();
        let mine = settings(&folder);
        let text = |p: &str| fs::read_to_string(mine.join(p)).ok();
        assert_eq!((text("settings.json").as_deref(), text("Peek/settings.json").as_deref(), text("Microsoft.CmdPal/settings.json").as_deref()), (Some("1"), Some("2"), Some("3")));
        assert!(!mine.join("RunnerLogs").exists() && !mine.join("half").exists());
        fs::write(mine.join("settings.json"), "mine").unwrap();
        turn_off(&folder).unwrap();
        assert_eq!(of(&program), None);
        turn_on(&program, &root, &palette).unwrap();
        assert_eq!((of(&program).is_some(), text("settings.json").as_deref()), (true, Some("mine")));
        fs::remove_dir_all(dir).unwrap();
    }
}
