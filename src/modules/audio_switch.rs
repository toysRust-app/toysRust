//! Audio Switch: a shortcut that sends the sound to the next device, and another for the microphone.
use super::{plate::{INK, Plate}, *};
use crate::app::{log_err, tr};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::E_POINTER,
        Media::Audio::*,
        System::Com::*,
    },
    core::{GUID, HRESULT, HSTRING, IUnknown, PCWSTR, Result, interface},
};

pub const KEY: &str = "AudioSwitch";
const T_SIGN: usize = 0;
const T_FADED: usize = 1;
/// The playback devices and the recording ones, in the order of the shortcuts.
const FLOWS: [EDataFlow; 2] = [eRender, eCapture];
const ICONS: [char; 2] = ['\u{E767}', '\u{E720}'];

/// Windows' own, which its settings use; it is not documented. The `_n` methods are the ones not
/// used, which keep the other in its place.
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    unsafe fn _0(&self) -> HRESULT;
    unsafe fn _1(&self) -> HRESULT;
    unsafe fn _2(&self) -> HRESULT;
    unsafe fn _3(&self) -> HRESULT;
    unsafe fn _4(&self) -> HRESULT;
    unsafe fn _5(&self) -> HRESULT;
    unsafe fn _6(&self) -> HRESULT;
    unsafe fn _7(&self) -> HRESULT;
    unsafe fn _8(&self) -> HRESULT;
    unsafe fn _9(&self) -> HRESULT;
    unsafe fn set_default_endpoint(&self, device: PCWSTR, role: ERole) -> HRESULT;
}
const POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[derive(Clone, PartialEq, Debug)]
pub struct Device {
    pub id: String,
    pub name: String,
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn id_of(device: &IMMDevice) -> Result<String> {
    let id = unsafe { device.GetId() }?;
    let text = unsafe { id.to_string() };
    unsafe { CoTaskMemFree(Some(id.0 as _)) };
    text.map_err(|_| E_POINTER.into())
}

/// Those plugged in and turned on: `eRender` for playback, `eCapture` for recording.
pub fn devices(flow: EDataFlow) -> Result<Vec<Device>> {
    unsafe {
        let all = enumerator()?.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let one = |i| -> Result<Device> {
            let device = all.Item(i)?;
            let name = device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
            Ok(Device { id: id_of(&device)?, name })
        };
        // One that cannot be read does not hide the rest.
        Ok((0..all.GetCount()?).filter_map(|i| one(i).map_err(|e| log_err("read an audio device", Err::<(), _>(e))).ok()).collect())
    }
}

fn current(flow: EDataFlow, role: ERole) -> Result<String> {
    id_of(&unsafe { enumerator()?.GetDefaultAudioEndpoint(flow, role) }?)
}

fn use_device(id: &str, roles: &[ERole]) -> Result<()> {
    let policy: IPolicyConfig = unsafe { CoCreateInstance(&POLICY_CONFIG, None, CLSCTX_ALL) }?;
    let id = HSTRING::from(id);
    roles.iter().try_for_each(|role| unsafe { policy.set_default_endpoint(PCWSTR(id.as_ptr()), *role) }.ok())
}

/// The device after the one in use, going around and passing over the ones left out.
fn next<'a>(all: &'a [Device], skipped: &[String], now: &str) -> Option<&'a Device> {
    let at = all.iter().position(|d| d.id == now).map_or(0, |i| i + 1);
    let (before, after) = all.split_at(at);
    after.iter().chain(before).find(|d| d.id != now && !skipped.contains(&d.id))
}

/// The devices the user left out, by their id: a new one counts from the start.
pub fn skipped(p: &Props) -> Vec<String> {
    p.0["properties"]["skipped"]["value"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).map(String::from).collect()
}

pub struct AudioSwitch {
    cx: Cx,
    hotkeys: [Hotkey; 2],
    skipped: Vec<String>,
    /// Also the device that calls use, which Windows keeps apart.
    calls: bool,
    sign: bool,
    place: i32,
    plate: Option<Plate>,
}

impl AudioSwitch {
    pub fn new(cx: Cx) -> Self {
        Self { cx, hotkeys: Default::default(), skipped: vec![], calls: true, sign: true, place: 1, plate: None }
    }
    fn switch(&self, flow: EDataFlow) -> Result<String> {
        let all = devices(flow)?;
        let now = current(flow, eConsole).unwrap_or_default();
        let Some(device) = next(&all, &self.skipped, &now) else {
            return Ok(tr("There is no other device to switch to", "No hay otro dispositivo al que cambiar").into());
        };
        use_device(&device.id, if self.calls { &[eConsole, eMultimedia, eCommunications] } else { &[eConsole, eMultimedia] })?;
        Ok(device.name.clone())
    }
    fn say(&mut self, icon: char, text: &str) {
        if !self.sign {
            return;
        }
        sys::kill_timer(self.cx.timer(T_FADED));
        if self.plate.is_none() {
            self.plate = Plate::new().map_err(|e| log_err("audio device sign", Err::<(), _>(e))).ok();
        }
        if let Some(p) = &self.plate {
            log_err("audio device sign", p.show(Some((icon, INK)), text, 14., self.place));
        }
        sys::set_timer(self.cx.timer(T_SIGN), crate::prefs::sign_time());
    }
}

impl Module for AudioSwitch {
    fn configure(&mut self, p: &Props) {
        self.hotkeys = [p.hotkey("playback_shortcut", keys(false, true, false, true, 0x7A)), p.hotkey("recording_shortcut", keys(false, true, false, true, 0x76))];
        self.skipped = skipped(p);
        self.calls = p.bool("calls", true);
        (self.sign, self.place) = (p.bool("sign", true), p.int("position", 1, 0..=5));
    }
    fn hotkeys(&self) -> Vec<(u8, Hotkey, bool)> {
        vec![(0, self.hotkeys[0], false), (1, self.hotkeys[1], false)]
    }
    fn event(&mut self, ev: &Event) {
        match *ev {
            Event::Hotkey { id, .. } => {
                let n = id.min(1) as usize;
                let text = self.switch(FLOWS[n]).unwrap_or_else(|e| {
                    log_err("change the audio device", Err::<(), _>(e));
                    tr("The device could not be changed", "No se pudo cambiar el dispositivo").into()
                });
                self.say(ICONS[n], &text);
            }
            Event::Timer(t) if t == self.cx.timer(T_SIGN) => {
                sys::kill_timer(t);
                if let Some(p) = &self.plate {
                    log_err("audio device sign", p.fade(200));
                    sys::set_timer(self.cx.timer(T_FADED), 250);
                }
            }
            Event::Timer(t) if t == self.cx.timer(T_FADED) => {
                sys::kill_timer(t);
                self.plate = None;
            }
            _ => {}
        }
    }
}

impl Drop for AudioSwitch {
    fn drop(&mut self) {
        sys::kill_timer(self.cx.timer(T_SIGN));
        sys::kill_timer(self.cx.timer(T_FADED));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_around_the_devices_that_count() {
        let all = ["a", "b", "c"].map(|id| Device { id: id.into(), name: id.to_uppercase() });
        let after = |skipped: &[&str], now: &str| next(&all, &skipped.iter().map(|s| s.to_string()).collect::<Vec<_>>(), now).map(|d| d.id.clone());
        assert_eq!([after(&[], "a"), after(&[], "c"), after(&["b"], "a")], [Some("b".into()), Some("a".into()), Some("c".into())]);
        // The one in use is left out, or is not there any more.
        assert_eq!([after(&["b"], "b"), after(&["a"], "gone")], [Some("c".into()), Some("b".into())]);
        assert_eq!([after(&["b", "c"], "a"), after(&["a", "b", "c"], "a")], [None, None]);
        assert_eq!(next(&[], &[], ""), None);
        let doc = serde_json::json!({"properties": {"skipped": {"value": ["b"]}}});
        assert_eq!((skipped(&Props(&doc)), skipped(&Props(&serde_json::Value::Null))), (vec!["b".to_string()], vec![]));
    }

    /// Chooses the devices already in use, so nothing changes.
    #[test]
    #[ignore = "needs audio devices"]
    fn the_real_devices_answer() {
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        for flow in FLOWS {
            let roles = [eConsole, eMultimedia, eCommunications];
            let now = roles.map(|r| current(flow, r).ok());
            let start = std::time::Instant::now();
            for (role, id) in roles.iter().zip(&now) {
                if let Some(id) = id {
                    use_device(id, &[*role]).unwrap();
                }
            }
            println!("{} devices, chosen in {:?}", devices(flow).unwrap().len(), start.elapsed());
            assert_eq!(roles.map(|r| current(flow, r).ok()), now);
        }
    }
}
