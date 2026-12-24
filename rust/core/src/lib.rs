//! What the iPad app and the Windows program share: pairing code, encryption, messages,
//! jitter buffer, reconnect timing and the client's network thread.
pub mod client;
pub mod crypto;
pub mod jitter;
pub mod msg;
pub mod server;

pub const PORT: u16 = 48110;
pub const RATE: u32 = 48_000;
/// 10 ms of mono audio: 960 bytes, so one packet always fits in one Ethernet frame.
pub const FRAME: usize = 480;

/// Seconds to wait before stream reconnect number `attempt` (0-based). Never gives up:
/// the stream stays wanted until the user closes it.
pub fn reconnect_delay_ms(attempt: u32) -> u32 {
    match attempt {
        0 => 500,
        1 => 1_000,
        2 => 2_000,
        3 => 4_000,
        4 => 8_000,
        _ => 15_000,
    }
}