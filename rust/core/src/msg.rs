use crate::FRAME;

pub type Token = [u8; 16];

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Monitor {
    /// Sunshine's number for it: 0 is Ctrl+Alt+Shift+F1.
    pub index: u8,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Hello { name: String },
    /// `reply_to` is the session of the Hello it answers, so an old Welcome is worthless.
    /// `trouble` says in plain words why programs on the PC cannot hear the iPad; empty when they can.
    Welcome { token: Token, reply_to: [u8; 16], monitors: Vec<Monitor>, trouble: String },
    Audio { token: Token, seq: u32, pcm: Vec<i16> },
    Ping { token: Token },
    Status { token: Token, monitors: Vec<Monitor>, trouble: String },
    Bye { token: Token },
}

const NAME: usize = 60;
const TROUBLE: usize = 250;

fn put_str(out: &mut Vec<u8>, s: &str, max: usize) {
    let mut n = s.len().min(max);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    out.push(n as u8);
    out.extend_from_slice(&s.as_bytes()[..n]);
}

fn put_monitors(out: &mut Vec<u8>, m: &[Monitor]) {
    let m = &m[..m.len().min(12)];
    out.push(m.len() as u8);
    for m in m {
        out.push(m.index);
        out.extend_from_slice(&m.width.to_le_bytes());
        out.extend_from_slice(&m.height.to_le_bytes());
        out.push(m.primary as u8);
        put_str(out, &m.name, NAME);
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn id(&mut self) -> Option<[u8; 16]> {
        self.take(16)?.try_into().ok()
    }
    fn str(&mut self) -> Option<String> {
        let n = self.u8()? as usize;
        Some(std::str::from_utf8(self.take(n)?).ok()?.to_string())
    }
    fn monitors(&mut self) -> Option<Vec<Monitor>> {
        let n = self.u8()?;
        (0..n)
            .map(|_| {
                Some(Monitor {
                    index: self.u8()?,
                    width: self.u32()?,
                    height: self.u32()?,
                    primary: self.u8()? != 0,
                    name: self.str()?,
                })
            })
            .collect()
    }
}

impl Msg {
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Vec::with_capacity(32);
        match self {
            Msg::Hello { name } => {
                o.push(1);
                put_str(&mut o, name, NAME);
            }
            Msg::Welcome { token, reply_to, monitors, trouble } => {
                o.push(2);
                o.extend_from_slice(token);
                o.extend_from_slice(reply_to);
                put_monitors(&mut o, monitors);
                put_str(&mut o, trouble, TROUBLE);
            }
            Msg::Audio { token, seq, pcm } => {
                o.push(3);
                o.extend_from_slice(token);
                o.extend_from_slice(&seq.to_le_bytes());
                for s in pcm {
                    o.extend_from_slice(&s.to_le_bytes());
                }
            }
            Msg::Ping { token } => {
                o.push(4);
                o.extend_from_slice(token);
            }
            Msg::Status { token, monitors, trouble } => {
                o.push(5);
                o.extend_from_slice(token);
                put_monitors(&mut o, monitors);
                put_str(&mut o, trouble, TROUBLE);
            }
            Msg::Bye { token } => {
                o.push(6);
                o.extend_from_slice(token);
            }
        }
        o
    }

    pub fn decode(b: &[u8]) -> Option<Msg> {
        let mut r = Reader(b);
        Some(match r.u8()? {
            1 => Msg::Hello { name: r.str()? },
            // Suara 1.0 on the PC sends no trouble at the end
            2 => Msg::Welcome {
                token: r.id()?,
                reply_to: r.id()?,
                monitors: r.monitors()?,
                trouble: r.str().unwrap_or_default(),
            },
            3 => {
                let (token, seq) = (r.id()?, r.u32()?);
                let raw = r.take(FRAME * 2)?;
                Msg::Audio { token, seq, pcm: raw.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect() }
            }
            4 => Msg::Ping { token: r.id()? },
            5 => Msg::Status { token: r.id()?, monitors: r.monitors()?, trouble: r.str().unwrap_or_default() },
            6 => Msg::Bye { token: r.id()? },
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_survives_truncation() {
        let m = vec![
            Monitor { index: 0, width: 1920, height: 1080, primary: true, name: "Dell".into() },
            Monitor { index: 1, width: 2560, height: 1440, primary: false, name: "副屏".into() },
        ];
        for msg in [
            Msg::Hello { name: "iPad".into() },
            Msg::Welcome { token: [1; 16], reply_to: [2; 16], monitors: m.clone(), trouble: String::new() },
            Msg::Audio { token: [3; 16], seq: 9, pcm: (0..FRAME as i16).collect() },
            Msg::Ping { token: [4; 16] },
            Msg::Status { token: [5; 16], monitors: m, trouble: "Restart the PC.".into() },
            Msg::Bye { token: [6; 16] },
        ] {
            let b = msg.encode();
            assert_eq!(Msg::decode(&b), Some(msg));
            for n in 0..b.len() {
                match Msg::decode(&b[..n]) {
                    None => {}
                    // the shape Suara 1.0 sends
                    Some(Msg::Welcome { trouble, .. } | Msg::Status { trouble, .. }) if trouble.is_empty() => {}
                    odd => panic!("cut at {n}: {odd:?}"),
                }
            }
        }
    }

    #[test]
    fn the_longest_message_fits_in_one_packet() {
        let m = Monitor { name: "x".repeat(99), ..Default::default() };
        let w = Msg::Welcome { token: [0; 16], reply_to: [0; 16], monitors: vec![m; 30], trouble: "y".repeat(999) };
        assert!(w.encode().len() + crate::crypto::HEADER + 16 <= 1232); // IPv6 over Tailscale
    }
}