use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 4] = b"SUA1";
/// magic + session + counter
pub const HEADER: usize = 4 + 16 + 8;
// No I, L, O or U: they are misread.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
pub const CODE_LEN: usize = 16;

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("the system random source failed");
    b
}

/// 16 characters, 80 bits: too many to guess even from recorded traffic.
pub fn new_code() -> String {
    random::<CODE_LEN>().iter().map(|b| ALPHABET[(b & 31) as usize] as char).collect()
}

/// `ABCD-EFGH-...` for reading aloud and typing.
pub fn pretty_code(code: &str) -> String {
    code.as_bytes().chunks(4).map(|c| std::str::from_utf8(c).unwrap_or("")).collect::<Vec<_>>().join("-")
}

/// Accepts what people type: lower case, spaces, dashes, O for 0, I or L for 1.
pub fn parse_code(typed: &str) -> Option<String> {
    let mut out = String::new();
    for c in typed.chars() {
        let c = match c.to_ascii_uppercase() {
            ' ' | '-' | '\t' | '\r' | '\n' => continue,
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        if !c.is_ascii() || !ALPHABET.contains(&(c as u8)) {
            return None;
        }
        out.push(c);
    }
    (out.len() == CODE_LEN).then_some(out)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    ToPc,
    ToPad,
}

fn cipher(code: &str, dir: Dir) -> XChaCha20Poly1305 {
    let mut h = Sha256::new();
    h.update(b"suara v1 ");
    h.update(match dir {
        Dir::ToPc => b"to-pc ",
        Dir::ToPad => b"to-pad",
    });
    h.update(code.as_bytes());
    XChaCha20Poly1305::new(&h.finalize())
}

/// Encrypts one direction. Every sender picks a random session, so a nonce never repeats.
pub struct Sealer {
    cipher: XChaCha20Poly1305,
    pub session: [u8; 16],
    counter: u64,
}

impl Sealer {
    pub fn new(code: &str, dir: Dir) -> Self {
        Self { cipher: cipher(code, dir), session: random(), counter: 0 }
    }

    pub fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
        self.counter += 1;
        let mut out = Vec::with_capacity(HEADER + plain.len() + 16);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&self.session);
        out.extend_from_slice(&self.counter.to_le_bytes());
        let sealed = self
            .cipher
            .encrypt(XNonce::from_slice(&out[4..HEADER]), Payload { msg: plain, aad: MAGIC })
            .expect("encrypting a small packet cannot fail");
        out.extend_from_slice(&sealed);
        out
    }
}

/// The PC's answer to a packet sealed with another pairing code: "Suara is here", nothing more.
/// It repeats the packet's session, so only whoever sent the packet can tell it is meant for them.
const OTHER_CODE: &[u8; 4] = b"SUA0";

pub fn other_code(packet: &[u8]) -> Option<Vec<u8>> {
    (packet.len() >= HEADER + 16 && &packet[..4] == MAGIC).then(|| [&OTHER_CODE[..], &packet[4..20]].concat())
}

pub fn is_other_code(packet: &[u8], session: &[u8; 16]) -> bool {
    packet.len() == 20 && &packet[..4] == OTHER_CODE && &packet[4..] == session
}

pub struct Opened {
    pub session: [u8; 16],
    pub counter: u64,
    pub plain: Vec<u8>,
}

pub struct Opener(XChaCha20Poly1305);

impl Opener {
    pub fn new(code: &str, dir: Dir) -> Self {
        Self(cipher(code, dir))
    }

    /// None for anything not sealed with the same pairing code.
    pub fn open(&self, packet: &[u8]) -> Option<Opened> {
        if packet.len() < HEADER + 16 || &packet[..4] != MAGIC {
            return None;
        }
        let nonce = XNonce::from_slice(&packet[4..HEADER]);
        let plain = self.0.decrypt(nonce, Payload { msg: &packet[HEADER..], aad: MAGIC }).ok()?;
        Some(Opened {
            session: packet[4..20].try_into().ok()?,
            counter: u64::from_le_bytes(packet[20..28].try_into().ok()?),
            plain,
        })
    }
}

/// Refuses a packet seen before, while letting Wi-Fi deliver them slightly out of order.
#[derive(Default)]
pub struct Replay {
    top: u64,
    seen: u64,
}

impl Replay {
    pub fn fresh(&mut self, counter: u64) -> bool {
        if counter > self.top {
            let by = counter - self.top;
            self.seen = if by >= 64 { 0 } else { self.seen << by };
            self.seen |= 1;
            self.top = counter;
            return true;
        }
        let back = self.top - counter;
        if back >= 64 || self.seen & (1 << back) != 0 {
            return false;
        }
        self.seen |= 1 << back;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        let c = new_code();
        assert_eq!(parse_code(&pretty_code(&c).to_lowercase()), Some(c));
        assert_eq!(parse_code("oil0-0000-0000-0000").as_deref(), Some("0110000000000000"));
        assert_eq!(parse_code("too short"), None);
        assert_eq!(parse_code("UUUU-0000-0000-0000"), None);
    }

    #[test]
    fn only_the_right_code_and_direction_open() {
        let (a, b) = (new_code(), new_code());
        let mut p = Sealer::new(&a, Dir::ToPc).seal(b"hello");
        assert_eq!(Opener::new(&a, Dir::ToPc).open(&p).unwrap().plain, b"hello");
        assert!(Opener::new(&b, Dir::ToPc).open(&p).is_none());
        assert!(Opener::new(&a, Dir::ToPad).open(&p).is_none());
        *p.last_mut().unwrap() ^= 1;
        assert!(Opener::new(&a, Dir::ToPc).open(&p).is_none());
        for n in 0..60 {
            assert!(Opener::new(&a, Dir::ToPc).open(&vec![0x53; n]).is_none());
        }
    }

    #[test]
    fn another_code_is_answered_without_giving_anything_away() {
        let mut s = Sealer::new(&new_code(), Dir::ToPc);
        let p = s.seal(b"hello");
        let a = other_code(&p).unwrap();
        assert!(a.len() < p.len() && is_other_code(&a, &s.session) && !is_other_code(&a, &random()));
        assert!(other_code(&p[..30]).is_none() && other_code(b"TPM1 something else entirely, long enough").is_none());
        assert!(other_code(&a).is_none()); // two PCs cannot be made to answer each other
    }

    #[test]
    fn replays_are_refused() {
        let mut r = Replay::default();
        assert!(r.fresh(1) && r.fresh(3) && r.fresh(2));
        assert!(!r.fresh(2) && !r.fresh(3));
        assert!(r.fresh(500));
        assert!(!r.fresh(3) && !r.fresh(436));
        assert!(r.fresh(437));
    }
}