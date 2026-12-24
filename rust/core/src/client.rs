//! The iPad side: says hello, keeps the link alive, sends the microphone, learns the monitors.
use crate::crypto::{Dir, Opener, Sealer};
use crate::msg::{Monitor, Msg, Token};
use crate::FRAME;
use std::net::{ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(200);
const PING: Duration = Duration::from_secs(1);
const SILENT: Duration = Duration::from_secs(5);

struct Link {
    seal: Sealer,
    sock: Option<UdpSocket>,
    token: Option<Token>,
    seq: u32,
    pending: Vec<i16>,
}

impl Link {
    fn send(&mut self, msg: &Msg) {
        let packet = self.seal.seal(&msg.encode());
        if let Some(s) = &self.sock {
            let _ = s.send(&packet); // a lost packet is normal; silence is what triggers recovery
        }
    }
}

struct Shared {
    link: Mutex<Link>,
    monitors: Mutex<Vec<Monitor>>,
    /// Goes up whenever the monitor list changes, so the app redraws only then.
    revision: AtomicU32,
    connected: AtomicBool,
    stop: AtomicBool,
}

pub struct Client {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Client {
    pub fn start(host: &str, port: u16, code: &str, name: &str) -> Self {
        let shared = Arc::new(Shared {
            link: Mutex::new(Link {
                seal: Sealer::new(code, Dir::ToPc),
                sock: None,
                token: None,
                seq: 0,
                pending: Vec::with_capacity(FRAME * 2),
            }),
            monitors: Mutex::new(Vec::new()),
            revision: AtomicU32::new(0),
            connected: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        });
        let (s, host, code, name) = (shared.clone(), host.to_string(), code.to_string(), name.to_string());
        let thread = std::thread::spawn(move || run(&s, &host, port, &code, &name));
        Self { shared, thread: Some(thread) }
    }

    /// 48 kHz mono, any length. Dropped while there is no PC to hear it.
    pub fn push(&self, pcm: &[i16]) {
        let mut l = self.shared.link.lock().unwrap();
        let Some(token) = l.token else {
            l.pending.clear();
            return;
        };
        l.pending.extend_from_slice(pcm);
        while l.pending.len() >= FRAME {
            let frame: Vec<i16> = l.pending.drain(..FRAME).collect();
            let seq = l.seq;
            l.seq = seq.wrapping_add(1);
            l.send(&Msg::Audio { token, seq, pcm: frame });
        }
    }

    pub fn connected(&self) -> bool {
        self.shared.connected.load(Ordering::Relaxed)
    }
    pub fn revision(&self) -> u32 {
        self.shared.revision.load(Ordering::Relaxed)
    }
    pub fn monitors(&self) -> Vec<Monitor> {
        self.shared.monitors.lock().unwrap().clone()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let mut l = self.shared.link.lock().unwrap();
        if let Some(token) = l.token.take() {
            l.send(&Msg::Bye { token });
        }
    }
}

fn open_socket(host: &str, port: u16) -> Option<UdpSocket> {
    let addr = (host, port).to_socket_addrs().ok()?.next()?;
    let s = UdpSocket::bind(if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" }).ok()?;
    s.connect(addr).ok()?;
    s.set_read_timeout(Some(TICK)).ok()?;
    voice_priority(&s);
    Some(s)
}

/// Wi-Fi sends voice ahead of the video stream's traffic instead of queueing behind it.
#[cfg(target_vendor = "apple")]
fn voice_priority(s: &UdpSocket) {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn setsockopt(fd: i32, level: i32, name: i32, value: *const std::ffi::c_void, len: u32) -> i32;
    }
    const SOL_SOCKET: i32 = 0xffff;
    const SO_NET_SERVICE_TYPE: i32 = 0x1116;
    const NET_SERVICE_TYPE_VO: i32 = 4;
    let v = NET_SERVICE_TYPE_VO;
    unsafe { setsockopt(s.as_raw_fd(), SOL_SOCKET, SO_NET_SERVICE_TYPE, (&v as *const i32).cast(), 4) };
}
#[cfg(not(target_vendor = "apple"))]
fn voice_priority(_: &UdpSocket) {}

fn run(sh: &Shared, host: &str, port: u16, code: &str, name: &str) {
    let opener = Opener::new(code, Dir::ToPad);
    let mut rx: Option<UdpSocket> = None;
    let mut last_sent = Instant::now() - PING;
    let mut last_heard = Instant::now();
    let mut pc: Option<([u8; 16], u64)> = None; // its session and newest counter
    let mut buf = [0u8; 2048];

    while !sh.stop.load(Ordering::Relaxed) {
        if rx.is_none() {
            // Also after the iPad changed network or slept: a new socket, a new session.
            let s = open_socket(host, port);
            let mut l = sh.link.lock().unwrap();
            l.seal = Sealer::new(code, Dir::ToPc);
            l.token = None;
            l.seq = 0;
            l.sock = s.as_ref().and_then(|s| s.try_clone().ok());
            drop(l);
            rx = s;
            pc = None;
            last_heard = Instant::now();
            if rx.is_none() {
                std::thread::sleep(PING);
                continue;
            }
        }
        if last_sent.elapsed() >= PING {
            last_sent = Instant::now();
            let mut l = sh.link.lock().unwrap();
            let msg = match l.token {
                Some(token) => Msg::Ping { token },
                None => Msg::Hello { name: name.to_string() },
            };
            l.send(&msg);
        }
        if let Ok(n) = rx.as_ref().unwrap().recv(&mut buf) {
            if let Some(o) = opener.open(&buf[..n]) {
                let mut news = None;
                match Msg::decode(&o.plain) {
                    Some(Msg::Welcome { token, reply_to, monitors }) => {
                        let mut l = sh.link.lock().unwrap();
                        if reply_to == l.seal.session && l.token.is_none() {
                            l.token = Some(token);
                            l.send(&Msg::Ping { token }); // proves to the PC that this is live
                            pc = Some((o.session, o.counter));
                            news = Some(monitors);
                        }
                    }
                    Some(Msg::Status { token, monitors }) => {
                        let newer = pc.is_some_and(|(s, c)| s == o.session && o.counter > c);
                        if newer && sh.link.lock().unwrap().token == Some(token) {
                            pc = Some((o.session, o.counter));
                            news = Some(monitors);
                        }
                    }
                    _ => {}
                }
                if let Some(m) = news {
                    last_heard = Instant::now();
                    let was = sh.connected.swap(true, Ordering::Relaxed);
                    let mut cur = sh.monitors.lock().unwrap();
                    if !was || *cur != m {
                        *cur = m;
                        sh.revision.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        } else if !sh.connected.load(Ordering::Relaxed) {
            // On Windows and iOS a closed port makes recv fail at once instead of timing out.
            std::thread::sleep(Duration::from_millis(20));
        }
        if last_heard.elapsed() > SILENT {
            if sh.connected.swap(false, Ordering::Relaxed) {
                sh.revision.fetch_add(1, Ordering::Relaxed);
            }
            rx = None;
        }
    }
}