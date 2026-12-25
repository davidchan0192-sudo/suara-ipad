//! The virtual microphone: finding it, playing into it, and making it Windows' default while in use.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use suara_core::{jitter::Jitter, FRAME, RATE};
use windows::core::{interface, IUnknown, IUnknown_Vtbl, GUID, HRESULT, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

/// (what we play into, what other programs record from), by part of the name: Windows puts words
/// of its own around it, as in "Speakers (Steam Streaming Microphone)". First found, first used.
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

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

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

/// (id, name)
type Device = (String, String);

fn devices(flow: EDataFlow) -> windows::core::Result<Vec<Device>> {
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
    pub play_id: String,
    pub play_name: String,
    pub record_id: String,
    pub record_name: String,
}

/// The microphone programs get when they do not ask for a particular one.
pub fn default_name() -> Option<String> {
    let id = current(eCapture, eConsole)?;
    devices(eCapture).ok()?.into_iter().find(|d| d.0 == id).map(|d| d.1)
}

fn pick(play: &[Device], rec: &[Device], pairs: &[(&str, &str)]) -> Option<VirtualMic> {
    pairs.iter().find_map(|(p, r)| {
        let p = play.iter().find(|d| d.1.contains(p))?;
        let r = rec.iter().find(|d| d.1.contains(r))?;
        Some(VirtualMic {
            play_id: p.0.clone(),
            play_name: p.1.clone(),
            record_id: r.0.clone(),
            record_name: r.1.clone(),
        })
    })
}

pub fn find() -> Option<VirtualMic> {
    let (play, rec) = (devices(eRender).ok()?, devices(eCapture).ok()?);
    // "output|input" stands in for the virtual pair when testing on a PC without one. The same
    // output twice will do: recording from an output hears what it plays.
    let test = std::env::var("SUARA_TEST_PAIR").unwrap_or_default();
    match test.split_once('|') {
        Some(pair) => pick(&play, &[rec, play.clone()].concat(), &[pair]),
        None => pick(&play, &rec, KNOWN),
    }
}

fn is_virtual(name: &str) -> bool {
    KNOWN.iter().any(|k| name.contains(k.0) || name.contains(k.1)) || name.contains("VB-Audio")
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

fn current(flow: EDataFlow, role: ERole) -> Option<String> {
    unsafe { id_of(&enumerator().ok()?.GetDefaultAudioEndpoint(flow, role).ok()?).ok() }
}

fn choose(id: &str, role: ERole) -> windows::core::Result<()> {
    let id = wide(id);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let p: IPolicyConfig = CoCreateInstance(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)?;
        p.set_default_endpoint(PCWSTR(id.as_ptr()), role).ok()
    }
}

/// Chooses the microphone that is already chosen: changes nothing, but says whether it can.
pub fn can_switch() -> windows::core::Result<()> {
    current(eCapture, eConsole).map_or(Ok(()), |id| choose(&id, eConsole))
}

fn put_back(before: &[Option<String>], ours: &str) {
    for (role, was) in ROLES.into_iter().zip(before) {
        // If someone picked another microphone meanwhile, that choice stands.
        if let (Some(was), true) = (was, current(eCapture, role).as_deref() == Some(ours)) {
            let _ = choose(was, role);
        }
    }
    let _ = std::fs::remove_file(note());
}

/// A cable that has been the PC's loudspeaker keeps the volume it had then, even if muted.
fn open_up(m: &VirtualMic) {
    for (id, name) in [(&m.play_id, &m.play_name), (&m.record_id, &m.record_name)] {
        if !is_virtual(name) {
            continue; // the stand-in used for testing is somebody's real loudspeaker
        }
        let id = wide(id);
        let set = || unsafe {
            let v: IAudioEndpointVolume = enumerator()?.GetDevice(PCWSTR(id.as_ptr()))?.Activate(CLSCTX_ALL, None)?;
            v.SetMute(false, std::ptr::null())?;
            v.SetMasterVolumeLevelScalar(1.0, std::ptr::null())
        };
        let _: windows::core::Result<()> = set();
    }
}

/// Installing VB-CABLE can make it the PC's loudspeaker too. Then everything the PC plays would go
/// out as the iPad's voice, and the iPad would hear itself. Not put back afterwards: nobody wants it.
fn free_the_speakers(m: &VirtualMic) {
    for role in ROLES {
        if is_virtual(&m.play_name) && current(eRender, role).as_deref() == Some(&m.play_id) {
            let mut real = devices(eRender).unwrap_or_default();
            real.retain(|d| !is_virtual(&d.1));
            real.sort_by_key(|d| d.1.contains("Steam Streaming")); // silent on the PC itself: last resort
            if let Some(d) = real.first() {
                let _ = choose(&d.0, role);
            }
        }
    }
}

impl AsDefault {
    pub fn take(mic: &VirtualMic) -> Self {
        open_up(mic);
        free_the_speakers(mic);
        let before = ROLES.map(|r| current(eCapture, r).filter(|id| *id != mic.record_id));
        let lines: Vec<&str> = std::iter::once(mic.record_id.as_str())
            .chain(before.iter().map(|b| b.as_deref().unwrap_or("")))
            .collect();
        let _ = std::fs::write(note(), lines.join("\n"));
        for r in ROLES {
            let _ = choose(&mic.record_id, r);
        }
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

/// Plays the jitter buffer into the named output device until dropped. `dead` is set if Windows
/// takes the device away.
pub fn play(device: &str, jitter: Arc<Mutex<Jitter>>, dead: Arc<AtomicBool>) -> Result<cpal::Stream, String> {
    let dev = cpal::default_host()
        .output_devices()
        .map_err(|e| e.to_string())?
        .find(|d| d.name().is_ok_and(|n| n == device))
        .ok_or("The virtual microphone disappeared.")?;
    let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
    if cfg.sample_format() != cpal::SampleFormat::F32 {
        return Err(format!("{device} uses an unexpected sound format, {:?}.", cfg.sample_format()));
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
            move |_| dead.store(true, Ordering::Relaxed),
            None,
        )
        .map_err(|e| e.to_string())?;
    s.play().map_err(|e| e.to_string())?;
    Ok(s)
}

/// Sets `heard` as soon as the named microphone picks up any sound.
fn listen(device: &str, heard: Arc<AtomicBool>) -> Result<cpal::Stream, String> {
    let why = |e: String| {
        // "access denied", as a number because Windows says it in its own language
        if e.contains("-2147024891") || e.contains("os error 5)") {
            "Windows is not letting programs use a microphone. On the PC open Settings, Privacy & security, \
             Microphone, and turn on the switches there."
                .to_string()
        } else {
            format!("Windows would not open {device}: {e}")
        }
    };
    let host = cpal::default_host();
    let dev = host
        .input_devices()
        .map_err(|e| why(e.to_string()))?
        .chain(host.output_devices().map_err(|e| why(e.to_string()))?) // only when testing, see find
        .find(|d| d.name().is_ok_and(|n| n == device))
        .ok_or("The virtual microphone disappeared.")?;
    let cfg = match dev.default_input_config() {
        Err(cpal::DefaultStreamConfigError::StreamTypeNotSupported) => dev.default_output_config(),
        r => r,
    };
    let cfg = cfg.map_err(|e| why(e.to_string()))?;
    if cfg.sample_format() != cpal::SampleFormat::F32 {
        return Err(format!("{device} uses an unexpected sound format, {:?}.", cfg.sample_format()));
    }
    let hear = move |pcm: &[f32], _: &cpal::InputCallbackInfo| {
        if pcm.iter().any(|s| s.abs() > 0.004) {
            heard.store(true, Ordering::Relaxed);
        }
    };
    let s = dev.build_input_stream(&cfg.config(), hear, |_| {}, None).map_err(|e| why(e.to_string()))?;
    s.play().map_err(|e| why(e.to_string()))?;
    Ok(s)
}

/// Whether sound we play comes out where programs record. Takes up to two seconds and plays a faint
/// tone, which only a program recording from the virtual microphone at that moment could hear.
/// The error is for the PC's owner to read, and goes to the iPad too.
pub fn check(m: &VirtualMic) -> Result<(), String> {
    open_up(m);
    let heard = Arc::new(AtomicBool::new(false));
    let _ear = listen(&m.record_name, heard.clone())?;
    let jitter = Arc::new(Mutex::new(Jitter::default()));
    let _mouth = play(&m.play_name, jitter.clone(), Arc::default())?;
    let (start, mut seq) = (Instant::now(), 0u32);
    while start.elapsed() < Duration::from_secs(2) {
        while seq as u128 * 10 < start.elapsed().as_millis() + 60 {
            let tone = |i: usize| ((seq as usize * FRAME + i) as f32 * 440.0 / RATE as f32 * std::f32::consts::TAU).sin();
            let frame: Vec<i16> = (0..FRAME).map(|i| (tone(i) * 600.0) as i16).collect();
            jitter.lock().unwrap().push(seq, &frame);
            seq += 1;
        }
        if heard.load(Ordering::Relaxed) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err("The virtual microphone is installed but passes no sound on yet. Restart the PC, then open Suara there again.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(names: &[&str]) -> Vec<Device> {
        names.iter().map(|n| (format!("id of {n}"), n.to_string())).collect()
    }

    #[test]
    fn finds_the_virtual_microphones_by_the_names_windows_gives_them() {
        let speakers = "Speakers (Realtek(R) Audio)";
        let cable = ["CABLE In 16ch (VB-Audio Virtual Cable)", "CABLE Input (VB-Audio Virtual Cable)"];
        let steam = "Speakers (Steam Streaming Microphone)";
        let rec = list(&["Microphone (Webcam)", "Microphone (Steam Streaming Microphone)", "CABLE Output (VB-Audio Virtual Cable)"]);
        let both = pick(&list(&[speakers, steam, cable[0], cable[1]]), &rec, KNOWN).unwrap();
        assert_eq!((both.play_name.as_str(), both.record_name.as_str()), (cable[1], "CABLE Output (VB-Audio Virtual Cable)"));
        let m = pick(&list(&[speakers, steam]), &rec, KNOWN).unwrap();
        assert_eq!((m.play_name.as_str(), m.record_name.as_str()), (steam, "Microphone (Steam Streaming Microphone)"));
        assert_eq!(m.record_id, "id of Microphone (Steam Streaming Microphone)");
        assert!(pick(&list(&[speakers]), &rec, KNOWN).is_none());
        assert!(cable.iter().all(|c| is_virtual(c)) && is_virtual(steam) && !is_virtual(speakers));
    }
}
