//! The virtual microphone: finding it, playing into it, and making it Windows' default while in use.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use suara_core::{jitter::Jitter, RATE};
use windows::core::{interface, IUnknown, IUnknown_Vtbl, GUID, HRESULT, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

/// (what we play into, what other programs record from)
const KNOWN: &[(&str, &str)] = &[
    ("CABLE Input", "CABLE Output"),
    ("Steam Streaming Microphone", "Steam Streaming Microphone"),
    ("Virtual Mic", "Virtual Mic"),
];

// Undocumented, unchanged since Windows 7, and what every "switch audio device" tool uses:
// Windows has no public call for setting the default device. Only the last method is called;
// the ones before it are there to keep its place in the table.
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn get_mix_format(&self) -> HRESULT;
    fn get_device_format(&self) -> HRESULT;
    fn reset_device_format(&self) -> HRESULT;
    fn set_device_format(&self) -> HRESULT;
    fn get_processing_period(&self) -> HRESULT;
    fn set_processing_period(&self) -> HRESULT;
    fn get_share_mode(&self) -> HRESULT;
    fn set_share_mode(&self) -> HRESULT;
    fn get_property_value(&self) -> HRESULT;
    fn set_property_value(&self) -> HRESULT;
    fn set_default_endpoint(&self, id: PCWSTR, role: ERole) -> HRESULT;
}
const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const ROLES: [ERole; 3] = [eConsole, eMultimedia, eCommunications];

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // harmless when already done
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }
}

fn id_of(d: &IMMDevice) -> windows::core::Result<String> {
    unsafe {
        let p = d.GetId()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        Ok(s)
    }
}

fn devices(flow: EDataFlow) -> windows::core::Result<Vec<(String, String)>> {
    unsafe {
        let all = enumerator()?.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
        let mut out = Vec::new();
        for i in 0..all.GetCount()? {
            let d = all.Item(i)?;
            let name = d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
            out.push((id_of(&d)?, name));
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VirtualMic {
    pub play_name: String,
    pub record_id: String,
    pub record_name: String,
}

/// The microphone programs get when they do not ask for a particular one.
pub fn default_name() -> Option<String> {
    let id = current(eConsole)?;
    devices(eCapture).ok()?.into_iter().find(|d| d.0 == id).map(|d| d.1)
}

pub fn find() -> Option<VirtualMic> {
    let (play, rec) = (devices(eRender).ok()?, devices(eCapture).ok()?);
    // "output|input" stands in for the virtual pair when testing on a PC without one
    let test = std::env::var("SUARA_TEST_PAIR").unwrap_or_default();
    let test = test.split_once('|');
    test.iter().chain(KNOWN).find_map(|(p, r)| {
        let p = play.iter().find(|d| d.1.starts_with(p))?;
        let r = rec.iter().find(|d| d.1.starts_with(r))?;
        Some(VirtualMic { play_name: p.1.clone(), record_id: r.0.clone(), record_name: r.1.clone() })
    })
}

/// While this lives, the virtual microphone is Windows' default one; dropping it puts back
/// whatever was chosen before. Also written to disk, so a crash does not leave it switched.
pub struct AsDefault {
    before: [Option<String>; 3],
    ours: String,
}

fn note() -> PathBuf {
    crate::folder().join("previous-microphone.txt")
}

fn current(role: ERole) -> Option<String> {
    unsafe { id_of(&enumerator().ok()?.GetDefaultAudioEndpoint(eCapture, role).ok()?).ok() }
}

fn choose(id: &str, role: ERole) {
    let w: Vec<u16> = id.encode_utf16().chain([0]).collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Ok(p) = CoCreateInstance::<_, IPolicyConfig>(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) {
            let _ = p.set_default_endpoint(PCWSTR(w.as_ptr()), role);
        }
    }
}

fn put_back(before: &[Option<String>], ours: &str) {
    for (role, was) in ROLES.into_iter().zip(before) {
        // If someone picked another microphone meanwhile, that choice stands.
        if let (Some(was), true) = (was, current(role).as_deref() == Some(ours)) {
            choose(was, role);
        }
    }
    let _ = std::fs::remove_file(note());
}

impl AsDefault {
    pub fn take(mic: &VirtualMic) -> Self {
        let before = ROLES.map(|r| current(r).filter(|id| *id != mic.record_id));
        let lines: Vec<&str> = std::iter::once(mic.record_id.as_str())
            .chain(before.iter().map(|b| b.as_deref().unwrap_or("")))
            .collect();
        let _ = std::fs::write(note(), lines.join("\n"));
        ROLES.iter().for_each(|r| choose(&mic.record_id, *r));
        Self { before, ours: mic.record_id.clone() }
    }

    /// After a crash or power cut.
    pub fn recover() {
        if let Ok(t) = std::fs::read_to_string(note()) {
            let l: Vec<&str> = t.split('\n').collect();
            let before: Vec<_> = l[1..].iter().map(|s| (!s.is_empty()).then(|| s.to_string())).collect();
            put_back(&before, l[0]);
        }
    }
}

impl Drop for AsDefault {
    fn drop(&mut self) {
        put_back(&self.before, &self.ours);
    }
}

/// Plays the jitter buffer into the named output device until dropped.
pub fn play(device: &str, jitter: Arc<Mutex<Jitter>>) -> Result<cpal::Stream, String> {
    let dev = cpal::default_host()
        .output_devices()
        .map_err(|e| e.to_string())?
        .find(|d| d.name().is_ok_and(|n| n == device))
        .ok_or("the virtual microphone disappeared")?;
    let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
    if cfg.sample_format() != cpal::SampleFormat::F32 {
        return Err(format!("unexpected sound format {:?}", cfg.sample_format()));
    }
    let channels = cfg.channels() as usize;
    let step = RATE as f64 / cfg.sample_rate().0 as f64;
    let (mut at, mut a, mut b) = (0.0f64, 0.0f32, 0.0f32);
    let s = dev
        .build_output_stream(
            &cfg.config(),
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let mut j = jitter.lock().unwrap();
                for frame in out.chunks_mut(channels) {
                    // Straight copy at 48 kHz; linear in between for devices set to 44.1 or 96.
                    while at >= 1.0 {
                        a = b;
                        b = j.pull() as f32 / 32768.0;
                        at -= 1.0;
                    }
                    frame.fill(a + (b - a) * at as f32);
                    at += step;
                }
            },
            |_| {},
            None,
        )
        .map_err(|e| e.to_string())?;
    s.play().map_err(|e| e.to_string())?;
    Ok(s)
}
