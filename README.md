# Suara

Stream your PC to an iPad with Sunshine, and use the iPad's microphone as the PC's microphone.

- **Microphone:** goes on by itself when a stream starts. The PC goes back to its usual microphone afterwards.
- **Monitors:** with two or more on the PC, a button on the stream switches between them.
- **Stays on:** leaving the app or locking the iPad does not end the stream. If the connection drops, it reconnects by itself. Swipe in from the left edge to close it.

## On the PC (the one running Sunshine)

1. Install a virtual microphone, [VB-CABLE](https://vb-audio.com/Cable/), and restart.
2. Open `Suara.exe` and keep it open. If Windows' firewall asks, allow it on **private** networks.
3. It shows a pairing code. The iPad asks for it once, on its first stream.

## On the iPad

1. Install `Suara.ipa` from a PC with Sideloadly or AltStore, using your own Apple ID.
   With a free Apple ID it has to be installed again every 7 days.
2. Open Suara, choose the PC and start a stream. Allow the microphone and local network when asked.

The round microphone button is red when the PC hears you and orange when Suara on the PC is not
answering. **Mic Starts with Stream** is in the ⋯ menu of the key bar.

## Limits

- iPadOS can still end an app in the background when it needs the memory, and swiping the app away ends it.
- A stream left on uses battery, also with the iPad locked.

## For developers

| Folder | What it is |
|---|---|
| `rust/core` | Protocol, encryption, jitter buffer, link to the PC. Tests: `cargo test -p suara-core` |
| `rust/pc` | The Windows program: `cargo build --release -p suara-pc` |
| `rust/ios` | The Rust library inside the iPad app, and `examples/fake_ipad.rs` to test the PC without one |
| `rust/patch` | Applies `ios/edits.txt` to TracePort; stops if any edit does not fit |
| `ios` | What is added to and changed in TracePort |
| `.github/workflows/ipa.yml` | Builds the unsigned `Suara.ipa` on GitHub's Macs |

The microphone link is UDP port 48110, encrypted with XChaCha20-Poly1305 under a key made from the pairing code.

## Credits and licence

Suara is a modified version of [TracePort](https://github.com/harrison001/traceport), itself based on
[Moonlight for iOS](https://github.com/moonlight-stream/moonlight-ios). Like them it is licensed under the
GNU GPL v3 (`LICENSE.txt`); anyone given the app must be able to get this source. It is not made or endorsed by either project.
