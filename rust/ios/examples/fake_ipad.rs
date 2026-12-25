//! Stands in for the iPad, through the same C interface the app uses.
//! cargo run -p suara-ios --example fake_ipad -- <host> <pairing code, or none> <seconds>
use std::ffi::CString;
use std::time::{Duration, Instant};
use suara::*;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (host, code) = (CString::new(a[1].as_str()).unwrap(), CString::new(a[2].as_str()).unwrap());
    let code = if a[2] == "none" { std::ptr::null() } else { code.as_ptr() };
    let seconds: u64 = a[3].parse().unwrap();
    unsafe {
        let link = suara_start(host.as_ptr(), 48110, code, c"Fake iPad".as_ptr());
        assert!(!link.is_null(), "malformed pairing code");
        let (start, mut sent, mut rev) = (Instant::now(), 0usize, 0);
        while start.elapsed() < Duration::from_secs(seconds) {
            // a very quiet 440 Hz tone in the uneven pieces iOS hands out
            let due = (start.elapsed().as_secs_f64() * 48_000.0) as usize;
            let pcm: Vec<i16> =
                (sent..due).map(|n| ((n as f64 * 440.0 / 48_000.0 * std::f64::consts::TAU).sin() * 60.0) as i16).collect();
            suara_push(link, pcm.as_ptr(), pcm.len());
            sent = due;
            if suara_revision(link) != rev {
                rev = suara_revision(link);
                let mut m: [SuaraMonitor; 4] = std::mem::zeroed();
                let n = suara_monitors(link, m.as_mut_ptr(), m.len());
                let mut why = [0; 256];
                suara_trouble(link, why.as_mut_ptr(), why.len());
                let why = std::ffi::CStr::from_ptr(why.as_ptr()).to_string_lossy();
                let state = ["looking", "no answer", "other code", "trouble", "ready"][suara_state(link) as usize];
                println!("{:.1}s {state} monitors={n} {why}", start.elapsed().as_secs_f32());
                for m in &m[..n.min(4)] {
                    let name = std::ffi::CStr::from_ptr(m.name.as_ptr()).to_string_lossy();
                    println!("   {} {}x{} primary={} {name}", m.index, m.width, m.height, m.primary);
                }
            }
            std::thread::sleep(Duration::from_millis(11));
        }
        suara_stop(link);
        std::thread::sleep(Duration::from_millis(600));
    }
}
