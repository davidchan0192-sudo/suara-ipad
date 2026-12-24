// The Rust half of Suara, as seen from Objective-C. Implemented in rust/ios/src/lib.rs.
// Every call is safe from any thread, except that nothing may use a link after suara_stop.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SUARA_PORT 48110
#define SUARA_RATE 48000

typedef struct SuaraLink SuaraLink;

typedef struct {
    uint8_t index;      // Sunshine's number: 0 is Ctrl+Alt+Shift+F1
    bool primary;
    uint32_t width;
    uint32_t height;
    char name[64];      // UTF-8, always terminated
} SuaraMonitor;

/// Whether this is a well-formed pairing code (dashes, spaces and lower case are fine).
bool suara_code_ok(const char *code);
/// Starts looking for the PC program at once and keeps trying until stopped. NULL if the code is malformed.
SuaraLink *suara_start(const char *host, uint16_t port, const char *code, const char *device_name);
void suara_stop(SuaraLink *link);
/// 48 kHz mono samples, any number.
void suara_push(SuaraLink *link, const int16_t *pcm, size_t count);
bool suara_connected(const SuaraLink *link);
/// Changes whenever the connection or the monitor list does.
uint32_t suara_revision(const SuaraLink *link);
/// Fills up to `max` monitors and returns how many the PC has.
size_t suara_monitors(const SuaraLink *link, SuaraMonitor *out, size_t max);
/// How long to wait before stream reconnect number `attempt`, from 0.
uint32_t suara_reconnect_delay_ms(uint32_t attempt);

#ifdef __cplusplus
}
#endif