//! `toysrust --awake ...`: PowerToys.Awake.exe's command line, as a small process of its own with an
//! icon in the tray to stop it.
use super::{awake::*, *};
use crate::{app::{load_icon, log_err, tr}, logic, sys::{self, Event}};
use std::path::PathBuf;
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{Diagnostics::ToolHelp::*, RemoteDesktop::*, Threading::*, Time::TzSpecificLocalTimeToSystemTime},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

const USAGE: &str = "toysrust --awake [-c|--use-pt-config] [-d|--display-on] [-t|--time-limit SECONDS] [-p|--pid PID] [-e|--expire-at DATE] [-u|--use-parent-pid]";
const EXIT_EVENT: &str = "Local\\PowerToysAwakeExitEvent-c0d5e305-35fc-4fb5-83ec-f6070cfaf7fe";

#[derive(Default, Debug, PartialEq)]
struct Args {
    config: bool,
    display: bool,
    seconds: u32,
    pid: u32,
    parent: bool,
    expire: Option<String>,
}

fn parse(args: &[String]) -> std::result::Result<Args, String> {
    let mut out = Args::default();
    let mut args = args.iter().map(String::as_str).peekable();
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (arg, None),
        };
        let mut value = || inline.or_else(|| args.next_if(|v| !v.starts_with('-')));
        let flag = |v: Option<&str>| match v.map(str::to_ascii_lowercase).as_deref() {
            None | Some("true") => Ok(true),
            Some("false") => Ok(false),
            _ => Err(format!("{arg}: true or false")),
        };
        let number = |v: Option<&str>| v.map_or(Ok(0), |v| v.parse::<u32>().map_err(|_| format!("{name}: {v} is not a valid number")));
        match name {
            "-c" | "--use-pt-config" => out.config = flag(value())?,
            "-d" | "--display-on" => out.display = flag(value())?,
            "-u" | "--use-parent-pid" => out.parent = flag(value())?,
            "-t" | "--time-limit" => out.seconds = number(Some(value().ok_or_else(|| format!("{name}: a value is needed"))?))?,
            "-p" | "--pid" => out.pid = number(value())?,
            "-e" | "--expire-at" => out.expire = value().map(str::to_string).filter(|v| !v.is_empty()),
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    Ok(out)
}

/// The mode and its length (or end) that the options ask for. `local` turns a time without zone into UTC.
fn plan(a: &Args, now: i64, local: impl Fn(i64) -> i64) -> std::result::Result<(i32, i64), String> {
    if a.pid != 0 || a.parent {
        return Ok((INDEFINITE, 0));
    }
    let Some(date) = &a.expire else { return Ok(if a.seconds == 0 { (INDEFINITE, 0) } else { (TIMED, a.seconds as i64) }) };
    let mut iso = date.replacen(' ', "T", 1);
    // Seconds, or the whole time, may be left out.
    match iso.len() {
        10 => iso += "T00:00:00",
        16 => iso += ":00",
        _ => {}
    }
    let zoned = iso.get(19..).is_some_and(|rest| rest.contains(['Z', '+', '-']));
    let end = logic::parse_iso(&iso).ok_or_else(|| format!("--expire-at: {date} is not a date such as 2030-01-31 18:00"))?;
    let end = if zoned { end } else { local(end) };
    if end <= now {
        return Err(format!("--expire-at: {date} is not in the future"));
    }
    Ok((EXPIRABLE, end))
}

/// A time of the local clock, as seconds since 1970, in UTC.
pub(crate) fn from_local(t: i64) -> i64 {
    let ticks = (t + 11_644_473_600) * 10_000_000;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut local, mut utc, mut back) = (SYSTEMTIME::default(), SYSTEMTIME::default(), FILETIME::default());
    let done = unsafe {
        windows::Win32::System::Time::FileTimeToSystemTime(&file, &mut local)
            .and_then(|_| TzSpecificLocalTimeToSystemTime(None, &local, &mut utc))
            .and_then(|_| windows::Win32::System::Time::SystemTimeToFileTime(&utc, &mut back))
    };
    if done.is_err() {
        return t;
    }
    ((back.dwHighDateTime as i64) << 32 | back.dwLowDateTime as i64) / 10_000_000 - 11_644_473_600
}

fn parent_of(pid: u32) -> Option<u32> {
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = None;
        let mut more = Process32FirstW(all, &mut entry);
        while more.is_ok() && found.is_none() {
            if entry.th32ProcessID == pid {
                found = Some(entry.th32ParentProcessID);
            }
            more = Process32NextW(all, &mut entry);
        }
        let _ = CloseHandle(all);
        found
    }
}

pub fn run(args: &[String], root: PathBuf, private: bool) -> Result<()> {
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h" | "-?")) {
        crate::app::say(USAGE);
        return Ok(());
    }
    let index = index_of("Awake");
    let asked = parse(args).and_then(|a| {
        let plan = plan(&a, unix_now(), from_local)?;
        let bound = if a.pid != 0 { Some(a.pid) } else if a.parent && !a.config { Some(parent_of(std::process::id()).ok_or("the parent process is unknown")?) } else { None };
        if bound == Some(std::process::id()) {
            return Err("Awake cannot bind to itself".into());
        }
        let process = bound.map(|pid| unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.map_err(|_| format!("there is no process {pid}, or it cannot be watched"))).transpose()?;
        Ok((a, plan, process))
    });
    let (args, (mode, span), process) = match asked {
        Ok(x) => x,
        Err(e) => {
            crate::app::say(&format!("{e}\r\n{USAGE}"));
            return Ok(());
        }
    };
    if crate::gpo::modules()[index] == Some(false) {
        crate::app::say(tr("Awake is disabled by a policy of your organization.", "Awake está desactivado por una directiva de tu organización."));
        return Ok(());
    }
    let suffix = if private { "-private" } else { "" };
    // PowerToys' own mutex and exit event: one standalone Awake at a time.
    let name = sys::wide(&format!("Awake{suffix}"));
    let _mutex = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) }?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        crate::app::say(tr("Awake is already running.", "Awake ya se está ejecutando."));
        return Ok(());
    }
    let name = sys::wide(&format!("{EXIT_EVENT}{suffix}"));
    let exit = unsafe { CreateEventW(None, true, false, PCWSTR(name.as_ptr())) }?;

    let host = sys::create_host()?;
    let _ = unsafe { WTSRegisterSessionNotification(host, NOTIFY_FOR_THIS_SESSION) };
    let store = Rc::new(Store { root });
    let mut awake = Awake::new(Cx { index, store: store.clone(), private });
    let mut handles = vec![exit];
    handles.extend(process);
    let mut watch = None;
    let configure = |awake: &mut Awake| {
        if let Ok(v) = Store::read(&store.module_path("Awake")) {
            awake.configure(&Props(&v));
        }
    };
    if args.config {
        configure(&mut awake);
        let dir = sys::wide(&store.root.to_string_lossy());
        let changes = unsafe { FindFirstChangeNotificationW(PCWSTR(dir.as_ptr()), true, FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME) }?;
        watch = Some(handles.len());
        handles.push(changes);
    } else {
        awake.persist = false;
        awake.start(mode, args.display, span);
    }

    let mut icon = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: host, uID: 1, uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP, uCallbackMessage: sys::WM_TRAY, hIcon: load_icon(16)?, ..Default::default() };
    for (d, s) in icon.szTip.iter_mut().zip("ToysRust Awake".encode_utf16()) {
        *d = s;
    }
    let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &icon) };

    let mut msg = MSG::default();
    'run: loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        while let Some(ev) = sys::pop() {
            match ev {
                Event::Quit => break 'run,
                Event::Tray(WM_RBUTTONUP | WM_CONTEXTMENU) if tray_exit(host) => break 'run,
                ev => awake.event(&ev),
            }
            // A session of the command line is over when its time is.
            if !args.config && awake.passive() {
                break 'run;
            }
        }
        let woke = unsafe { MsgWaitForMultipleObjectsEx(Some(&handles), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE) }.0 as usize;
        if Some(woke) == watch {
            let _ = unsafe { FindNextChangeNotification(handles[woke]) };
            // Editors write in several steps.
            std::thread::sleep(std::time::Duration::from_millis(150));
            configure(&mut awake);
        } else if woke < handles.len() {
            // The exit event, or the process we were bound to has ended.
            break;
        } else if woke > handles.len() {
            log_err("Awake", Err::<(), _>(Error::from_thread()));
            break;
        }
    }
    drop(awake);
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &icon) };
    Ok(())
}

fn tray_exit(host: HWND) -> bool {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return false };
        let text = sys::wide(tr("Exit", "Salir"));
        let _ = AppendMenuW(menu, MF_STRING, 1, PCWSTR(text.as_ptr()));
        sys::show_menu(menu, sys::cursor(), host, crate::comp::dark()) == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> std::result::Result<Args, String> {
        parse(&line.split_whitespace().map(str::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn reads_powertoys_options() {
        assert_eq!(args(""), Ok(Args::default()));
        let all = args("-c --display-on false -t 90 --pid=42 -u true").unwrap();
        assert_eq!(all, Args { config: true, display: false, seconds: 90, pid: 42, parent: true, expire: None });
        assert!(args("-d").unwrap().display);
        for bad in ["-t", "-t abc", "--pid -3x=", "--time-limit 5000000000", "--nope"] {
            assert!(args(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn chooses_the_session() {
        let plan = |a: Args| plan(&a, 1000, |t| t - 3600);
        assert_eq!(plan(Args::default()), Ok((INDEFINITE, 0)));
        assert_eq!(plan(Args { seconds: 90, ..Default::default() }), Ok((TIMED, 90)));
        assert_eq!(plan(Args { seconds: 90, pid: 7, ..Default::default() }), Ok((INDEFINITE, 0)));
        let expire = |d: &str| plan(Args { seconds: 90, expire: Some(d.into()), ..Default::default() });
        assert_eq!(expire("1970-01-02T00:00:00Z"), Ok((EXPIRABLE, 86400)));
        assert_eq!(expire("1970-01-02 00:00"), Ok((EXPIRABLE, 86400 - 3600)));
        assert_eq!(expire("1970-01-02"), Ok((EXPIRABLE, 86400 - 3600)));
        assert!(expire("1970-01-01T00:00:00Z").is_err() && expire("tomorrow").is_err());
    }
}
