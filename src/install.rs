//! The per-user installer, as PowerToys' one: the program and its Explorer DLL in
//! `%LOCALAPPDATA%\Programs\ToysRust`, a Start menu shortcut, an entry in Windows' list of apps and,
//! if wanted, start with Windows. Uninstalling removes all of it and keeps the settings. No administrator, except to
//! remove Mouse Without Borders' service if the user installed it.
use crate::{explorer_ids::HANDLERS, file_explorer::{self, DLL}, lang::res, mwb::service, settings_ui::autostart, shell_menu::{self, Menu}, sys, app::{log_err, tr}};
use std::{ffi::c_void, fs, io, path::{Path, PathBuf}};
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::*, Registry::*, Threading::*},
        UI::{Controls::*, Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

pub const EXE: &str = "toysrust.exe";
const FILES: [&str; 2] = [EXE, DLL];
const LINK: &str = "ToysRust.lnk";

/// Where an installation goes. Anything but `user()` is a test.
pub struct Target {
    pub dir: PathBuf,
    /// The key under HKCU that stands for `Software`.
    pub software: String,
    /// The folder of the Start menu shortcut.
    pub menu: PathBuf,
}

impl Target {
    pub fn user() -> Self {
        let var = |name: &str| PathBuf::from(std::env::var_os(name).unwrap_or_default());
        Self { dir: var("LOCALAPPDATA").join(r"Programs\ToysRust"), software: "Software".into(), menu: var("APPDATA").join(r"Microsoft\Windows\Start Menu\Programs") }
    }
    fn real(&self) -> bool {
        self.software == "Software"
    }
    pub fn exe(&self) -> PathBuf {
        self.dir.join(EXE)
    }
    fn entry(&self) -> String {
        format!(r"{}\Microsoft\Windows\CurrentVersion\Uninstall\ToysRust", self.software)
    }
}

/// Whether the running program is the installed one.
pub fn installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| same(&exe, &Target::user().exe()))
}

fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

fn win(e: Error) -> io::Error {
    io::Error::other(e.to_string())
}

fn old(path: &Path) -> PathBuf {
    path.with_added_extension("old")
}

/// Copies over a file that may be running: Windows lets it be renamed, not written.
pub(crate) fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    let aside = old(to);
    let had = to.exists();
    if had {
        let _ = fs::remove_file(&aside);
        fs::rename(to, &aside)?;
    }
    if let Err(e) = fs::copy(from, to) {
        // The old one stays rather than half of the new one, or none.
        let _ = fs::remove_file(to);
        if had {
            fs::rename(&aside, to)?;
        }
        return Err(e);
    }
    let _ = fs::remove_file(aside);
    Ok(())
}

/// What an update left behind while it was in use.
pub fn clean_old(dir: &Path) {
    FILES.iter().for_each(|f| _ = fs::remove_file(old(&dir.join(f))));
}

/// Puts the program `new` in the place of this one, which is running and goes when the new one starts.
pub fn replace_this(new: &Path) -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    replace_file(new, &exe)?;
    Ok(exe)
}

/// What `replace_this` left behind.
pub fn clean_replaced() {
    let _ = std::env::current_exe().map(|exe| fs::remove_file(old(&exe)));
}

fn set_dword(key: &str, name: &str, value: u32) -> io::Result<()> {
    let (key, name) = (sys::wide(key), sys::wide(name));
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()), REG_DWORD.0, Some(&value as *const u32 as *const c_void), 4) }.ok().map_err(win)
}

fn shortcut(at: &Path, exe: &Path, dir: &Path) -> Result<()> {
    let text = |p: &Path| sys::wide(&p.to_string_lossy());
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(text(exe).as_ptr()))?;
        link.SetWorkingDirectory(PCWSTR(text(dir).as_ptr()))?;
        link.cast::<IPersistFile>()?.Save(PCWSTR(text(at).as_ptr()), true)
    }
}

/// Copies the program `from`, whatever its file is called (a release's is `toysrust-1.2.3-x64.exe`), and
/// records it. `startup` of None leaves that as it is.
pub fn install(from: &Path, target: &Target, startup: Option<bool>) -> io::Result<()> {
    let sources = [from.to_path_buf(), from.with_file_name(DLL)];
    // A program that carries the DLL writes it itself.
    if let Some((missing, _)) = sources.iter().zip(FILES).find(|(f, name)| !f.is_file() && !(*name == DLL && file_explorer::has_embedded())) {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} {}", missing.display(), tr("is missing", "no está"))));
    }
    fs::create_dir_all(&target.dir)?;
    let mut size = 0;
    for (source, name) in sources.iter().zip(FILES) {
        let to = target.dir.join(name);
        if name == DLL && file_explorer::has_embedded() {
            file_explorer::dll_beside(&target.exe())?;
        } else if !same(source, &to) {
            replace_file(source, &to)?;
        }
        size += fs::metadata(&to)?.len();
    }
    let exe = target.exe();
    fs::create_dir_all(&target.menu)?;
    shortcut(&target.menu.join(LINK), &exe, &target.dir).map_err(win)?;

    let key = target.entry();
    let quoted = format!("\"{}\"", exe.display());
    for (name, value) in [
        ("DisplayName", "ToysRust".to_string()),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").into()),
        ("DisplayIcon", exe.display().to_string()),
        ("Publisher", "ToysRust".into()),
        ("InstallLocation", target.dir.display().to_string()),
        ("UninstallString", format!("{quoted} --uninstall")),
        ("QuietUninstallString", format!("{quoted} --uninstall --quiet")),
        ("URLInfoAbout", crate::update::PAGE.into()),
    ] {
        file_explorer::write(&key, name, &value, &mut false)?;
    }
    set_dword(&key, "EstimatedSize", (size / 1024) as u32)?;
    set_dword(&key, "NoModify", 1)?;
    set_dword(&key, "NoRepair", 1)?;
    if let Some(on) = startup {
        autostart::set_at(&target.software, &exe, on)?;
    }
    Ok(())
}

/// A file that cannot be deleted because it runs or is loaded can still be moved out of the way.
fn remove_file(path: &Path, aside: &Path) -> io::Result<Option<PathBuf>> {
    match fs::remove_file(path) {
        Ok(()) => Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let to = aside.join(format!("toysrust-removed-{}-{name}", std::process::id()));
            fs::rename(path, &to)?;
            Ok(Some(to))
        }
    }
}

/// Removes what `install` added, and the registrations the program made from that folder. Returns the
/// files that are still in use, moved to `aside`.
pub fn uninstall(target: &Target, aside: &Path) -> io::Result<Vec<PathBuf>> {
    let exe = target.exe();
    autostart::remove_at(&target.software, &exe)?;
    let changed = file_explorer::sync(&target.software, &target.dir.join(DLL), &[false; HANDLERS.len()])?;
    if target.real() {
        Menu::ALL.into_iter().for_each(|m| log_err("context menu", shell_menu::remove(m)));
        if changed {
            unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
        }
    }
    let mut left = vec![];
    for name in FILES {
        let path = target.dir.join(name);
        left.extend(remove_file(&path, aside)?);
        left.extend(remove_file(&old(&path), aside)?);
    }
    remove_file(&target.menu.join(LINK), aside)?;
    let key = sys::wide(&target.entry());
    for r in [unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) }, unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) }] {
        if r != ERROR_SUCCESS && r != ERROR_FILE_NOT_FOUND {
            return Err(io::Error::from_raw_os_error(r.0 as i32));
        }
    }
    // Only if empty: what somebody else put there stays.
    let _ = fs::remove_dir(&target.dir);
    Ok(left)
}

/// The log and the downloads, which the program writes outside its folder.
fn remove_data() {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("ToysRust");
    let _ = fs::remove_file(dir.join("toysrust.log"));
    let _ = fs::remove_file(dir.join(crate::update::STATE));
    let _ = fs::remove_dir_all(dir.join(crate::update::FOLDER));
    let _ = fs::remove_dir_all(dir.join(crate::run::community::FOLDER));
    let _ = fs::remove_dir(dir);
}

fn image_of(pid: u32) -> Option<PathBuf> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut name = [0u16; 1024];
        let mut len = name.len() as u32;
        let found = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        found.ok().map(|_| PathBuf::from(String::from_utf16_lossy(&name[..len as usize])))
    }
}

/// The program that owns that window.
pub fn program_of(w: HWND) -> Option<PathBuf> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
    image_of(pid)
}

/// Asks the resident program of that folder to leave, then ends the windows of ours that stay.
fn stop(exe: &Path) {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut after = None;
    while let Ok(w) = unsafe { FindWindowExW(None, after, sys::CLASS_HOST, None) } {
        after = Some(w);
        if program_of(w).is_some_and(|p| same(&p, exe)) {
            crate::app::replace(w);
        }
    }
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return };
        let mut process = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut process).is_ok();
        while more {
            let pid = process.th32ProcessID;
            if pid != GetCurrentProcessId() && image_of(pid).is_some_and(|p| same(&p, exe))
                && let Ok(p) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid)
            {
                let _ = TerminateProcess(p, 0);
                WaitForSingleObject(p, 5_000);
                let _ = CloseHandle(p);
            }
            more = Process32NextW(snapshot, &mut process).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
}

/// A question with a button for yes, and a checkbox if `check` has a text. None for no.
fn ask(main: &str, content: &str, yes: &str, check: Option<(&str, bool)>) -> Option<bool> {
    let [title, main, content, yes, cancel, label] = ["ToysRust", main, content, yes, res("Activation_Shortcut_Cancel"), check.map_or("", |c| c.0)].map(sys::wide);
    let buttons = [TASKDIALOG_BUTTON { nButtonID: IDOK.0, pszButtonText: PCWSTR(yes.as_ptr()) }, TASKDIALOG_BUTTON { nButtonID: IDCANCEL.0, pszButtonText: PCWSTR(cancel.as_ptr()) }];
    let mut config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | if check.is_some_and(|c| c.1) { TDF_VERIFICATION_FLAG_CHECKED } else { Default::default() },
        pszWindowTitle: PCWSTR(title.as_ptr()),
        pszMainInstruction: PCWSTR(main.as_ptr()),
        pszContent: PCWSTR(content.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        ..Default::default()
    };
    if check.is_some() {
        config.pszVerificationText = PCWSTR(label.as_ptr());
    }
    let (mut pressed, mut checked) = (0, BOOL(0));
    unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, Some(&mut checked)) }.ok()?;
    (pressed == IDOK.0).then_some(checked.as_bool())
}

/// `--install [--quiet] [--startup | --no-startup]`: the running program. Starts
/// the installed one when done.
pub fn run_install(quiet: bool, startup: Option<bool>, replaced: Option<HWND>) -> io::Result<()> {
    let target = Target::user();
    let exe = std::env::current_exe()?;
    let fresh = !target.exe().is_file();
    let mut startup = startup.or_else(|| fresh.then_some(true));
    if !quiet {
        let label = res("GeneralPage_RunAtStartUp.Header");
        let on = startup.unwrap_or_else(|| autostart::enabled_at(&target.software, &target.exe()));
        let content = target.dir.display().to_string();
        let Some(checked) = ask(tr("Install ToysRust for your user?", "¿Instalar ToysRust para tu usuario?"), &content, tr("Install", "Instalar"), Some((label, on))) else { return Ok(()) };
        startup = Some(checked);
    }
    // The copy that asked for it, if any, and the installed one leave first: only after the question.
    if let Some(old) = replaced {
        crate::app::replace(old);
    }
    stop(&target.exe());
    install(&exe, &target, startup)?;
    let mut command = std::process::Command::new(target.exe());
    if quiet {
        command.arg(crate::app::BACKGROUND);
    }
    command.current_dir(&target.dir).spawn()?;
    Ok(())
}

/// The lock screen service runs as SYSTEM from Program Files: it must not outlive the program, and
/// only an administrator can remove it. Refusing leaves everything installed, to try again.
fn remove_service(installed: bool, elevate: impl FnOnce(&[String]) -> bool) -> io::Result<()> {
    if installed && !elevate(&[service::REMOVE.into()]) {
        return Err(io::Error::other(tr("Administrator rights are needed to remove the lock screen service. Nothing was uninstalled.", "Hacen falta permisos de administrador para quitar el servicio de la pantalla de bloqueo. No se ha desinstalado nada.")));
    }
    Ok(())
}

/// `--uninstall [--quiet]`, as Windows' list of apps calls it.
pub fn run_uninstall(quiet: bool) -> io::Result<()> {
    let target = Target::user();
    if !quiet && ask(tr("Remove ToysRust from this computer?", "¿Quitar ToysRust de este equipo?"), tr("Your settings are kept.", "Los ajustes se conservan."), tr("Uninstall", "Desinstalar"), None).is_none() {
        return Ok(());
    }
    let temp = std::env::temp_dir();
    // Our own folder cannot go while it is the current one.
    std::env::set_current_dir(&temp)?;
    stop(&target.exe());
    // After `stop`, which would end the elevated copy too if we were elevated.
    remove_service(service::installed(), sys::run_as_administrator)?;
    let left = uninstall(&target, &temp)?;
    remove_data();
    if !left.is_empty() {
        delete_later(&left);
    }
    Ok(())
}

/// Deletes files that are in use once this process has ended. The paths travel in variables, so
/// nothing in them is read as a command.
fn delete_later(files: &[PathBuf]) {
    use std::os::windows::process::CommandExt;
    let mut script = "ping -n 4 127.0.0.1 >nul".to_string();
    let mut command = std::process::Command::new("cmd");
    for (i, file) in files.iter().enumerate() {
        command.env(format!("TOYSRUST_OLD{i}"), file);
        script += &format!(" & del /f /q \"%TOYSRUST_OLD{i}%\"");
    }
    command.raw_arg(format!("/d /s /c \"{script}\"")).creation_flags(CREATE_NO_WINDOW.0);
    log_err("delete the old files", command.spawn().map(drop));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(target: &Target, key: &str, name: &str) -> Option<String> {
        file_explorer::read(&format!(r"{}\{key}", target.software), name)
    }

    #[test]
    fn deletes_what_was_in_use_afterwards() {
        let file = std::env::temp_dir().join(format!("toysrust later & %TEMP% {}.tmp", std::process::id()));
        fs::write(&file, "x").unwrap();
        delete_later(std::slice::from_ref(&file));
        let start = std::time::Instant::now();
        while file.exists() && start.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        assert!(!file.exists());
    }

    #[test]
    fn a_failed_copy_leaves_the_old_program() {
        let file = std::env::temp_dir().join(format!("toysrust-replace-{}.tmp", std::process::id()));
        fs::write(&file, "old").unwrap();
        assert!(replace_file(&file.with_extension("missing"), &file).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "old");
        assert!(!old(&file).exists());
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn the_service_is_removed_elevated_only_if_installed() {
        assert!(remove_service(false, |_| panic!("asked for nothing")).is_ok());
        assert!(remove_service(true, |args| args == ["--mwb-service-remove"]).is_ok());
        assert!(remove_service(true, |_| false).is_err());
    }

    #[test]
    fn installs_and_leaves_nothing_behind() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let root = std::env::temp_dir().join(format!("toysrust-install-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        // The name a release's file has.
        let (from, aside) = (root.join(r"from\toysrust-1.2.3-x64.exe"), root.join("aside"));
        let software = format!(r"Software\ToysRustTest\install-{}", std::process::id());
        let target = Target { dir: root.join("app"), software: software.clone(), menu: root.join("menu") };
        fs::create_dir_all(from.parent().unwrap()).unwrap();
        fs::create_dir_all(&aside).unwrap();
        assert!(install(&from, &target, None).is_err(), "nothing to copy");
        fs::write(&from, "program").unwrap();
        fs::write(from.with_file_name(DLL), DLL).unwrap();
        install(&from, &target, Some(true)).unwrap();
        let uninstall_key = r"Microsoft\Windows\CurrentVersion\Uninstall\ToysRust";
        let run = r"Microsoft\Windows\CurrentVersion\Run";
        let quoted = format!("\"{}\"", target.exe().display());
        assert!(target.exe().is_file() && target.dir.join(DLL).is_file() && target.menu.join(LINK).is_file());
        assert_eq!(read(&target, uninstall_key, "UninstallString").unwrap(), format!("{quoted} --uninstall"));
        assert_eq!(read(&target, run, "ToysRust").unwrap(), format!("{quoted} --background"));

        // Again over itself, as an update: the new files arrive and the start with Windows stays.
        fs::write(&from, "newer").unwrap();
        install(&from, &target, None).unwrap();
        assert_eq!(fs::read_to_string(target.exe()).unwrap(), "newer");
        assert!(!old(&target.exe()).exists() && autostart::enabled_at(&software, &target.exe()));

        // Somebody else's file keeps the folder.
        fs::write(target.dir.join("mine.txt"), "x").unwrap();
        assert!(uninstall(&target, &aside).unwrap().is_empty());
        assert!(!target.exe().exists() && !target.dir.join(DLL).exists() && !target.menu.join(LINK).exists() && target.dir.join("mine.txt").exists());
        assert_eq!((read(&target, run, "ToysRust"), read(&target, uninstall_key, "DisplayName")), (None, None));
        fs::remove_file(target.dir.join("mine.txt")).unwrap();
        uninstall(&target, &aside).unwrap();
        assert!(!target.dir.exists());

        let key = sys::wide(&software);
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()));
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()));
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, w!("Software\\ToysRustTest"));
        }
        fs::remove_dir_all(root).unwrap();
    }
}
