/* Aware Official Standalone Audio OS Bridge Header (Zone 1 — SDL3 Multi-Voice Mixer)
 * Fixed-capacity 32-voice 48 kHz stereo float32 software mixer over SDL3 SDL_AudioStream.
 * Zero KEY_* or window symbols so games can import alongside gfx3d.aware or sdl3.aware.
 */
#ifndef AWARE_AUDIO_BRIDGE_H
#define AWARE_AUDIO_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifndef AWARE_STRING_DEFINED
#define AWARE_STRING_DEFINED
typedef struct {
    const char *ptr;
    size_t len;
} AwareString;
#endif

/* Lifecycle & Clip Table */
bool aware_audio_init(void);
void aware_audio_shutdown(void);
int64_t aware_audio_load_wav(AwareString path);
void aware_audio_unload(int64_t handle);

/* Multi-Voice Playback & Volume Control */
int64_t aware_audio_play(int64_t handle, double volume, bool looping);
void aware_audio_stop(int64_t voice_handle);
void aware_audio_stop_all(void);
void aware_audio_set_volume(int64_t voice_handle, double volume);
void aware_audio_set_master_volume(double volume);
bool aware_audio_is_playing(int64_t voice_handle);

#endif /* AWARE_AUDIO_BRIDGE_H */
