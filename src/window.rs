//! Windows the user interacts with. Each group lives on its own thread and ends with it: dragging one, or
//! having another program's window inside it, must never hold up the main thread and its keyboard hook.
use crate::sys;
use std::{cell::RefCell, rc::Rc, sync::{Arc, Once, atomic::{AtomicIsize, Ordering::SeqCst}}, thread::JoinHandle, time::{Duration, Instant}};
use windows::{
    Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*},
    core::*,
};

pub trait Handler {
    /// None leaves the message to Windows. Messages caused by our own calls in here are not reported.
    fn message(&mut self, w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<isize>;
}

type Entry = (HWND, Rc<RefCell<dyn Handler>>);
thread_local!(static WINDOWS: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) });

unsafe extern "system" fn window_proc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        let last = WINDOWS.with_borrow_mut(|list| {
            let gone = list.extract_if(.., |e| e.0 == w).next();
            gone.is_some() && list.is_empty()
        });
        if last {
            unsafe { PostQuitMessage(0) };
        }
    }
    let handler = WINDOWS.with_borrow(|list| list.iter().find(|e| e.0 == w).map(|e| e.1.clone()));
    let handled = handler.and_then(|h| h.try_borrow_mut().ok().and_then(|mut h| h.message(w, msg, wp, lp)));
    handled.map_or_else(|| unsafe { DefWindowProcW(w, msg, wp, lp) }, LRESULT)
}

/// Creates a hidden window. `at` and `size` are those of the whole window, in screen pixels.
pub fn create(title: &str, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, at: (i32, i32), size: (i32, i32)) -> Result<HWND> {
    const CLASS: PCWSTR = w!("ToysRust.Window");
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| unsafe {
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: sys::instance(),
            hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: CLASS,
            ..Default::default()
        });
    });
    let title = sys::wide(title);
    unsafe { CreateWindowExW(ex, CLASS, PCWSTR(title.as_ptr()), style, at.0, at.1, size.0, size.1, None, None, Some(sys::instance()), None) }
}
pub fn handle(w: HWND, h: impl Handler + 'static) {
    WINDOWS.with_borrow_mut(|list| list.push((w, Rc::new(RefCell::new(h)))));
}

/// Runs until the windows of this thread that have a handler are closed.
pub fn run() {
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

const CLOSING: isize = -1;

/// Tells the main thread which window its thread is showing now.
pub struct Link(Arc<AtomicIsize>);
impl Link {
    /// Returns false if the thread has to end instead.
    pub fn set(&self, w: HWND) -> bool {
        self.0.try_update(SeqCst, SeqCst, |v| (v != CLOSING).then_some(w.0 as isize)).is_ok()
    }
}

/// A thread with windows, as seen from the main one.
pub struct Worker {
    window: Arc<AtomicIsize>,
    thread: JoinHandle<()>,
}
impl Worker {
    pub fn spawn(f: impl FnOnce(Link) + Send + 'static) -> Self {
        let window = Arc::new(AtomicIsize::new(0));
        let link = Link(window.clone());
        Self { window, thread: std::thread::spawn(move || f(link)) }
    }
    pub fn window(&self) -> HWND {
        HWND(self.window.load(SeqCst).max(0) as _)
    }
    pub fn alive(&self) -> bool {
        !self.thread.is_finished()
    }
    pub fn close(&self) {
        let w = self.window.swap(CLOSING, SeqCst);
        if w > 0 {
            let _ = unsafe { PostMessageW(Some(HWND(w as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }
    /// Gives the thread a moment to undo what it did to other programs.
    pub fn wait(&self, end: Instant) {
        while self.alive() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Position in the low and high half of a message parameter.
pub fn point(lp: LPARAM) -> POINT {
    POINT { x: lp.0 as i16 as i32, y: (lp.0 >> 16) as i16 as i32 }
}
