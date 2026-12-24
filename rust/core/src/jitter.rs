use crate::FRAME;
use std::collections::VecDeque;

/// Turns packets that arrive unevenly over Wi-Fi into steady sound.
pub struct Jitter {
    buf: VecDeque<i16>,
    next: Option<u32>,
    playing: bool,
    pub lost: u64,
    pub received: u64,
}

/// Start playing with this much queued, and never queue more than CAP: delay must not build up.
const PREFILL: usize = FRAME * 4; // 40 ms
const CAP: usize = FRAME * 15; // 150 ms

impl Default for Jitter {
    fn default() -> Self {
        Self { buf: VecDeque::with_capacity(CAP + FRAME), next: None, playing: false, lost: 0, received: 0 }
    }
}

impl Jitter {
    pub fn push(&mut self, seq: u32, pcm: &[i16]) {
        if let Some(next) = self.next {
            let ahead = seq.wrapping_sub(next) as i32;
            if ahead < 0 {
                return; // late: its gap was already filled
            }
            if ahead > 0 {
                self.lost += ahead as u64;
                // short gaps keep their length, so speech keeps its rhythm; long ones just resume
                if ahead <= 5 {
                    self.buf.extend(std::iter::repeat(0).take(ahead as usize * FRAME));
                }
            }
        }
        self.next = Some(seq.wrapping_add(1));
        self.received += 1;
        self.buf.extend(pcm);
        if self.buf.len() > CAP {
            let extra = self.buf.len() - PREFILL;
            self.buf.drain(..extra);
        }
        if self.buf.len() >= PREFILL {
            self.playing = true;
        }
    }

    /// Next sample; silence while filling or after running dry.
    pub fn pull(&mut self) -> i16 {
        if !self.playing {
            return 0;
        }
        self.buf.pop_front().unwrap_or_else(|| {
            self.playing = false;
            0
        })
    }

    pub fn queued_ms(&self) -> usize {
        self.buf.len() * 10 / FRAME
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_then_plays_in_order() {
        let mut j = Jitter::default();
        for s in 0..3 {
            j.push(s, &[s as i16 + 1; FRAME]);
        }
        assert_eq!(j.pull(), 0);
        j.push(3, &[4; FRAME]);
        for s in 1..=4 {
            for _ in 0..FRAME {
                assert_eq!(j.pull(), s);
            }
        }
        assert_eq!(j.pull(), 0);
    }

    #[test]
    fn gaps_late_packets_and_overflow() {
        let mut j = Jitter::default();
        j.push(0, &[1; FRAME]);
        j.push(2, &[3; FRAME]);
        j.push(1, &[2; FRAME]); // late
        assert_eq!((j.lost, j.queued_ms()), (1, 30));
        for s in 3..200 {
            j.push(s, &[5; FRAME]);
            assert!(j.queued_ms() <= 150);
        }
        j.push(u32::MAX / 4, &[5; FRAME]); // a long gap does not add a long silence
        assert!(j.queued_ms() <= 150);
    }
}