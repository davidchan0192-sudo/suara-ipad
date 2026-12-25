#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Suara for Windows: takes the iPad's microphone and tells the iPad about the monitors.
mod mic;
mod monitors;
mod system;

use eframe::egui;
use socket2::{Domain, Socket, Type};
use std::io::ErrorKind;
use std::net::{Ipv6Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use suara_core::{crypto, jitter::Jitter, msg::Monitor, server::Server, PORT};

pub fn folder() -> PathBuf {
    let d = std::env::var_os("SUARA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Suara"));
    let _ = std::fs::create_dir_all(&d);
    d
}

fn code(renew: bool) -> String {
    let f = folder().join("pairing-code.txt");
    let old = std::fs::read_to_string(&f).ok().and_then(|t| crypto::parse_code(&t));
    match old {
        Some(c) if !renew => c,
        _ => {
            let c = crypto::new_code();
            let _ = std::fs::write(&f, crypto::pretty_code(&c));
            c
        }
    }
}

/// What the window shows.
#[derive(Default, Clone)]
struct State {
    peer: Option<String>,
    /// When an iPad last tried another pairing code.
    stranger: Option<Instant>,
    /// Why nothing can work at all.
    problem: Option<String>,
    /// This PC has been looked at: `mic` and `trouble` mean something.
    looked: bool,
    mic: Option<String>,
    /// Why programs here cannot hear the iPad. The iPad shows this too.
    trouble: String,
    firewall: Option<bool>,
    monitors: Vec<Monitor>,
    lost: u64,
    received: u64,
    /// The loudest sound of the last moment, 0 to 1, and when the iPad last sent any.
    level: f32,
    spoke: Option<Instant>,
}

/// ", NAME": the name the iPad's list shows. There may be another PC with a Suara open for nothing.
fn this_pc() -> String {
    std::env::var("COMPUTERNAME").map(|n| format!(", {n}")).unwrap_or_default()
}

fn recent(t: Option<Instant>, seconds: u64) -> bool {
    t.is_some_and(|t| t.elapsed() < Duration::from_secs(seconds))
}

/// Takes packets over IPv6 and over IPv4.
fn both_kinds(ip: Ipv6Addr, port: u16) -> std::io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV6, Type::DGRAM, None)?;
    s.set_only_v6(false)?;
    s.bind(&SocketAddr::from((ip, port)).into())?;
    Ok(s.into())
}

fn open_port() -> std::io::Result<UdpSocket> {
    // SUARA_BIND=127.0.0.1 keeps a test on this PC, so Windows' firewall has nothing to ask
    if let Ok(only) = std::env::var("SUARA_BIND") {
        return UdpSocket::bind((only.as_str(), PORT));
    }
    // Suara 1.0 holds the IPv4 half only, and Windows need not count that as taken below
    drop(UdpSocket::bind(("0.0.0.0", PORT))?);
    match both_kinds(Ipv6Addr::UNSPECIFIED, PORT) {
        Err(e) if e.kind() != ErrorKind::AddrInUse => UdpSocket::bind(("0.0.0.0", PORT)), // IPv6 is switched off
        r => r,
    }
}

/// Another Suara, often an older one, has the port until it is closed. This one waits for that.
/// None when this one is closed first.
fn wait_for_port(state: &Mutex<State>, stop: &AtomicBool) -> Option<UdpSocket> {
    while !stop.load(Ordering::Relaxed) {
        let problem = match open_port() {
            Ok(s) => {
                state.lock().unwrap().problem = None;
                return Some(s);
            }
            Err(e) if e.kind() == ErrorKind::AddrInUse => {
                "Another Suara is open on this PC, maybe an older one. Close that one, and this one goes on by itself.".into()
            }
            Err(e) => format!("Windows will not let Suara listen for the iPad: {e}"),
        };
        state.lock().unwrap().problem = Some(problem);
        std::thread::sleep(Duration::from_millis(300));
    }
    None
}

/// The network thread.
fn serve(sock: UdpSocket, code: &str, state: &Mutex<State>, jitter: &Mutex<Jitter>, stop: &AtomicBool) {
    let _ = sock.set_read_timeout(Some(Duration::from_millis(100)));
    let mut server = Server::new(code);
    let mut buf = [0u8; 2048];
    while !stop.load(Ordering::Relaxed) {
        server.expired(Instant::now());
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            let (looked, monitors, trouble) = {
                let s = state.lock().unwrap();
                (s.looked, s.monitors.clone(), s.trouble.clone())
            };
            if !looked {
                continue; // just started; the iPad asks again in a second
            }
            let out = server.packet(&buf[..n], from, Instant::now(), &monitors, &trouble);
            if let Some(r) = out.reply {
                let _ = sock.send_to(&r, from);
            }
            if out.joined {
                jitter.lock().unwrap().reset();
            }
            let mut s = state.lock().unwrap();
            if out.other_code {
                s.stranger = Some(Instant::now());
            }
            if let Some((seq, pcm)) = out.audio {
                let peak = pcm.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) as f32 / 32768.0;
                s.level = peak.max(s.level * 0.93);
                s.spoke = Some(Instant::now());
                drop(s);
                jitter.lock().unwrap().push(seq, &pcm);
            }
        }
        state.lock().unwrap().peer = server.peer().map(|p| p.0.to_string());
    }
    state.lock().unwrap().peer = None;
}

const NO_CABLE: &str = "The PC has no virtual microphone yet. Open Suara on the PC and click \"Install VB-CABLE\".";

/// The sound thread: looks after the virtual microphone, and owns it while an iPad is connected.
fn tend(state: &Mutex<State>, jitter: &Arc<Mutex<Jitter>>, stop: &AtomicBool) {
    let dead = Arc::new(AtomicBool::new(false));
    let mut sound: Option<(cpal::Stream, mic::AsDefault)> = None;
    let mut found: Option<mic::VirtualMic> = None;
    let mut checked: Option<(Instant, Result<(), String>)> = None;
    let mut looked: Option<Instant> = None;
    let mut wanted = false;
    while !stop.load(Ordering::Relaxed) {
        let connected = state.lock().unwrap().peer.is_some();
        let gone = dead.swap(false, Ordering::Relaxed);
        if connected != wanted || gone {
            looked = None;
        }
        wanted = connected;
        if !wanted || gone {
            sound = None;
        }
        if recent(looked, 2) {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        looked = Some(Instant::now());

        let now = mic::find();
        if now != found {
            (found, sound, checked) = (now, None, None);
        }
        let (monitors, firewall) = (monitors::list(), system::firewall_open());
        let (lost, received) = {
            let j = jitter.lock().unwrap();
            (j.lost, j.received)
        };
        {
            let mut s = state.lock().unwrap();
            s.mic = found.as_ref().map(|m| m.record_name.clone());
            (s.monitors, s.firewall, s.lost, s.received) = (monitors, firewall, lost, received);
        }
        let works = match &found {
            None => Err(NO_CABLE.to_string()),
            Some(m) => {
                let on = if wanted && sound.is_none() {
                    mic::play(&m.play_name, jitter.clone(), dead.clone())
                        .map(|s| sound = Some((s, mic::AsDefault::take(m))))
                } else {
                    Ok(())
                };
                let known = checked.as_ref().filter(|c| c.1.is_ok() || recent(Some(c.0), 10)).map(|c| c.1.clone());
                on.and_then(|_| {
                    known.unwrap_or_else(|| {
                        let r = mic::check(m);
                        checked = Some((Instant::now(), r.clone()));
                        r
                    })
                })
            }
        };
        let mut s = state.lock().unwrap();
        s.trouble = works.err().unwrap_or_default();
        s.looked = true;
    }
}

struct Running {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Running {
    fn start(code: &str, state: &Arc<Mutex<State>>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (code, state, end) = (code.to_string(), state.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let Some(sock) = wait_for_port(&state, &end) else { return };
            // Only now: another Suara that is open would lose the microphone it is using
            mic::AsDefault::recover();
            let jitter = Arc::new(Mutex::new(Jitter::default()));
            std::thread::scope(|s| {
                s.spawn(|| serve(sock, &code, &state, &jitter, &end));
                tend(&state, &jitter, &end);
            });
        });
        Self { stop, thread: Some(thread) }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join(); // puts the normal microphone back before we exit
        }
    }
}

struct App {
    code: String,
    state: Arc<Mutex<State>>,
    running: Option<Running>,
    asked: bool,
    /// How installing VB-CABLE is going; empty before it was asked for.
    cable: Arc<Mutex<String>>,
    autostart: bool,
}

const GREEN: egui::Color32 = egui::Color32::from_rgb(60, 180, 90);
const RED: egui::Color32 = egui::Color32::from_rgb(225, 90, 80);
const AMBER: egui::Color32 = egui::Color32::from_rgb(220, 150, 40);

impl App {
    fn pairing(&mut self, ui: &mut egui::Ui, s: &State) {
        ui.label("Pairing code. Type it into Suara on the iPad, once:");
        ui.label(egui::RichText::new(crypto::pretty_code(&self.code)).monospace().size(22.0));
        if s.peer.is_none() && recent(s.stranger, 5) {
            ui.colored_label(AMBER, "Your iPad found this PC but has another code. Type this one into it.");
        }
        if !self.asked {
            self.asked = ui.button("New code...").clicked();
            return;
        }
        ui.horizontal(|ui| {
            ui.label("The iPad will need the new code.");
            if ui.button("Make a new one").clicked() {
                drop(self.running.take()); // frees the port first
                self.code = code(true);
                self.running = Some(Running::start(&self.code, &self.state));
                self.asked = false;
            }
            if ui.button("Cancel").clicked() {
                self.asked = false;
            }
        });
    }

    fn microphone(&mut self, ui: &mut egui::Ui, s: &State) {
        match &s.mic {
            None if !s.looked => {
                ui.weak("Looking for the microphone...");
                return;
            }
            None => {
                ui.colored_label(AMBER, "This PC has no virtual microphone yet, so programs cannot hear the iPad.");
                let step = self.cable.lock().unwrap().clone();
                if step.is_empty() {
                    if ui.button("Install VB-CABLE").clicked() {
                        self.install_cable();
                    }
                    ui.label("A free virtual microphone, fetched from its maker, VB-Audio. Windows will ask for permission.");
                } else {
                    ui.label(step);
                    ui.hyperlink(system::CABLE_PAGE);
                }
                return;
            }
            Some(m) if s.trouble.is_empty() => ui.colored_label(GREEN, format!("Microphone ready: {m}")),
            Some(m) => {
                ui.label(format!("Microphone: {m}"));
                ui.colored_label(AMBER, &s.trouble)
            }
        };
        if s.peer.is_none() {
            ui.label("Windows uses it while the iPad is connected, then goes back to your usual one.");
        } else if recent(s.spoke, 1) {
            ui.horizontal(|ui| {
                ui.label("Speak into the iPad:");
                let loud = (s.level.max(1e-4).log10() * 20.0 + 60.0) / 60.0; // from -60 dB up
                ui.add(egui::ProgressBar::new(loud.clamp(0.0, 1.0)).desired_width(200.0).fill(GREEN));
            });
            ui.label("The bar moves when the PC hears you. In Discord, Zoom and so on, choose this microphone or \"Default\".");
        } else {
            ui.colored_label(AMBER, "The iPad's microphone is off. Tap the microphone button in the stream.");
        }
    }

    fn install_cable(&self) {
        let step = self.cable.clone();
        *step.lock().unwrap() = "Fetching VB-CABLE...".into();
        std::thread::spawn(move || {
            let now = match system::install_cable() {
                Ok(()) => "In the window that opened, click \"Install Driver\". Then restart this PC and open Suara again.".into(),
                Err(e) => format!("That did not work ({e}). You can install it from its page, then restart this PC:"),
            };
            *step.lock().unwrap() = now;
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let s = self.state.lock().unwrap().clone();
        ctx.request_repaint_after(Duration::from_millis(if s.peer.is_some() { 60 } else { 500 }));
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.style_mut().spacing.item_spacing.y = 8.0;
                ui.horizontal(|ui| {
                    ui.heading("Suara");
                    ui.weak(env!("CARGO_PKG_VERSION"));
                });
                if let Some(p) = &s.problem {
                    ui.colored_label(RED, p);
                    return;
                }
                match &s.peer {
                    Some(n) => ui.colored_label(GREEN, format!("Connected to {n}")),
                    None => ui.label(format!("Waiting for your iPad. Start a stream on it from this PC{}.", this_pc())),
                };
                if s.firewall == Some(false) && s.peer.is_none() {
                    ui.colored_label(AMBER, "Windows Firewall keeps the iPad out.");
                    if ui.button("Let the iPad in").clicked() {
                        system::ask_to_let_in();
                    }
                }
                ui.separator();
                self.pairing(ui, &s);
                ui.separator();
                self.microphone(ui, &s);
                ui.separator();
                ui.label(match s.monitors.len() {
                    0 => "Monitors: none found".to_string(),
                    1 => "Monitors: 1 (the iPad shows its switcher from 2 up)".to_string(),
                    n => format!("Monitors: {n}"),
                });
                for m in &s.monitors {
                    let main = if m.primary { ", main" } else { "" };
                    ui.label(format!("   {}. {} ({} x {}{main})", m.index + 1, m.name, m.width, m.height));
                }
                if s.received > 0 {
                    ui.weak(format!("Sound packets: {} received, {} lost", s.received, s.lost));
                }
                ui.separator();
                if ui.checkbox(&mut self.autostart, "Open Suara when I sign in to Windows").changed() {
                    system::start_with_windows(self.autostart);
                }
            });
        });
    }
}

/// Runs without a window and prints what changes. For testing.
fn headless(seconds: u64, state: &Mutex<State>) {
    let (start, mut last) = (Instant::now(), String::new());
    while start.elapsed() < Duration::from_secs(seconds) {
        let s = state.lock().unwrap().clone();
        let now = format!(
            "peer={:?} stranger={} mic={:?} trouble={:?} problem={:?} firewall={:?} monitors={} received={} lost={} level={:.3} default={:?}",
            s.peer, recent(s.stranger, 5), s.mic, s.trouble, s.problem, s.firewall, s.monitors.len(), s.received, s.lost, s.level,
            mic::default_name()
        );
        if now != last {
            println!("{:5.1}s {now}", start.elapsed().as_secs_f32());
            last = now;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn check() {
    let m = mic::find();
    println!("virtual microphone: {m:?}\ndefault microphone: {:?}", mic::default_name());
    println!("can switch the default: {:?}", mic::can_switch());
    println!("sound comes through: {:?}", m.map(|m| mic::check(&m)));
    println!("firewall lets the iPad in: {:?}", system::firewall_open());
    monitors::list().iter().for_each(|m| println!("{m:?}"));
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    if has("--let-in") {
        std::process::exit(!system::let_in() as i32);
    }
    monitors::real_sizes();
    if has("--check") {
        return check();
    }
    let state = Arc::new(Mutex::new(State::default()));
    let code = code(false);
    let running = Some(Running::start(&code, &state));
    if let Some(i) = args.iter().position(|a| a == "--headless") {
        headless(args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(20), &state);
        drop(running);
        println!("after closing: default={:?}", mic::default_name());
        return;
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../icon.png")).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([480.0, 560.0]).with_title("Suara").with_icon(icon),
        ..Default::default()
    };
    let autostart = system::starts_with_windows();
    let app = App { code: code.clone(), state: state.clone(), running, asked: false, cable: Arc::default(), autostart };
    let minimized = has("--minimized");
    let window = eframe::run_native(
        "Suara",
        options,
        Box::new(move |cc| {
            for (theme, gray) in [(egui::Theme::Dark, 210), (egui::Theme::Light, 40)] {
                cc.egui_ctx.style_mut_of(theme, |s| {
                    s.visuals.override_text_color = Some(egui::Color32::from_gray(gray)); // easier to read
                });
            }
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(minimized));
            Ok(Box::new(app))
        }),
    );
    if window.is_err() {
        // No graphics driver the window can be drawn with: everything else still works.
        let _running = Running::start(&code, &state);
        std::thread::sleep(Duration::from_secs(4));
        let s = state.lock().unwrap().clone();
        let missing = s.problem.unwrap_or(s.trouble);
        system::message(&format!(
            "Suara is running. Pairing code for the iPad:\n\n{}\n\n{missing}\n\nLeave this message open: closing it closes Suara.",
            crypto::pretty_code(&code)
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    /// What open_port uses, kept on this PC: the iPad mostly comes over IPv4.
    #[test]
    fn hears_and_answers_an_ipad_on_ipv4() {
        let here = Ipv4Addr::LOCALHOST;
        let pc = both_kinds(here.to_ipv6_mapped(), 0).unwrap();
        let pad = UdpSocket::bind((here, 0)).unwrap();
        pad.connect((here, pc.local_addr().unwrap().port())).unwrap();
        for s in [&pc, &pad] {
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        }
        let mut b = [0; 8];
        pad.send(b"hello").unwrap();
        let (n, from) = pc.recv_from(&mut b).unwrap();
        assert_eq!(&b[..n], b"hello");
        pc.send_to(b"welcome", from).unwrap();
        let n = pad.recv(&mut b).unwrap();
        assert_eq!(&b[..n], b"welcome");
    }
}
