//! Reading and changing windows of other programs.
use crate::sys;
use std::{cell::OnceCell, sync::OnceLock};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        Security::*,
        System::{Com::*, Registry::*, Threading::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::*,
};

/// The build of Windows: 19045 is Windows 10 22H2, 22000 the first Windows 11 and 22621 its 22H2. 0 if it cannot be told.
pub fn build() -> u32 {
    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(|| {
        #[cfg(test)]
        if let Some(b) = std::env::var("TOYSRUST_BUILD").ok().and_then(|b| b.parse().ok()) {
            return b;
        }
        let (mut text, mut size) = ([0u16; 32], 64);
        let found = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"), w!("CurrentBuildNumber"), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) };
        if found.is_err() { 0 } else { String::from_utf16_lossy(&text).trim_end_matches('\0').parse().unwrap_or(0) }
    })
}

pub fn windows_10() -> bool {
    (1..22000).contains(&build())
}

/// Windows' font of icons. That of Windows 11 has the same ones at the same places.
pub fn icon_font() -> &'static str {
    if windows_10() { "Segoe MDL2 Assets" } else { "Segoe Fluent Icons" }
}

pub fn style(w: HWND) -> WINDOW_STYLE {
    WINDOW_STYLE(unsafe { GetWindowLongW(w, GWL_STYLE) } as u32)
}
pub fn ex_style(w: HWND) -> WINDOW_EX_STYLE {
    WINDOW_EX_STYLE(unsafe { GetWindowLongW(w, GWL_EXSTYLE) } as u32)
}
pub fn rect(w: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(w, &mut r) }.ok().map(|_| r)
}
pub fn class(w: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(w, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}
pub fn thread_and_process(w: HWND) -> (u32, u32) {
    let mut pid = 0;
    (unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) }, pid)
}
/// Reads a DWM attribute, such as the visible frame of a window.
pub fn dwm<T: Default>(w: HWND, attr: DWMWINDOWATTRIBUTE) -> Option<T> {
    let mut v = T::default();
    unsafe { DwmGetWindowAttribute(w, attr, &mut v as *mut _ as *mut _, size_of::<T>() as u32) }.ok()?;
    Some(v)
}

/// Of the round corners Windows gives it, before scaling.
pub fn corner_radius(w: HWND) -> i32 {
    match dwm::<DWM_WINDOW_CORNER_PREFERENCE>(w, DWMWA_WINDOW_CORNER_PREFERENCE) {
        Some(DWMWCP_DEFAULT | DWMWCP_ROUND) => 8,
        Some(DWMWCP_ROUNDSMALL) => 4,
        _ => 0,
    }
}

pub const THEME_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
/// Whether Windows (`SystemUsesLightTheme`) or the apps (`AppsUseLightTheme`) use the light theme.
pub fn light_theme(value: PCWSTR) -> Option<bool> {
    let (mut light, mut size) = (0u32, 4u32);
    unsafe { RegGetValueW(HKEY_CURRENT_USER, THEME_KEY, value, RRF_RT_REG_DWORD, None, Some(&mut light as *mut _ as *mut _), Some(&mut size)) }.ok().ok()?;
    (light <= 1).then_some(light == 1)
}

/// Visible top-level windows, front to back.
pub fn visible_windows() -> Vec<HWND> {
    unsafe extern "system" fn collect(w: HWND, lp: LPARAM) -> BOOL {
        if unsafe { IsWindowVisible(w) }.as_bool() {
            unsafe { &mut *(lp.0 as *mut Vec<HWND>) }.push(w);
        }
        BOOL(1)
    }
    let mut found: Vec<HWND> = vec![];
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut found as *mut _ as isize)) };
    found
}

/// True if it cannot be told.
pub fn on_current_desktop(w: HWND) -> bool {
    with_desktops(|m| unsafe { m.IsWindowOnCurrentVirtualDesktop(w) }.map_or(true, |b| b.as_bool())).unwrap_or(true)
}

/// The id of the virtual desktop a window is on.
pub fn desktop_id(w: HWND) -> Option<u128> {
    with_desktops(|m| unsafe { m.GetWindowDesktopId(w) }.ok().map(|id| id.to_u128())).flatten()
}

/// Takes a window of ours to a virtual desktop: Windows does not allow it with those of others.
pub fn move_to_desktop(w: HWND, id: Option<u128>) {
    if let Some(id) = id {
        with_desktops(|m| crate::app::log_err("move to the virtual desktop", unsafe { m.MoveWindowToDesktop(w, &GUID::from_u128(id)) }));
    }
}

fn with_desktops<T>(ask: impl FnOnce(&IVirtualDesktopManager) -> T) -> Option<T> {
    // Never released, like the queue in comp.rs.
    thread_local!(static MANAGER: std::mem::ManuallyDrop<OnceCell<Option<IVirtualDesktopManager>>> = const { std::mem::ManuallyDrop::new(OnceCell::new()) });
    MANAGER.with(|m| m.get_or_init(|| unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER) }.ok()).as_ref().map(ask))
}

pub(crate) fn elevated_process(process: HANDLE) -> Option<bool> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let (mut e, mut size) = (TOKEN_ELEVATION::default(), 0);
        let ok = GetTokenInformation(token, TokenElevation, Some(&mut e as *mut _ as *mut _), size_of::<TOKEN_ELEVATION>() as u32, &mut size);
        let _ = CloseHandle(token);
        ok.ok().map(|_| e.TokenIsElevated != 0)
    }
}
/// The window runs as administrator and we do not, so Windows will not let us touch it.
pub fn out_of_reach(w: HWND) -> bool {
    if elevated_process(unsafe { GetCurrentProcess() }) == Some(true) {
        return false;
    }
    let Ok(p) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, thread_and_process(w).1) }) else { return true };
    let elevated = elevated_process(p).unwrap_or(true);
    let _ = unsafe { CloseHandle(p) };
    elevated
}

/// Brings a window to the front, restoring it if minimized.
pub fn activate(w: HWND) {
    unsafe {
        if IsIconic(w).as_bool() {
            let _ = ShowWindowAsync(w, SW_RESTORE);
        }
        // Windows only lets the program that received the last input change the foreground window.
        sys::empty_input();
        let _ = SetForegroundWindow(w);
    }
}

type Layered = (COLORREF, u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS);

/// Our change to the opacity of a window. Dropping it puts back what was there.
pub struct Opacity {
    w: HWND,
    original: Option<Layered>,
}

impl Opacity {
    fn set_layered(w: HWND, on: bool) {
        let s = ex_style(w);
        let s = if on { s | WS_EX_LAYERED } else { s & !WS_EX_LAYERED };
        unsafe { SetWindowLongW(w, GWL_EXSTYLE, s.0 as i32) };
    }
    fn attributes(w: HWND) -> Option<Layered> {
        let (mut key, mut alpha, mut flags) = Default::default();
        unsafe { GetLayeredWindowAttributes(w, Some(&mut key), Some(&mut alpha), Some(&mut flags)) }.ok().map(|_| (key, alpha, flags))
    }
    /// 0 to 255.
    pub fn current(w: HWND) -> u8 {
        let a = if ex_style(w).contains(WS_EX_LAYERED) { Self::attributes(w) } else { None };
        a.filter(|a| a.2.contains(LWA_ALPHA)).map_or(255, |a| a.1)
    }
    /// None for windows that draw themselves with UpdateLayeredWindow: that could not be undone.
    pub fn take(w: HWND) -> Option<Self> {
        let layered = ex_style(w).contains(WS_EX_LAYERED);
        let original = if layered { Some(Self::attributes(w)?) } else { None };
        Some(Self { w, original })
    }
    pub fn set(&self, alpha: u8) {
        if ex_style(self.w).contains(WS_EX_LAYERED) {
            Self::set_layered(self.w, false);
        }
        Self::set_layered(self.w, true);
        let _ = unsafe { SetLayeredWindowAttributes(self.w, COLORREF(0), alpha, LWA_ALPHA) };
    }
}

impl Drop for Opacity {
    fn drop(&mut self) {
        let w = self.w;
        match self.original {
            Some((key, alpha, flags)) => {
                Self::set_layered(w, false);
                Self::set_layered(w, true);
                let _ = unsafe { SetLayeredWindowAttributes(w, key, alpha, flags) };
            }
            None => {
                let _ = unsafe { SetLayeredWindowAttributes(w, COLORREF(0), 255, LWA_ALPHA) };
                Self::set_layered(w, false);
            }
        }
        let _ = unsafe { SetWindowPos(w, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED) };
    }
}
