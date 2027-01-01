//! The File Locksmith engine: which processes use some files or anything inside some folders,
//! through an open handle or a loaded module. `find` takes a while: run it in a worker thread.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, HMODULE, LUID};
use windows::Win32::Security::{AdjustTokenPrivileges, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupAccountSidW, LookupPrivilegeValueW, SE_DEBUG_NAME, SE_PRIVILEGE_ENABLED, SID_NAME_USE, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_TYPE_DISK, GetFileType};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::ProcessStatus::{EnumProcessModules, GetModuleFileNameExW};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_DUP_HANDLE, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, PROCESS_VM_READ, TerminateProcess};
use windows::core::{PCWSTR, PWSTR, Result};

#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    /// Empty if it cannot be asked.
    pub user: String,
    /// Which of the asked files, or files inside the asked folders, it uses.
    pub files: Vec<PathBuf>,
}

// Not in the Win32 headers: the handles of every process, and the path of one as the kernel names it
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, out: *mut u8, len: u32, needed: *mut u32) -> i32;
    fn NtQueryObject(handle: HANDLE, class: u32, out: *mut u8, len: u32, needed: *mut u32) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct HandleEntry { object: usize, pid: usize, handle: usize, access: u32, backtrace: u16, type_index: u16, attributes: u32, reserved: u32 }

struct Owned(HANDLE);
impl Drop for Owned { fn drop(&mut self) { _ = unsafe { CloseHandle(self.0) }; } }

fn open_process(rights: windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS, pid: u32) -> Option<Owned> { unsafe { OpenProcess(rights, false, pid) }.ok().map(Owned) }

fn handles() -> Vec<HandleEntry> {
    const EXTENDED_HANDLES: u32 = 64;
    const LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    let mut buffer = vec![0u64; 1 << 17];
    loop {
        let (mut needed, bytes) = (0, buffer.len() * 8);
        let status = unsafe { NtQuerySystemInformation(EXTENDED_HANDLES, buffer.as_mut_ptr().cast(), bytes as u32, &mut needed) };
        if status == LENGTH_MISMATCH && bytes < 1 << 29 { buffer.resize(buffer.len() * 2, 0); continue; }
        if status < 0 { return vec![]; }
        // A count, a reserved word and the entries
        let count = (buffer[0] as usize).min((bytes - 16) / size_of::<HandleEntry>());
        return unsafe { std::slice::from_raw_parts(buffer[2..].as_ptr().cast(), count) }.to_vec();
    }
}

/// `\Device\HarddiskVolume3\...`, only for what is on a disk. Can hang on some handles.
fn kernel_name(handle: HANDLE) -> Option<Vec<u16>> {
    const NAME: u32 = 1;
    if unsafe { GetFileType(handle) } != FILE_TYPE_DISK { return None; }
    let mut buffer = vec![0u64; 1 << 13];
    let mut needed = 0;
    if unsafe { NtQueryObject(handle, NAME, buffer.as_mut_ptr().cast(), (buffer.len() * 8) as u32, &mut needed) } < 0 { return None; }
    // A UNICODE_STRING
    let name = unsafe { &*buffer.as_ptr().cast::<windows::Win32::Foundation::UNICODE_STRING>() };
    (!name.Buffer.is_null()).then(|| unsafe { std::slice::from_raw_parts(name.Buffer.0, usize::from(name.Length / 2)) }.to_vec())
}

fn open_for_name(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::options().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(path)
}

fn path_kernel_name(path: &Path) -> Option<Vec<u16>> { kernel_name(HANDLE(open_for_name(path).ok()?.as_raw_handle())) }

/// Asks for names in a thread that is left behind if a handle never answers.
struct NameQuery(Option<Worker>);
type Worker = (mpsc::Sender<usize>, mpsc::Receiver<Option<Vec<u16>>>);

impl NameQuery {
    /// Takes the handle and closes it.
    fn ask(&mut self, handle: HANDLE) -> Option<Vec<u16>> {
        let (ask, answer) = self.0.get_or_insert_with(|| {
            let ((ask, asked), (answered, answer)) = (mpsc::channel::<usize>(), mpsc::channel());
            std::thread::spawn(move || {
                for handle in asked {
                    let handle = Owned(HANDLE(handle as _));
                    if answered.send(kernel_name(handle.0)).is_err() { break; }
                }
            });
            (ask, answer)
        });
        ask.send(handle.0 as usize).ok()?;
        answer.recv_timeout(Duration::from_millis(200)).unwrap_or_else(|_| { self.0 = None; None })
    }
}

/// What was asked for, by its kernel name.
#[derive(Default)]
struct Targets { files: HashMap<Vec<u16>, PathBuf>, folders: Vec<(Vec<u16>, PathBuf)> }

impl Targets {
    fn find(&self, name: &[u16]) -> Option<PathBuf> {
        if let Some(path) = self.files.get(name) { return Some(path.clone()); }
        self.folders.iter().find_map(|(folder, path)| {
            let rest = name.strip_prefix(&folder[..])?;
            let inside = rest.is_empty() || rest[0] == u16::from(b'\\') || folder.last() == Some(&u16::from(b'\\'));
            inside.then(|| { let mut full = path.as_os_str().to_os_string(); full.push(OsString::from_wide(rest)); full.into() })
        })
    }
}

fn process_list() -> Vec<(u32, String)> {
    let mut out = vec![];
    let Ok(snapshot) = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.map(Owned) else { return out };
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) };
    while more.is_ok() {
        let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
        if entry.th32ProcessID != 0 { out.push((entry.th32ProcessID, String::from_utf16_lossy(&entry.szExeFile[..len]))); }
        more = unsafe { Process32NextW(snapshot.0, &mut entry) };
    }
    out
}

fn modules(pid: u32) -> Vec<PathBuf> {
    let Some(process) = open_process(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, pid) else { return vec![] };
    let mut modules = vec![HMODULE::default(); 512];
    loop {
        let (mut needed, size) = (0, (modules.len() * size_of::<HMODULE>()) as u32);
        if unsafe { EnumProcessModules(process.0, modules.as_mut_ptr(), size, &mut needed) }.is_err() { return vec![]; }
        let count = needed as usize / size_of::<HMODULE>();
        let fits = needed <= size;
        modules.resize(count, HMODULE::default());
        if fits { break; }
    }
    let mut name = vec![0; 1 << 15];
    modules.iter().filter_map(|&module| {
        let len = unsafe { GetModuleFileNameExW(Some(process.0), Some(module), &mut name) } as usize;
        (len > 0).then(|| OsString::from_wide(&name[..len]).into())
    }).collect()
}

pub fn user(pid: u32) -> Option<String> {
    let process = open_process(PROCESS_QUERY_LIMITED_INFORMATION, pid)?;
    let mut token = HANDLE::default();
    unsafe {
        OpenProcessToken(process.0, TOKEN_QUERY, &mut token).ok()?;
        let token = Owned(token);
        let mut buffer = [0u64; 32];
        let mut len = 0;
        GetTokenInformation(token.0, TokenUser, Some(buffer.as_mut_ptr().cast()), size_of_val(&buffer) as u32, &mut len).ok()?;
        let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let (mut name, mut domain) = ([0u16; 257], [0u16; 257]);
        let (mut name_len, mut domain_len, mut kind) = (name.len() as u32, domain.len() as u32, SID_NAME_USE::default());
        LookupAccountSidW(PCWSTR::null(), sid, Some(PWSTR(name.as_mut_ptr())), &mut name_len, Some(PWSTR(domain.as_mut_ptr())), &mut domain_len, &mut kind).ok()?;
        Some(String::from_utf16_lossy(&name[..name_len as usize]))
    }
}

/// The processes using any of these paths. Those of other users only show when elevated
/// and after `enable_debug_privilege`.
pub fn find(paths: &[PathBuf]) -> Vec<Process> {
    let mut targets = Targets::default();
    for path in paths {
        let Some(name) = path_kernel_name(path) else { continue };
        if path.is_dir() { targets.folders.push((name, path.clone())); } else { targets.files.insert(name, path.clone()); }
    }
    if targets.files.is_empty() && targets.folders.is_empty() { return vec![]; }
    let mut used: BTreeMap<u32, BTreeSet<PathBuf>> = BTreeMap::new();

    // A file of our own tells which number means "file", not to copy every other handle
    let probe = std::env::current_exe().and_then(|exe| open_for_name(&exe));
    let all = handles();
    let file_type = probe.as_ref().ok().and_then(|probe| {
        let (pid, handle) = (std::process::id() as usize, probe.as_raw_handle() as usize);
        all.iter().find(|h| h.pid == pid && h.handle == handle).map(|h| h.type_index)
    });
    drop(probe);
    let (mut owners, mut query) = (HashMap::new(), NameQuery(None));
    for entry in all.iter().filter(|h| Some(h.type_index) == file_type) {
        let pid = entry.pid as u32;
        let Some(owner) = owners.entry(pid).or_insert_with(|| open_process(PROCESS_DUP_HANDLE, pid)) else { continue };
        let mut copy = HANDLE::default();
        if unsafe { DuplicateHandle(owner.0, HANDLE(entry.handle as _), GetCurrentProcess(), &mut copy, 0, false, DUPLICATE_SAME_ACCESS) }.is_err() { continue; }
        if let Some(path) = query.ask(copy).and_then(|name| targets.find(&name)) { used.entry(pid).or_default().insert(path); }
    }

    let processes = process_list();
    // The same libraries are loaded by many processes
    let mut known: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
    for &(pid, _) in &processes {
        for module in modules(pid) {
            let found = known.entry(module).or_insert_with_key(|m| path_kernel_name(m).and_then(|name| targets.find(&name)));
            if let Some(path) = found { used.entry(pid).or_default().insert(path.clone()); }
        }
    }
    processes.into_iter().filter_map(|(pid, name)| {
        let files = used.remove(&pid)?.into_iter().collect();
        Some(Process { pid, name, user: user(pid).unwrap_or_default(), files })
    }).collect()
}

/// "End task".
pub fn end(pid: u32) -> Result<()> {
    let process = Owned(unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }?);
    unsafe { TerminateProcess(process.0, 1) }
}

/// Lets an elevated process look into those of other users and services. False if it cannot.
pub fn enable_debug_privilege() -> bool {
    let enable = || -> Result<()> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token)?;
            let token = Owned(token);
            let mut id = LUID::default();
            LookupPrivilegeValueW(PCWSTR::null(), SE_DEBUG_NAME, &mut id)?;
            let privileges = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: id, Attributes: SE_PRIVILEGE_ENABLED }] };
            AdjustTokenPrivileges(token.0, false, Some(&privileges), 0, None, None)?;
            // It succeeds even when the token does not have the privilege
            windows::Win32::Foundation::GetLastError().ok()
        }
    };
    enable().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn wide(s: &str) -> Vec<u16> { s.encode_utf16().collect() }

    #[test]
    fn matches_whole_names() {
        let targets = Targets { files: [(wide(r"\D\v\a.txt"), r"C:\a.txt".into())].into(), folders: vec![(wide(r"\D\v\dir"), r"C:\dir".into()), (wide("\\D\\w\\"), "E:\\".into())] };
        for (name, path) in [(r"\D\v\a.txt", Some(r"C:\a.txt")), (r"\D\v\a.txt.bak", None), (r"\D\v\dir", Some(r"C:\dir")), (r"\D\v\dir\x\y", Some(r"C:\dir\x\y")), (r"\D\v\directory", None), (r"\D\w\x", Some(r"E:\x"))] {
            assert_eq!(targets.find(&wide(name)), path.map(PathBuf::from), "{name}");
        }
    }

    #[test]
    fn finds_and_ends_who_holds_a_file() {
        let folder = std::env::temp_dir().join(format!("toysrust-locksmith-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        let file = folder.join("sub").join("held.txt");
        // Ours and, inherited as its output, a child's; it waits for input that never comes
        let held = std::fs::File::create(&file).unwrap();
        let mut child = Command::new("cmd").args(["/d", "/c", "set /p x="]).stdin(Stdio::piped()).stdout(held.try_clone().unwrap()).spawn().unwrap();
        let (me, it) = (std::process::id(), child.id());

        let found = find(std::slice::from_ref(&folder));
        let files = |pid| found.iter().find(|p| p.pid == pid).map(|p| p.files.clone());
        assert_eq!(files(me), Some(vec![file.clone()]), "{found:?}");
        assert_eq!(files(it), Some(vec![file.clone()]), "{found:?}");
        assert!(found.iter().any(|p| p.pid == it && p.name.eq_ignore_ascii_case("cmd.exe") && !p.user.is_empty()));

        // A loaded module counts too
        let exe = std::env::current_exe().unwrap();
        assert!(find(std::slice::from_ref(&exe)).iter().any(|p| p.pid == me && p.files == [exe.clone()]));
        assert!(find(&[folder.join("missing")]).is_empty());

        end(it).unwrap();
        assert!(!child.wait().unwrap().success());
        drop(held);
        assert!(find(std::slice::from_ref(&file)).is_empty());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
