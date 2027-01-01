//! Mute Microphone: a shortcut that turns off every microphone of the computer, and a sign of it.
use super::{plate::Plate, *};
use crate::{app::{log_err, tr}, settings::Argb};
use windows::{
    Win32::{
        Foundation::*,
        Media::Audio::{Endpoints::*, *},
        System::{Com::*, Threading::*},
    },
    core::{PCWSTR, Result, implement},
};

const T_SIGN: usize = 0;
const T_CHANGED: usize = 1;
const T_FADED: usize = 2;
const ON: char = '\u{E720}';
const OFF: char = '\u{F781}';
const RED: Argb = Argb::rgb(0xFF6B70);
const GREEN: Argb = Argb::rgb(0x6CCB5F);
const SIZE: f32 = 14.;

struct Mic {
    id: String,
    volume: IAudioEndpointVolume,
}

impl Mic {
    fn muted(&self) -> bool {
        unsafe { self.volume.GetMute() }.is_ok_and(|m| m.as_bool())
    }
    fn mute(&self, on: bool) {
        log_err("mute the microphone", unsafe { self.volume.SetMute(on, std::ptr::null()) });
    }
}

fn microphones(devices: &IMMDeviceEnumerator) -> Result<Vec<Mic>> {
    unsafe {
        let all = devices.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let one = |i| -> Result<Mic> {
            let device = all.Item(i)?;
            let id = device.GetId()?;
            let text = id.to_string().unwrap_or_default();
            CoTaskMemFree(Some(id.0 as _));
            Ok(Mic { id: text, volume: device.Activate(CLSCTX_ALL, None)? })
        };
        // One that cannot be opened does not keep the rest from being muted.
        Ok((0..all.GetCount()?).filter_map(|i| one(i).map_err(|e| log_err("open a microphone", Err::<(), _>(e))).ok()).collect())
    }
}

/// Signals the event whenever Windows says that something changed; it is called on threads of Windows.
#[implement(IAudioEndpointVolumeCallback, IMMNotificationClient)]
struct Listener(usize);

impl Listener_Impl {
    fn tell(&self) -> Result<()> {
        unsafe { SetEvent(HANDLE(self.0 as _)) }
    }
}
impl IAudioEndpointVolumeCallback_Impl for Listener_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        self.tell()
    }
}
impl IMMNotificationClient_Impl for Listener_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        self.tell()
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        self.tell()
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &windows::Win32::Foundation::PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

/// While they are muted by us. Dropping it stops listening, and leaves them as they are.
struct Muted {
    /// False when it only waits for some of ours that are unplugged, to turn them on: Windows
    /// remembers that they were muted.
    on: bool,
    devices: IMMDeviceEnumerator,
    ours: Vec<Mic>,
    event: HANDLE,
    volume: IAudioEndpointVolumeCallback,
    client: IMMNotificationClient,
}

/// What to do about the microphones after a change: each is (known, muted).
#[derive(PartialEq, Debug)]
enum Next {
    /// One of ours is on again: the user did it somewhere else, so it is over.
    End,
    /// Mute those in these places, just connected.
    Mute(Vec<usize>),
}

fn next(mics: &[(bool, bool)]) -> Next {
    if mics.contains(&(true, false)) {
        return Next::End;
    }
    Next::Mute(mics.iter().enumerate().filter(|(_, m)| !m.0 && !m.1).map(|(i, _)| i).collect())
}

impl Muted {
    fn new(devices: IMMDeviceEnumerator, cx: &Cx) -> Result<Self> {
        let event = unsafe { CreateEventW(None, false, false, None) }?;
        let volume: IAudioEndpointVolumeCallback = Listener(event.0 as usize).into();
        let client: IMMNotificationClient = Listener(event.0 as usize).into();
        let me = Self { on: true, devices, ours: vec![], event, volume, client };
        unsafe { me.devices.RegisterEndpointNotificationCallback(&me.client) }?;
        sys::watch_handle(event, cx.timer(T_CHANGED));
        Ok(me)
    }
    fn add(&mut self, mic: Mic) {
        mic.mute(true);
        self.watch(mic);
    }
    /// One plugged in again needs it anew: what was opened before no longer works.
    fn watch(&mut self, mic: Mic) {
        log_err("watch the microphone", unsafe { mic.volume.RegisterControlChangeNotify(&self.volume) });
        self.forget(&mic.id);
        self.ours.push(mic);
    }
    /// Whether it was one of ours.
    fn forget(&mut self, id: &str) -> bool {
        let Some(i) = self.ours.iter().position(|m| m.id == id) else { return false };
        let _ = unsafe { self.ours.swap_remove(i).volume.UnregisterControlChangeNotify(&self.volume) };
        true
    }
    /// Turns on those of ours that are plugged in. Whether there are others to wait for.
    fn release(&mut self) -> bool {
        self.on = false;
        let all = microphones(&self.devices).map_err(|e| log_err("look at the microphones", Err::<(), _>(e))).unwrap_or_default();
        for m in all {
            if self.forget(&m.id) {
                m.mute(false);
            }
        }
        !self.ours.is_empty()
    }
    /// False when they are not muted any more.
    fn check(&mut self) -> Result<bool> {
        let mut all: Vec<Option<Mic>> = microphones(&self.devices)?.into_iter().map(Some).collect();
        let state: Vec<(bool, bool)> = all.iter().flatten().map(|m| (self.ours.iter().any(|o| o.id == m.id), m.muted())).collect();
        match next(&state) {
            Next::End => return Ok(false),
            Next::Mute(new) => new.into_iter().filter_map(|i| all[i].take()).for_each(|m| self.add(m)),
        }
        for m in all.into_iter().flatten().zip(state).filter(|(_, s)| s.0).map(|(m, _)| m) {
            self.watch(m);
        }
        Ok(true)
    }
}

impl Drop for Muted {
    fn drop(&mut self) {
        sys::unwatch_handle(self.event);
        unsafe {
            for m in &self.ours {
                let _ = m.volume.UnregisterControlChangeNotify(&self.volume);
            }
            let _ = self.devices.UnregisterEndpointNotificationCallback(&self.client);
            let _ = CloseHandle(self.event);
        }
    }
}

pub struct MicMute {
    cx: Cx,
    hotkey: Hotkey,
    /// 0 while muted, 1 for a moment, 2 never.
    sign: i32,
    place: i32,
    muted: Option<Muted>,
    plate: Option<Plate>,
}

impl MicMute {
    pub fn new(cx: Cx) -> Self {
        Self { cx, hotkey: Hotkey::default(), sign: 0, place: 1, muted: None, plate: None }
    }
    fn on(&self) -> bool {
        self.muted.as_ref().is_some_and(|m| m.on)
    }
    fn release(&mut self) {
        self.muted = self.muted.take().and_then(|mut m| m.release().then_some(m));
        self.say(ON, GREEN, tr("Microphone on", "Micrófono activado"));
    }
    fn toggle(&mut self) -> Result<()> {
        if self.on() {
            self.release();
            return Ok(());
        }
        let devices: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }?;
        let all = microphones(&devices)?;
        if all.is_empty() {
            self.say(OFF, RED, tr("There is no microphone", "No hay ningún micrófono"));
            return Ok(());
        }
        // All of them muted already, by someone else: the user wants to be heard.
        if all.iter().all(Mic::muted) {
            all.iter().for_each(|m| m.mute(false));
            self.say(ON, GREEN, tr("Microphone on", "Micrófono activado"));
            return Ok(());
        }
        let mut muted = match self.muted.take() {
            Some(m) => m,
            None => Muted::new(devices, &self.cx)?,
        };
        muted.on = true;
        // One that was muted before stays so afterwards.
        all.into_iter().filter(|m| !m.muted()).for_each(|m| muted.add(m));
        self.muted = Some(muted);
        self.say(OFF, RED, tr("Microphone off", "Micrófono silenciado"));
        Ok(())
    }
    fn say(&mut self, icon: char, ink: Argb, text: &str) {
        if self.sign == 2 {
            return;
        }
        sys::kill_timer(self.cx.timer(T_FADED));
        self.show(icon, ink, text);
        sys::set_timer(self.cx.timer(T_SIGN), crate::prefs::sign_time());
    }
    fn show(&mut self, icon: char, ink: Argb, text: &str) {
        if self.plate.is_none() {
            self.plate = Plate::new().map_err(|e| log_err("microphone sign", Err::<(), _>(e))).ok();
        }
        if let Some(p) = &self.plate {
            log_err("microphone sign", p.show(Some((icon, ink)), text, SIZE, self.place));
        }
    }
    /// The words have been read: only the icon stays, and only while muted.
    fn settle(&mut self) {
        sys::kill_timer(self.cx.timer(T_SIGN));
        if self.sign == 0 && self.on() {
            return self.show(OFF, RED, "");
        }
        if let Some(p) = &self.plate {
            log_err("microphone sign", p.fade(200));
            sys::set_timer(self.cx.timer(T_FADED), 250);
        }
    }
    fn changed(&mut self) {
        let Some(m) = &mut self.muted else { return };
        if !m.on {
            if !m.release() {
                self.muted = None;
            }
            return;
        }
        match m.check() {
            Ok(true) => {}
            // The rest of ours go on too: the sign would say nothing about them.
            Ok(false) => self.release(),
            Err(e) => log_err("look at the microphones", Err::<(), _>(e)),
        }
    }
}

impl Module for MicMute {
    fn configure(&mut self, p: &Props) {
        self.hotkey = p.hotkey("activation_shortcut", keys(true, false, true, false, b'A'));
        (self.sign, self.place) = (p.int("sign", 0, 0..=2), p.int("position", 1, 0..=5));
        if self.on() {
            self.plate = None;
            if self.sign == 0 {
                self.show(OFF, RED, "");
            }
        }
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkey, false)]
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Hotkey { .. } => log_err("mute the microphone", self.toggle()),
            Event::Timer(t) if t == self.cx.timer(T_CHANGED) => self.changed(),
            Event::Timer(t) if t == self.cx.timer(T_SIGN) => self.settle(),
            Event::Timer(t) if t == self.cx.timer(T_FADED) => {
                sys::kill_timer(t);
                self.plate = None;
            }
            Event::DisplayChange if self.on() && self.sign == 0 => self.show(OFF, RED, ""),
            _ => {}
        }
    }
}

impl Drop for MicMute {
    /// Nobody stays muted without a sign and a shortcut to undo it.
    fn drop(&mut self) {
        // shortcut: one unplugged now stays muted when it comes back, write its id down if it happens to someone.
        if let Some(m) = &mut self.muted {
            m.release();
        }
        sys::kill_timer(self.cx.timer(T_SIGN));
        sys::kill_timer(self.cx.timer(T_FADED));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_microphone_is_muted_and_one_turned_on_ends_it() {
        assert_eq!(next(&[(true, true), (false, true)]), Next::Mute(vec![]));
        assert_eq!(next(&[(true, true), (false, false)]), Next::Mute(vec![1]));
        assert_eq!(next(&[(true, false), (false, false)]), Next::End);
        // Unplugged.
        assert_eq!(next(&[]), Next::Mute(vec![]));
    }

    /// Reads the real ones and listens to them, without muting any.
    #[test]
    #[ignore]
    fn the_real_microphones_are_found() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let devices: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.unwrap();
        let all = microphones(&devices).unwrap();
        println!("{} microphones, muted: {:?}", all.len(), all.iter().map(Mic::muted).collect::<Vec<_>>());
        let listener: IAudioEndpointVolumeCallback = Listener(0).into();
        for m in &all {
            unsafe { m.volume.RegisterControlChangeNotify(&listener) }.unwrap();
            unsafe { m.volume.UnregisterControlChangeNotify(&listener) }.unwrap();
        }
    }
}
