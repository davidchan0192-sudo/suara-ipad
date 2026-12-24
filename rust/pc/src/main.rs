#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Suara for Windows: takes the iPad's microphone and tells the iPad about the monitors.
mod mic;
mod monitors;

use eframe::egui;
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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

#[derive(Default, Clone)]
struct State {
    peer: Option<String>,
    mic: Option<String>,
    problem: Option<String>,
    monitors: Vec<Monitor>,
    lost: u64,
    received: u64,
}

type Sound = (cpal::Stream, mic::AsDefault);

/// The network thread. Owns the virtual microphone while an iPad is connected.
fn serve(code: String, state: Arc<Mutex<State>>, stop: Arc<AtomicBool>) {
    // SUARA_BIND=127.0.0.1 keeps a test on this PC, so Windows' firewall has nothing to ask
    let bind = std::env::var("SUARA_BIND").unwrap_or("0.0.0.0".into());
    let sock = match UdpSocket::bind((bind.as_str(), PORT)) {
        Ok(s) => s,
        Err(e) => {
            state.lock().unwrap().problem = Some(format!("Port {PORT} is in use. Is Suara already open? ({e})"));
            return;
        }
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(100)));
    let mut server = Server::new(&code);
    let jitter = Arc::new(Mutex::new(Jitter::default()));
    let mut sound: Option<Sound> = None;
    let mut looked: Option<Instant> = None;
    let mut buf = [0u8; 2048];
    while !stop.load(Ordering::Relaxed) {
        if looked.map_or(true, |t| t.elapsed() > Duration::from_secs(2)) {
            looked = Some(Instant::now());
            let found = mic::find();
            let mons = monitors::list();
            if let (Some(m), true, true) = (&found, server.peer().is_some(), sound.is_none()) {
                sound = start_sound(m, &jitter, &state); // the cable was installed mid-stream
            }
            let (lost, received) = {
                let j = jitter.lock().unwrap();
                (j.lost, j.received)
            };
            let mut s = state.lock().unwrap();
            s.mic = found.map(|m| m.record_name);
            s.monitors = mons;
            (s.lost, s.received) = (lost, received);
        }
        let mut over = server.expired(Instant::now());
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            let mons = state.lock().unwrap().monitors.clone();
            let out = server.packet(&buf[..n], from, Instant::now(), &mons);
            if let Some(r) = out.reply {
                let _ = sock.send_to(&r, from);
            }
            if out.joined {
                jitter.lock().unwrap().reset();
                if sound.is_none() {
                    sound = mic::find().and_then(|m| start_sound(&m, &jitter, &state));
                }
            }
            if let Some((seq, pcm)) = out.audio {
                jitter.lock().unwrap().push(seq, &pcm);
            }
            over |= out.left;
        }
        if over {
            sound = None;
        }
        state.lock().unwrap().peer = server.peer().map(|p| p.0.to_string());
    }
}

fn start_sound(m: &mic::VirtualMic, j: &Arc<Mutex<Jitter>>, state: &Mutex<State>) -> Option<Sound> {
    let r = mic::play(&m.play_name, j.clone());
    state.lock().unwrap().problem = r.as_ref().err().cloned();
    Some((r.ok()?, mic::AsDefault::take(m)))
}

struct Running {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Running {
    fn start(code: &str, state: &Arc<Mutex<State>>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (c, st, sp) = (code.to_string(), state.clone(), stop.clone());
        Self { stop, thread: Some(std::thread::spawn(move || serve(c, st, sp))) }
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
}

const GREEN: egui::Color32 = egui::Color32::from_rgb(60, 180, 90);
const RED: egui::Color32 = egui::Color32::from_rgb(225, 90, 80);
const AMBER: egui::Color32 = egui::Color32::from_rgb(220, 150, 40);

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(500));
        let s = self.state.lock().unwrap().clone();
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.style_mut().spacing.item_spacing.y = 8.0;
            ui.heading("Suara");
            match &s.peer {
                Some(n) => ui.colored_label(GREEN, format!("Connected to {n}")),
                None => ui.label("Waiting for your iPad"),
            };
            if let Some(p) = &s.problem {
                ui.colored_label(RED, p);
            }
            ui.separator();
            ui.label("Pairing code. Type it into Suara on the iPad, once:");
            ui.label(egui::RichText::new(crypto::pretty_code(&self.code)).monospace().size(22.0));
            if self.asked {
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
            } else if ui.button("New code...").clicked() {
                self.asked = true;
            }
            ui.separator();
            match &s.mic {
                Some(m) => {
                    ui.label(format!("Microphone: {m}"));
                    ui.weak("Windows uses it while the iPad is connected, then goes back to your usual one.");
                }
                None => {
                    ui.colored_label(AMBER, "No virtual microphone found.");
                    ui.label("Install VB-CABLE, then restart the PC:");
                    ui.hyperlink("https://vb-audio.com/Cable/");
                }
            }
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
        });
    }
}

/// Runs without a window and prints what changes. For testing.
fn headless(seconds: u64, state: &Mutex<State>) {
    let (start, mut last) = (Instant::now(), String::new());
    while start.elapsed() < Duration::from_secs(seconds) {
        let s = state.lock().unwrap().clone();
        let now = format!(
            "peer={:?} mic={:?} problem={:?} monitors={} received={} lost={} default={:?}",
            s.peer, s.mic, s.problem, s.monitors.len(), s.received, s.lost, mic::default_name()
        );
        if now != last {
            println!("{:5.1}s {now}", start.elapsed().as_secs_f32());
            last = now;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn main() {
    monitors::real_sizes();
    mic::AsDefault::recover();
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--check") {
        println!("virtual microphone: {:?}\ndefault microphone: {:?}", mic::find(), mic::default_name());
        monitors::list().iter().for_each(|m| println!("{m:?}"));
        return;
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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([440.0, 430.0]).with_title("Suara"),
        ..Default::default()
    };
    let app = App { code, state, running, asked: false };
    let _ = eframe::run_native("Suara", options, Box::new(|_| Ok(Box::new(app))));
}
