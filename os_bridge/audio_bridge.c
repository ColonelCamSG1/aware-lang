/* Aware Official Standalone Audio OS Bridge Implementation (Zone 1 — SDL3 Mixer)
 *
 * Implements os_bridge/audio.aware using SDL3's built-in audio API:
 *   - SDL_LoadWAV + SDL_ConvertAudioSamples -> canonical 48 kHz stereo float32 clips
 *   - Fixed-capacity 256-clip table and 32-voice software mixer pool
 *   - Single SDL_AudioStream callback with stack mix buffer (zero heap churn during playback)
 *   - Smooth soft-limiting output clamp to prevent harsh distortion on overlapping SFX
 *   - Safe lazy initialization and graceful headless (`SDL_AUDIODRIVER=dummy`) operation
 */
#include "audio_bridge.h"

#include <SDL3/SDL.h>

#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define AWARE_AUDIO_SAMPLE_RATE 48000
#define AWARE_AUDIO_CHANNELS 2
#define AWARE_AUDIO_MAX_CLIPS 256
#define AWARE_AUDIO_MAX_VOICES 32
#define AWARE_AUDIO_MIX_FRAMES 512

typedef struct {
    bool active;
    float *samples;     /* Interleaved stereo float32 samples (frame_count * 2 floats) */
    size_t frame_count;
} AwareAudioClip;

typedef struct {
    bool active;
    uint32_t generation;
    int clip_handle;
    size_t frame_pos;
    float volume;
    bool looping;
    uint64_t start_order;
} AwareAudioVoice;

static bool g_audio_initialized = false;
static bool g_audio_headless_noop = false;
static SDL_AudioStream *g_audio_stream = NULL;
static float g_audio_master_volume = 1.0f;
static uint32_t g_audio_next_gen = 1u;
static uint64_t g_audio_play_seq = 1u;

static AwareAudioClip g_audio_clips[AWARE_AUDIO_MAX_CLIPS];
static AwareAudioVoice g_audio_voices[AWARE_AUDIO_MAX_VOICES];

/* --- Helpers --- */

static const char *audio_cstr_view(AwareString s, char *stack_buf, size_t stack_cap) {
    if (s.ptr == NULL || s.len == 0u) {
        return "";
    }
    if (s.ptr[s.len] == '\0') {
        return s.ptr;
    }
    if (stack_buf == NULL || stack_cap == 0u) {
        return "";
    }
    size_t n = (s.len < stack_cap - 1u) ? s.len : (stack_cap - 1u);
    memcpy(stack_buf, s.ptr, n);
    stack_buf[n] = '\0';
    return stack_buf;
}

static bool audio_is_dummy_driver(void) {
    const char *cur = SDL_GetCurrentAudioDriver();
    if (cur != NULL && strcmp(cur, "dummy") == 0) {
        return true;
    }
    const char *env = getenv("SDL_AUDIODRIVER");
    if (env != NULL && strcmp(env, "dummy") == 0) {
        return true;
    }
    return false;
}

static float audio_clamp_volume(double v) {
    if (isnan(v) || v <= 0.0) {
        return 0.0f;
    }
    if (v > 2.0) {
        return 2.0f;
    }
    return (float)v;
}

/* Unity-gain pass-through up to +/-0.75, then smooth C1 soft saturation into [-1.0, 1.0]. */
static float audio_soft_limit(float x) {
    float ax = fabsf(x);
    if (ax <= 0.75f) {
        return x;
    }
    float limited = 0.75f + 0.25f * tanhf((ax - 0.75f) / 0.25f);
    if (limited > 1.0f) {
        limited = 1.0f;
    }
    return (x < 0.0f) ? -limited : limited;
}

static int64_t pack_voice_handle(uint32_t gen, int slot) {
    return (int64_t)(((uint64_t)gen << 8u) | (uint64_t)(slot & 0xFF));
}

static int unpack_voice_slot(int64_t handle, uint32_t *out_gen) {
    if (handle < 0) {
        return -1;
    }
    int slot = (int)((uint64_t)handle & 0xFFu);
    uint32_t gen = (uint32_t)((uint64_t)handle >> 8u);
    if (slot < 0 || slot >= AWARE_AUDIO_MAX_VOICES || gen == 0u) {
        return -1;
    }
    if (out_gen != NULL) {
        *out_gen = gen;
    }
    return slot;
}

static void audio_lock(void) {
    if (g_audio_stream != NULL) {
        SDL_LockAudioStream(g_audio_stream);
    }
}

static void audio_unlock(void) {
    if (g_audio_stream != NULL) {
        SDL_UnlockAudioStream(g_audio_stream);
    }
}

/* --- SDL3 Audio Callback (runs on SDL audio thread; zero heap allocations) --- */

static void SDLCALL aware_audio_stream_callback(
    void *userdata,
    SDL_AudioStream *stream,
    int additional_amount,
    int total_amount
) {
    (void)userdata;
    (void)total_amount;

    if (additional_amount <= 0) {
        return;
    }

    const int frame_bytes = (int)(sizeof(float) * AWARE_AUDIO_CHANNELS);
    int frames_needed = (additional_amount + frame_bytes - 1) / frame_bytes;
    float mix_buf[AWARE_AUDIO_MIX_FRAMES * AWARE_AUDIO_CHANNELS];

    while (frames_needed > 0) {
        int chunk = (frames_needed > AWARE_AUDIO_MIX_FRAMES)
            ? AWARE_AUDIO_MIX_FRAMES
            : frames_needed;
        memset(mix_buf, 0, (size_t)chunk * sizeof(float) * AWARE_AUDIO_CHANNELS);

        float master = g_audio_master_volume;
        for (int vi = 0; vi < AWARE_AUDIO_MAX_VOICES; ++vi) {
            AwareAudioVoice *v = &g_audio_voices[vi];
            if (!v->active) {
                continue;
            }
            if (v->clip_handle < 0 || v->clip_handle >= AWARE_AUDIO_MAX_CLIPS) {
                v->active = false;
                continue;
            }
            const AwareAudioClip *clip = &g_audio_clips[v->clip_handle];
            if (!clip->active || clip->samples == NULL || clip->frame_count == 0u) {
                v->active = false;
                continue;
            }

            float gain = v->volume * master;
            int out_idx = 0;
            while (out_idx < chunk) {
                if (v->frame_pos >= clip->frame_count) {
                    if (v->looping) {
                        v->frame_pos = 0u;
                    } else {
                        v->active = false;
                        break;
                    }
                }
                size_t avail = clip->frame_count - v->frame_pos;
                size_t to_mix = (size_t)(chunk - out_idx);
                if (to_mix > avail) {
                    to_mix = avail;
                }
                const float *src = &clip->samples[v->frame_pos * AWARE_AUDIO_CHANNELS];
                float *dst = &mix_buf[(size_t)out_idx * AWARE_AUDIO_CHANNELS];
                for (size_t f = 0u; f < to_mix; ++f) {
                    dst[f * 2u + 0u] += src[f * 2u + 0u] * gain;
                    dst[f * 2u + 1u] += src[f * 2u + 1u] * gain;
                }
                v->frame_pos += to_mix;
                out_idx += (int)to_mix;
            }
        }

        size_t total_samples = (size_t)chunk * AWARE_AUDIO_CHANNELS;
        for (size_t i = 0u; i < total_samples; ++i) {
            mix_buf[i] = audio_soft_limit(mix_buf[i]);
        }

        SDL_PutAudioStreamData(stream, mix_buf, chunk * frame_bytes);
        frames_needed -= chunk;
    }
}

/* --- Public Zone 1 C-FFI Functions --- */

bool aware_audio_init(void) {
    if (g_audio_initialized) {
        return true;
    }

    bool dummy = audio_is_dummy_driver();
    if (!SDL_WasInit(SDL_INIT_AUDIO)) {
        if (!SDL_InitSubSystem(SDL_INIT_AUDIO)) {
            if (dummy) {
                g_audio_initialized = true;
                g_audio_headless_noop = true;
                g_audio_master_volume = 1.0f;
                return true;
            }
            fprintf(
                stderr,
                "aware audio (%s:%d): SDL_InitSubSystem(AUDIO) failed: %s\n",
                __FILE__,
                __LINE__,
                SDL_GetError()
            );
            fflush(stderr);
            return false;
        }
    }

    SDL_AudioSpec spec;
    spec.format = SDL_AUDIO_F32;
    spec.channels = AWARE_AUDIO_CHANNELS;
    spec.freq = AWARE_AUDIO_SAMPLE_RATE;

    g_audio_stream = SDL_OpenAudioDeviceStream(
        SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
        &spec,
        aware_audio_stream_callback,
        NULL
    );
    if (g_audio_stream == NULL) {
        if (dummy || audio_is_dummy_driver()) {
            g_audio_initialized = true;
            g_audio_headless_noop = true;
            g_audio_master_volume = 1.0f;
            return true;
        }
        fprintf(
            stderr,
            "aware audio (%s:%d): SDL_OpenAudioDeviceStream failed: %s\n",
            __FILE__,
            __LINE__,
            SDL_GetError()
        );
        fflush(stderr);
        return false;
    }

    SDL_ResumeAudioStreamDevice(g_audio_stream);
    g_audio_initialized = true;
    g_audio_headless_noop = false;
    g_audio_master_volume = 1.0f;
    return true;
}

void aware_audio_shutdown(void) {
    if (!g_audio_initialized && g_audio_stream == NULL) {
        return;
    }

    if (g_audio_stream != NULL) {
        SDL_LockAudioStream(g_audio_stream);
        memset(g_audio_voices, 0, sizeof(g_audio_voices));
        SDL_UnlockAudioStream(g_audio_stream);
        SDL_DestroyAudioStream(g_audio_stream);
        g_audio_stream = NULL;
    } else {
        memset(g_audio_voices, 0, sizeof(g_audio_voices));
    }

    for (int i = 0; i < AWARE_AUDIO_MAX_CLIPS; ++i) {
        if (g_audio_clips[i].samples != NULL) {
            SDL_free(g_audio_clips[i].samples);
            g_audio_clips[i].samples = NULL;
        }
        g_audio_clips[i].active = false;
        g_audio_clips[i].frame_count = 0u;
    }

    g_audio_master_volume = 1.0f;
    g_audio_initialized = false;
    g_audio_headless_noop = false;
}

int64_t aware_audio_load_wav(AwareString path) {
    if (!g_audio_initialized) {
        if (!aware_audio_init()) {
            return -1;
        }
    }

    char path_buf[1024];
    const char *cpath = audio_cstr_view(path, path_buf, sizeof(path_buf));
    if (cpath[0] == '\0') {
        return -1;
    }

    int slot = -1;
    audio_lock();
    for (int i = 0; i < AWARE_AUDIO_MAX_CLIPS; ++i) {
        if (!g_audio_clips[i].active) {
            slot = i;
            break;
        }
    }
    audio_unlock();

    if (slot < 0) {
        fprintf(
            stderr,
            "aware audio (%s:%d): clip table full (max %d)\n",
            __FILE__,
            __LINE__,
            AWARE_AUDIO_MAX_CLIPS
        );
        fflush(stderr);
        return -1;
    }

    SDL_AudioSpec src_spec;
    Uint8 *raw_buf = NULL;
    Uint32 raw_len = 0u;
    if (!SDL_LoadWAV(cpath, &src_spec, &raw_buf, &raw_len) || raw_buf == NULL || raw_len == 0u) {
        if (raw_buf != NULL) {
            SDL_free(raw_buf);
        }
        return -1;
    }

    SDL_AudioSpec dst_spec;
    dst_spec.format = SDL_AUDIO_F32;
    dst_spec.channels = AWARE_AUDIO_CHANNELS;
    dst_spec.freq = AWARE_AUDIO_SAMPLE_RATE;

    Uint8 *conv_buf = NULL;
    int conv_len = 0;
    bool ok = SDL_ConvertAudioSamples(
        &src_spec,
        raw_buf,
        (int)raw_len,
        &dst_spec,
        &conv_buf,
        &conv_len
    );
    SDL_free(raw_buf);

    if (!ok || conv_buf == NULL || conv_len <= 0) {
        if (conv_buf != NULL) {
            SDL_free(conv_buf);
        }
        return -1;
    }

    size_t frame_bytes = sizeof(float) * AWARE_AUDIO_CHANNELS;
    size_t frame_count = (size_t)conv_len / frame_bytes;
    if (frame_count == 0u) {
        SDL_free(conv_buf);
        return -1;
    }

    audio_lock();
    /* Re-verify slot is still free under lock. */
    if (g_audio_clips[slot].active) {
        slot = -1;
        for (int i = 0; i < AWARE_AUDIO_MAX_CLIPS; ++i) {
            if (!g_audio_clips[i].active) {
                slot = i;
                break;
            }
        }
    }
    if (slot < 0) {
        audio_unlock();
        SDL_free(conv_buf);
        return -1;
    }
    g_audio_clips[slot].active = true;
    g_audio_clips[slot].samples = (float *)conv_buf;
    g_audio_clips[slot].frame_count = frame_count;
    audio_unlock();

    return (int64_t)slot;
}

void aware_audio_unload(int64_t handle) {
    if (handle < 0 || handle >= AWARE_AUDIO_MAX_CLIPS) {
        return;
    }
    float *to_free = NULL;
    audio_lock();
    AwareAudioClip *clip = &g_audio_clips[handle];
    if (clip->active) {
        for (int i = 0; i < AWARE_AUDIO_MAX_VOICES; ++i) {
            if (g_audio_voices[i].active && g_audio_voices[i].clip_handle == (int)handle) {
                g_audio_voices[i].active = false;
            }
        }
        to_free = clip->samples;
        clip->samples = NULL;
        clip->frame_count = 0u;
        clip->active = false;
    }
    audio_unlock();

    if (to_free != NULL) {
        SDL_free(to_free);
    }
}

int64_t aware_audio_play(int64_t handle, double volume, bool looping) {
    if (!g_audio_initialized) {
        if (!aware_audio_init()) {
            return -1;
        }
    }
    if (handle < 0 || handle >= AWARE_AUDIO_MAX_CLIPS) {
        return -1;
    }

    float vol = audio_clamp_volume(volume);
    int64_t result = -1;

    audio_lock();
    if (!g_audio_clips[handle].active || g_audio_clips[handle].frame_count == 0u) {
        audio_unlock();
        return -1;
    }

    int slot = -1;
    for (int i = 0; i < AWARE_AUDIO_MAX_VOICES; ++i) {
        if (!g_audio_voices[i].active) {
            slot = i;
            break;
        }
    }
    /* Voice stealing: if pool is full, steal the oldest non-looping voice. */
    if (slot < 0) {
        uint64_t oldest_seq = UINT64_MAX;
        for (int i = 0; i < AWARE_AUDIO_MAX_VOICES; ++i) {
            if (!g_audio_voices[i].looping && g_audio_voices[i].start_order < oldest_seq) {
                oldest_seq = g_audio_voices[i].start_order;
                slot = i;
            }
        }
    }

    if (slot >= 0) {
        uint32_t gen = g_audio_next_gen++;
        if (g_audio_next_gen == 0u) {
            g_audio_next_gen = 1u;
        }
        AwareAudioVoice *v = &g_audio_voices[slot];
        v->active = true;
        v->generation = gen;
        v->clip_handle = (int)handle;
        v->frame_pos = 0u;
        v->volume = vol;
        v->looping = looping;
        v->start_order = g_audio_play_seq++;
        result = pack_voice_handle(gen, slot);
    }
    audio_unlock();

    if (g_audio_stream != NULL && !g_audio_headless_noop && result >= 0) {
        SDL_ResumeAudioStreamDevice(g_audio_stream);
    }
    return result;
}

void aware_audio_stop(int64_t voice_handle) {
    uint32_t gen = 0u;
    int slot = unpack_voice_slot(voice_handle, &gen);
    if (slot < 0) {
        return;
    }
    audio_lock();
    if (g_audio_voices[slot].active && g_audio_voices[slot].generation == gen) {
        g_audio_voices[slot].active = false;
    }
    audio_unlock();
}

void aware_audio_stop_all(void) {
    audio_lock();
    for (int i = 0; i < AWARE_AUDIO_MAX_VOICES; ++i) {
        g_audio_voices[i].active = false;
    }
    audio_unlock();
}

void aware_audio_set_volume(int64_t voice_handle, double volume) {
    uint32_t gen = 0u;
    int slot = unpack_voice_slot(voice_handle, &gen);
    if (slot < 0) {
        return;
    }
    float vol = audio_clamp_volume(volume);
    audio_lock();
    if (g_audio_voices[slot].active && g_audio_voices[slot].generation == gen) {
        g_audio_voices[slot].volume = vol;
    }
    audio_unlock();
}

void aware_audio_set_master_volume(double volume) {
    float vol = audio_clamp_volume(volume);
    audio_lock();
    g_audio_master_volume = vol;
    audio_unlock();
}

bool aware_audio_is_playing(int64_t voice_handle) {
    uint32_t gen = 0u;
    int slot = unpack_voice_slot(voice_handle, &gen);
    if (slot < 0) {
        return false;
    }
    bool playing = false;
    audio_lock();
    if (g_audio_voices[slot].active && g_audio_voices[slot].generation == gen) {
        playing = true;
    }
    audio_unlock();
    return playing;
}
