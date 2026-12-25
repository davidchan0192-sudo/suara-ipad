//! The PC side, without sockets: bytes in, replies out.
use crate::crypto::{other_code, random, Dir, Opener, Replay, Sealer};
use crate::msg::{Monitor, Msg, Token};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// No packet for this long and the iPad counts as gone.
pub const TIMEOUT: Duration = Duration::from_secs(6);

struct Peer {
    token: Token,
    session: [u8; 16],
    addr: SocketAddr,
    name: String,
    seen: Instant,
    replay: Replay,
}

pub struct Server {
    open: Opener,
    seal: Sealer,
    active: Option<Peer>,
    /// Said hello but has not proved it is live yet. A recorded Hello stops here.
    waiting: Option<Peer>,
}

#[derive(Default)]
pub struct Out {
    pub reply: Option<Vec<u8>>,
    pub audio: Option<(u32, Vec<i16>)>,
    pub joined: bool,
    pub left: bool,
    /// Someone is trying with a different pairing code.
    pub other_code: bool,
}

impl Server {
    pub fn new(code: &str) -> Self {
        Self { open: Opener::new(code, Dir::ToPc), seal: Sealer::new(code, Dir::ToPad), active: None, waiting: None }
    }

    pub fn peer(&self) -> Option<(&str, SocketAddr)> {
        self.active.as_ref().map(|p| (p.name.as_str(), p.addr))
    }

    /// Call regularly; true when the iPad just timed out.
    pub fn expired(&mut self, now: Instant) -> bool {
        let gone = self.active.as_ref().is_some_and(|p| now.duration_since(p.seen) > TIMEOUT);
        if gone {
            self.active = None;
        }
        gone
    }

    /// `trouble`: why programs here cannot hear the iPad; empty when they can.
    pub fn packet(&mut self, bytes: &[u8], from: SocketAddr, now: Instant, monitors: &[Monitor], trouble: &str) -> Out {
        let mut out = Out::default();
        let Some(o) = self.open.open(bytes) else {
            out.reply = other_code(bytes);
            out.other_code = out.reply.is_some();
            return out;
        };
        let Some(msg) = Msg::decode(&o.plain) else { return out };
        let token = match msg {
            Msg::Hello { name } => {
                // Repeated hellos of one session get the same token, so a lost Welcome costs nothing.
                let same = self.waiting.as_ref().filter(|w| w.session == o.session).map(|w| w.token);
                let token = same.unwrap_or_else(random);
                self.waiting =
                    Some(Peer { token, session: o.session, addr: from, name, seen: now, replay: Replay::default() });
                let w = Msg::Welcome {
                    token,
                    reply_to: o.session,
                    monitors: monitors.to_vec(),
                    trouble: trouble.to_string(),
                };
                out.reply = Some(self.seal.seal(&w.encode()));
                return out;
            }
            Msg::Audio { token, .. } | Msg::Ping { token } | Msg::Bye { token } => token,
            _ => return out,
        };
        let matches = |p: &Option<Peer>| p.as_ref().is_some_and(|p| p.token == token && p.session == o.session);
        if matches(&self.waiting) {
            self.active = self.waiting.take();
            out.joined = true;
        } else if !matches(&self.active) {
            return out;
        }
        let p = self.active.as_mut().expect("just checked");
        if !p.replay.fresh(o.counter) {
            return out;
        }
        p.seen = now;
        p.addr = from; // the iPad may have moved to another access point
        match msg {
            Msg::Audio { seq, pcm, .. } => out.audio = Some((seq, pcm)),
            Msg::Ping { .. } => {
                let s = Msg::Status { token, monitors: monitors.to_vec(), trouble: trouble.to_string() };
                out.reply = Some(self.seal.seal(&s.encode()))
            }
            Msg::Bye { .. } => {
                self.active = None;
                out.left = true;
            }
            _ => {}
        }
        out
    }
}