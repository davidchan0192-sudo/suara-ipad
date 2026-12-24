//! C interface for the iPad app; see include/suara.h.
use std::ffi::{c_char, CStr};
use suara_core::{client::Client, crypto};

#[repr(C)]
pub struct SuaraMonitor {
    pub index: u8,
    pub primary: bool,
    pub width: u32,
    pub height: u32,
    pub name: [c_char; 64],
}

unsafe fn text<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    CStr::from_ptr(p).to_str().ok()
}

#[no_mangle]
pub unsafe extern "C" fn suara_code_ok(code: *const c_char) -> bool {
    text(code).and_then(crypto::parse_code).is_some()
}

#[no_mangle]
pub unsafe extern "C" fn suara_start(host: *const c_char, port: u16, code: *const c_char, name: *const c_char) -> *mut Client {
    let (Some(host), Some(code)) = (text(host), text(code).and_then(crypto::parse_code)) else {
        return std::ptr::null_mut();
    };
    Box::into_raw(Box::new(Client::start(host, port, &code, text(name).unwrap_or("iPad"))))
}

#[no_mangle]
pub unsafe extern "C" fn suara_stop(link: *mut Client) {
    if !link.is_null() {
        let link = Box::from_raw(link);
        // Stopping waits for the network thread, which may be looking up a name: not on the caller's time.
        std::thread::spawn(move || drop(link));
    }
}

#[no_mangle]
pub unsafe extern "C" fn suara_push(link: *mut Client, pcm: *const i16, count: usize) {
    if let (Some(l), false) = (link.as_ref(), pcm.is_null()) {
        l.push(std::slice::from_raw_parts(pcm, count));
    }
}

#[no_mangle]
pub unsafe extern "C" fn suara_connected(link: *const Client) -> bool {
    link.as_ref().is_some_and(|l| l.connected())
}

#[no_mangle]
pub unsafe extern "C" fn suara_revision(link: *const Client) -> u32 {
    link.as_ref().map_or(0, |l| l.revision())
}

#[no_mangle]
pub unsafe extern "C" fn suara_monitors(link: *const Client, out: *mut SuaraMonitor, max: usize) -> usize {
    let Some(l) = link.as_ref() else { return 0 };
    let all = l.monitors();
    if !out.is_null() {
        for (i, m) in all.iter().take(max).enumerate() {
            let mut name = [0 as c_char; 64];
            for (d, s) in name[..63].iter_mut().zip(m.name.bytes()) {
                *d = s as c_char; // the protocol keeps names to 60 bytes on a character boundary
            }
            out.add(i).write(SuaraMonitor { index: m.index, primary: m.primary, width: m.width, height: m.height, name });
        }
    }
    all.len()
}

#[no_mangle]
pub extern "C" fn suara_reconnect_delay_ms(attempt: u32) -> u32 {
    suara_core::reconnect_delay_ms(attempt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bad_input_is_refused_not_crashed_on() {
        unsafe {
            assert!(!suara_code_ok(std::ptr::null()));
            assert!(suara_start(c"127.0.0.1".as_ptr(), 9, c"nope".as_ptr(), std::ptr::null()).is_null());
            assert!(!suara_connected(std::ptr::null()));
            assert_eq!(suara_monitors(std::ptr::null(), std::ptr::null_mut(), 3), 0);
            suara_push(std::ptr::null_mut(), std::ptr::null(), 5);
            suara_stop(std::ptr::null_mut());
            let l = suara_start(c"127.0.0.1".as_ptr(), 9, c"0000-0000-0000-0000".as_ptr(), std::ptr::null());
            assert!(!l.is_null() && !suara_connected(l));
            suara_push(l, [0i16; 700].as_ptr(), 700);
            suara_stop(l);
        }
    }
}