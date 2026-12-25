//! Client and server over real sockets on this machine.
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use suara_core::{client::{Client, State}, crypto, jitter::Jitter, msg::Monitor, server::Server, FRAME};

struct Pc {
    stop: Arc<AtomicBool>,
    port: u16,
    jitter: Arc<Mutex<Jitter>>,
    log: Arc<Mutex<Vec<&'static str>>>,
    monitors: Arc<Mutex<Vec<Monitor>>>,
    trouble: Arc<Mutex<String>>,
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
}

fn pc(code: &str, port: u16) -> Pc {
    let s = UdpSocket::bind(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
    let port = s.local_addr().unwrap().port();
    let p = Pc { stop: Default::default(), port, jitter: Default::default(), log: Default::default(), monitors: Default::default(), trouble: Default::default(), seen: Default::default() };
    let (stop, j, log, mons, trouble, seen, mut srv) =
        (p.stop.clone(), p.jitter.clone(), p.log.clone(), p.monitors.clone(), p.trouble.clone(), p.seen.clone(), Server::new(code));
    std::thread::spawn(move || {
        let mut b = [0u8; 2048];
        while !stop.load(Ordering::Relaxed) {
            if srv.expired(Instant::now()) {
                log.lock().unwrap().push("timeout");
            }
            let Ok((n, from)) = s.recv_from(&mut b) else { continue };
            seen.lock().unwrap().push(b[..n].to_vec());
            let o = srv.packet(&b[..n], from, Instant::now(), &mons.lock().unwrap(), &trouble.lock().unwrap());
            if o.joined { log.lock().unwrap().push("joined") }
            if o.left { log.lock().unwrap().push("left") }
            if let Some(r) = o.reply { let _ = s.send_to(&r, from); }
            if let Some((q, a)) = o.audio { j.lock().unwrap().push(q, &a) }
        }
    });
    p
}

fn until(what: &str, secs: u64, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(secs), "gave up waiting: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn two() -> Vec<Monitor> {
    (0..2).map(|i| Monitor { index: i, width: 1920, height: 1080, primary: i == 0, name: format!("Screen {}", i + 1) }).collect()
}

#[test]
fn sound_and_monitors_arrive_and_goodbye_is_heard() {
    let code = crypto::new_code();
    let p = pc(&code, 0);
    let c = Client::start("127.0.0.1", p.port, &code, "iPad");
    until("connection", 3, || c.connected());
    assert!(c.monitors().is_empty());
    let rev = c.revision();
    *p.monitors.lock().unwrap() = two(); // a monitor is plugged in mid-stream
    until("new monitors", 3, || c.monitors().len() == 2);
    assert!(c.revision() > rev);
    let sent: Vec<i16> = (0..FRAME * 10).map(|i| ((i as f32 * 0.0576).sin() * 9000.0) as i16).collect();
    for part in sent.chunks(333) { c.push(part) } // iOS buffers are not our frame size
    until("sound", 3, || p.jitter.lock().unwrap().received == 10);
    let mut j = p.jitter.lock().unwrap();
    assert!((0..sent.len()).map(|_| j.pull()).eq(sent.iter().copied()));
    assert_eq!(j.lost, 0);
    drop(j);
    drop(c);
    until("goodbye", 2, || *p.log.lock().unwrap() == ["joined", "left"]);
    p.stop.store(true, Ordering::Relaxed);
}

#[test]
fn wrong_code_never_connects_and_recordings_are_useless() {
    let code = crypto::new_code();
    let p = pc(&code, 0);
    let bad = Client::start("127.0.0.1", p.port, &crypto::new_code(), "stranger");
    until("being told that the code is another one", 3, || bad.state() == State::OtherCode);
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(bad.state(), State::OtherCode);
    drop(bad);
    assert!(p.log.lock().unwrap().is_empty());
    let c = Client::start("127.0.0.1", p.port, &code, "iPad");
    until("connection", 3, || c.connected());
    c.push(&[1000; FRAME * 6]);
    until("sound", 3, || p.jitter.lock().unwrap().received == 6);
    let recorded = p.seen.lock().unwrap().clone();
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    for r in &recorded { s.send_to(r, ("127.0.0.1", p.port)).unwrap(); }
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(p.jitter.lock().unwrap().received, 6);
    assert_eq!(*p.log.lock().unwrap(), ["joined"]);
    assert!(c.connected());
    p.stop.store(true, Ordering::Relaxed);
}

#[test]
fn says_what_the_pc_is_missing() {
    let code = crypto::new_code();
    let p = pc(&code, 0);
    let why = "This PC has no virtual microphone.";
    *p.trouble.lock().unwrap() = why.into();
    let c = Client::start("127.0.0.1", p.port, &code, "iPad");
    until("the trouble", 3, || c.state() == State::Trouble);
    assert!(c.connected() && c.trouble() == why);
    p.trouble.lock().unwrap().clear(); // VB-CABLE was installed
    until("all clear", 3, || c.state() == State::Ready);
    assert_eq!(c.trouble(), "");
    p.stop.store(true, Ordering::Relaxed);
}

#[test]
fn says_when_nobody_answers() {
    let port = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(); // free again at once
    let c = Client::start("127.0.0.1", port, &crypto::new_code(), "iPad");
    let nowhere = Client::start("no-such-pc.invalid", port, &crypto::new_code(), "iPad");
    assert_eq!(c.state(), State::Looking);
    until("giving up on silence", 7, || c.state() == State::NoAnswer);
    until("giving up on a name nobody knows", 40, || nowhere.state() == State::NoAnswer);
}

#[test]
fn comes_back_after_the_pc_program_restarts() {
    let code = crypto::new_code();
    let p = pc(&code, 0);
    let c = Client::start("127.0.0.1", p.port, &code, "iPad");
    until("connection", 3, || c.connected());
    p.stop.store(true, Ordering::Relaxed);
    until("noticing", 8, || c.state() == State::NoAnswer);
    let q = pc(&code, p.port);
    until("reconnection", 8, || c.connected());
    c.push(&[1; FRAME * 4]);
    until("sound again", 3, || q.jitter.lock().unwrap().received >= 4);
    q.stop.store(true, Ordering::Relaxed);
}