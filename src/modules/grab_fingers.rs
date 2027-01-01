//! The two places where Grab And Move sees fingers: a transparent window over the screen while the modifier is
//! held, since hooks do not see touch and many programs scroll with it, and the reports of precision touchpads.
use super::Event;
use crate::{input::touch::{At, Frame, Pad}, sys};
use std::{cell::{Cell, RefCell}, ffi::c_void, rc::Rc};
use windows::{
    Win32::{Devices::HumanInterfaceDevice::*, Foundation::*, UI::{Input::{Pointer::*, *}, WindowsAndMessaging::*}},
    core::*,
};

const DIGITIZER: u16 = 0x0D;
const TOUCHPAD: u16 = 0x05;
const FINGER: u16 = 0x22;
const TIP: u16 = 0x42;
const CONTACT_ID: u16 = 0x51;
const CONTACT_COUNT: u16 = 0x54;
const DESKTOP: u16 = 0x01;
const X: u16 = 0x30;
const Y: u16 = 0x31;

// ---- touch screen --------------------------------------------------------

#[derive(Default)]
struct Caught {
    down: Vec<(u32, At)>,
    /// `down` after each message not read yet: Windows may give the touch and its first movement at once.
    moments: Vec<Vec<(u32, At)>>,
    /// Something that is not a finger, such as a pen.
    other: bool,
    /// The timer event that says that something changed.
    tell: usize,
}
thread_local!(static CAUGHT: RefCell<Caught> = RefCell::default());

pub fn touch_screen() -> bool {
    unsafe { GetSystemMetrics(SM_DIGITIZER) as u32 & (NID_INTEGRATED_TOUCH | NID_EXTERNAL_TOUCH) != 0 }
}

/// Catches the fingers before the windows below. Mouse buttons and pens make it step aside until the modifier is
/// released.
#[derive(Default)]
pub struct Catcher {
    window: Cell<HWND>,
    shown: Cell<bool>,
    aside: Cell<bool>,
}

impl Catcher {
    pub fn show(&self, on: bool, tell: usize) {
        let on = on && !self.aside.get();
        if self.shown.get() == on {
            return;
        }
        if on && self.window.get().is_invalid() {
            CAUGHT.with_borrow_mut(|c| c.tell = tell);
            match create() {
                Ok(w) => self.window.set(w),
                Err(e) => return crate::app::log_err("grab and move touch", Err::<(), _>(e)),
            }
        }
        let w = self.window.get();
        if on {
            let r = sys::overlay_rect();
            if unsafe { SetWindowPos(w, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW) }.is_err() {
                return;
            }
        } else {
            let _ = unsafe { ShowWindow(w, SW_HIDE) };
        }
        self.shown.set(on);
    }
    /// The button about to be pressed must not land on it, so this is also called inside the hook.
    pub fn step_aside(&self) {
        if self.shown.get() {
            self.show(false, 0);
            self.aside.set(true);
        }
    }
    pub fn come_back(&self) {
        self.aside.set(false);
    }
    /// The fingers that were down after each change, and whether something else touched.
    pub fn read() -> (Vec<Vec<(u32, At)>>, bool) {
        CAUGHT.with_borrow_mut(|c| (std::mem::take(&mut c.moments), std::mem::take(&mut c.other)))
    }
    /// Looks for windows as if it were not there.
    pub fn below<T>(&self, f: impl FnOnce() -> T) -> T {
        if !self.shown.get() {
            return f();
        }
        let w = self.window.get();
        let ex = crate::win::ex_style(w);
        unsafe { SetWindowLongW(w, GWL_EXSTYLE, (ex | WS_EX_TRANSPARENT).0 as i32) };
        let found = f();
        unsafe { SetWindowLongW(w, GWL_EXSTYLE, ex.0 as i32) };
        found
    }
}
impl Drop for Catcher {
    fn drop(&mut self) {
        if !self.window.get().is_invalid() {
            let _ = unsafe { DestroyWindow(self.window.get()) };
        }
        CAUGHT.take();
    }
}

fn create() -> Result<HWND> {
    const CLASS: PCWSTR = w!("ToysRust.Touch");
    unsafe {
        // Fails if it is there from the last time, which does no harm.
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(touch_proc), hInstance: sys::instance(), lpszClassName: CLASS, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() });
        let w = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, CLASS, w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(sys::instance()), None)?;
        // Nearly transparent: completely, it would not be touched.
        SetLayeredWindowAttributes(w, COLORREF(0), 1, LWA_ALPHA).inspect_err(|_| _ = DestroyWindow(w))?;
        Ok(w)
    }
}

/// Where the fingers known are now, all from the same moment.
fn refresh(down: &mut [(u32, At)], id: u32) {
    let mut n = 0;
    let _ = unsafe { GetPointerFrameInfo(id, &mut n, None) };
    let mut all = vec![POINTER_INFO::default(); n as usize];
    if n == 0 || unsafe { GetPointerFrameInfo(id, &mut n, Some(all.as_mut_ptr())) }.is_err() {
        return;
    }
    for p in all.iter().take(n as usize).filter(|p| p.pointerFlags.contains(POINTER_FLAG_INCONTACT)) {
        for d in down.iter_mut().filter(|d| d.0 == p.pointerId) {
            d.1 = (p.ptPixelLocation.x, p.ptPixelLocation.y);
        }
    }
}

unsafe extern "system" fn touch_proc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (id, flags) = (wp.0 as u32 & 0xFFFF, POINTER_FLAGS(wp.0 as u32 >> 16));
    match msg {
        WM_POINTERACTIVATE => return LRESULT(PA_NOACTIVATE as isize),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP | WM_POINTERCAPTURECHANGED => {}
        _ => return unsafe { DefWindowProcW(w, msg, wp, lp) },
    }
    CAUGHT.with_borrow_mut(|c| {
        match msg {
            WM_POINTERDOWN => {
                let mut kind = PT_POINTER;
                if unsafe { GetPointerType(id, &mut kind) }.is_ok() && kind == PT_TOUCH {
                    let p = crate::window::point(lp);
                    c.down.retain(|d| d.0 != id);
                    c.down.push((id, (p.x, p.y)));
                } else {
                    c.other = true;
                }
            }
            WM_POINTERUPDATE if !flags.contains(POINTER_FLAG_CANCELED) => {
                // Pens and fingers hovering.
                if !flags.contains(POINTER_FLAG_INCONTACT) {
                    return;
                }
                refresh(&mut c.down, id);
            }
            _ => c.down.retain(|d| d.0 != id),
        }
        c.moments.push(c.down.clone());
        sys::push(Event::Timer(c.tell));
    });
    // Not for DefWindowProc, which would make mouse clicks of it.
    LRESULT(0)
}

// ---- touchpad ------------------------------------------------------------

struct Device {
    handle: HANDLE,
    /// `u64` for its alignment.
    preparsed: Vec<u64>,
    /// The part of the report of each finger.
    fingers: Vec<u16>,
    width: i32,
    /// From vertical to horizontal units, which may be of different sizes.
    y_scale: f64,
    frame: Frame,
}

/// Follows the touchpads, whatever program is in front.
#[derive(Default)]
pub struct Reader {
    pub pad: Pad,
    /// None if it is something else.
    devices: Vec<(isize, Option<Device>)>,
}

fn ok(status: NTSTATUS) -> bool {
    status == HIDP_STATUS_SUCCESS
}

impl Device {
    fn new(handle: HANDLE) -> Option<Self> {
        let mut size = 0;
        unsafe {
            GetRawInputDeviceInfoW(Some(handle), RIDI_PREPARSEDDATA, None, &mut size);
            let mut preparsed = vec![0u64; (size as usize).div_ceil(8)];
            if size == 0 || GetRawInputDeviceInfoW(Some(handle), RIDI_PREPARSEDDATA, Some(preparsed.as_mut_ptr() as *mut c_void), &mut size) == u32::MAX {
                return None;
            }
            let data = PHIDP_PREPARSED_DATA(preparsed.as_ptr() as isize);
            let mut caps = HIDP_CAPS::default();
            if !ok(HidP_GetCaps(data, &mut caps)) || (caps.UsagePage, caps.Usage) != (DIGITIZER, TOUCHPAD) {
                return None;
            }
            let mut n = caps.NumberLinkCollectionNodes as u32;
            let mut nodes = vec![HIDP_LINK_COLLECTION_NODE::default(); n as usize];
            if n == 0 || !ok(HidP_GetLinkCollectionNodes(nodes.as_mut_ptr(), &mut n, data)) {
                nodes.clear();
            }
            let fingers: Vec<u16> = (0..).zip(&nodes).take(n as usize).filter(|(_, c)| (c.LinkUsagePage, c.LinkUsage) == (DIGITIZER, FINGER)).map(|(i, _)| i).collect();
            let (mut width, mut y_scale) = (0, 1.);
            if let Some(&first) = fingers.first() {
                let range = |usage| {
                    let (mut v, mut n) = (HIDP_VALUE_CAPS::default(), 1);
                    let known = ok(HidP_GetSpecificValueCaps(HidP_Input, Some(DESKTOP), Some(first), Some(usage), &mut v, &mut n, data)) && n > 0;
                    (known && v.LogicalMax > v.LogicalMin).then_some((v.LogicalMax as f64 - v.LogicalMin as f64, v.PhysicalMax as f64 - v.PhysicalMin as f64))
                };
                if let Some(x) = range(X) {
                    width = x.0 as i32;
                    if let Some(y) = range(Y).filter(|y| x.1 > 0. && y.1 > 0.) {
                        y_scale = (x.0 / x.1) / (y.0 / y.1);
                    }
                }
            }
            Some(Self { handle, preparsed, fingers, width, y_scale, frame: Frame::default() })
        }
    }
    fn report(&mut self, report: &mut [u8], pad: &mut Pad, now: u64) {
        let data = PHIDP_PREPARSED_DATA(self.preparsed.as_ptr() as isize);
        let value = |report: &[u8], page, part, usage| {
            let mut v = 0;
            ok(unsafe { HidP_GetUsageValue(HidP_Input, page, Some(part), usage, &mut v, data, report) }).then_some(v)
        };
        let Some(count) = value(report, DIGITIZER, 0, CONTACT_COUNT) else { return };
        self.frame.begin(count);
        for &part in &self.fingers {
            let (mut usages, mut n) = ([0u16; 16], 16);
            // Not in this report.
            if !ok(unsafe { HidP_GetUsages(HidP_Input, DIGITIZER, Some(part), usages.as_mut_ptr(), &mut n, data, report) }) {
                continue;
            }
            let finger = || Some((value(report, DIGITIZER, part, CONTACT_ID)?, (value(report, DESKTOP, part, X)? as i32, (value(report, DESKTOP, part, Y)? as f64 * self.y_scale).round() as i32)));
            let down = usages[..n as usize].contains(&TIP);
            self.frame.add(down, if down { finger() } else { None });
        }
        if self.frame.done() {
            pad.report(self.handle.0 as isize, self.width, true, self.frame.down, self.frame.fingers.clone(), now);
        }
    }
}

impl Reader {
    /// True if the fingers are known better now.
    fn input(&mut self, raw: HRAWINPUT) -> bool {
        let header = size_of::<RAWINPUTHEADER>() as u32;
        let mut size = 0;
        unsafe { GetRawInputData(raw, RID_INPUT, None, &mut size, header) };
        let mut data = vec![0u64; (size as usize).div_ceil(8)];
        if (size as usize) < size_of::<RAWINPUTHEADER>() + 8 || unsafe { GetRawInputData(raw, RID_INPUT, Some(data.as_mut_ptr() as *mut c_void), &mut size, header) } == u32::MAX {
            return false;
        }
        // SAFETY: the buffer is aligned and holds the header and the two sizes, as checked.
        let (kind, handle, each, count) = unsafe {
            let p = data.as_ptr() as *const RAWINPUT;
            let hid = &raw const (*p).data.hid;
            ((*p).header.dwType, (*p).header.hDevice, (*hid).dwSizeHid as usize, (*hid).dwCount as usize)
        };
        if kind != RIM_TYPEHID.0 || each == 0 {
            return false;
        }
        let i = self.devices.iter().position(|d| d.0 == handle.0 as isize).unwrap_or_else(|| {
            self.devices.push((handle.0 as isize, Device::new(handle)));
            self.devices.len() - 1
        });
        let (Some(device), now) = (&mut self.devices[i].1, sys::now()) else { return false };
        if device.fingers.is_empty() {
            self.pad.report(handle.0 as isize, 0, false, 1, vec![], now);
            return true;
        }
        let bytes = unsafe { std::slice::from_raw_parts_mut(data.as_mut_ptr() as *mut u8, size as usize) };
        for report in bytes[header as usize + 8..].chunks_exact_mut(each).take(count) {
            device.report(report, &mut self.pad, now);
        }
        device.frame.done()
    }
}

/// The touchpads talk to `reader` while `on`, and `tell` is the timer event after each report.
pub fn follow_touchpads(reader: &Rc<RefCell<Reader>>, on: bool, tell: usize) {
    let reader = reader.clone();
    if !on {
        *reader.borrow_mut() = Reader::default();
    }
    sys::watch_touchpads(on.then(|| Box::new(move |raw| {
        if reader.borrow_mut().input(raw) {
            sys::push(Event::Timer(tell));
        }
    }) as sys::RawFilter));
}
