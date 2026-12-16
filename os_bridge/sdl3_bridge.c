/* Aware Official SDL3 OS Bridge Implementation (Zone 1)
 * Wraps SDL3 window/renderer management, input polling, and audio streams behind
 * simple deterministic functions with zero SDL boilerplate in game code.
 */
#include "sdl3_bridge.h"

#include <SDL3/SDL.h>
#include <math.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef AWARE_PI
#define AWARE_PI 3.14159265358979323846
#endif

static SDL_Window *g_window = NULL;
static SDL_Renderer *g_renderer = NULL;
static SDL_AudioStream *g_beep_stream = NULL;
static SDL_AudioStream *g_wav_stream = NULL;
static bool g_quit_requested = false;
static bool g_vsync_enabled = false;
static float g_mouse_x = 0.0f;
static float g_mouse_y = 0.0f;
static SDL_MouseButtonFlags g_mouse_buttons = 0u;

static Uint8 clamp_u8(int64_t v) {
    if (v < 0) {
        return 0u;
    }
    if (v > 255) {
        return 255u;
    }
    return (Uint8)v;
}

static char *dup_aware_str(AwareString s) {
    char *buf = (char *)malloc(s.len + 1u);
    if (buf == NULL) {
        return NULL;
    }
    if (s.len > 0u && s.ptr != NULL) {
        memcpy(buf, s.ptr, s.len);
    }
    buf[s.len] = '\0';
    return buf;
}

/* === Display (w [Display]) === */

int64_t aware_sdl_display_open(AwareString title, int64_t width, int64_t height) {
    if (g_window != NULL) {
        aware_sdl_display_close();
    }

    if (!SDL_WasInit(SDL_INIT_VIDEO)) {
        if (!SDL_Init(SDL_INIT_VIDEO)) {
            fprintf(stderr, "aware sdl3: SDL_Init(VIDEO) failed: %s\n", SDL_GetError());
            return 0;
        }
    }

    int w = (width > 0 && width <= 16384) ? (int)width : 800;
    int h = (height > 0 && height <= 16384) ? (int)height : 600;
    char *ctitle = dup_aware_str(title);
    const char *win_title = (ctitle != NULL) ? ctitle : "Aware";

    bool ok = SDL_CreateWindowAndRenderer(win_title, w, h, 0, &g_window, &g_renderer);
    free(ctitle);
    if (!ok || g_window == NULL || g_renderer == NULL) {
        fprintf(
            stderr,
            "aware sdl3: SDL_CreateWindowAndRenderer failed: %s\n",
            SDL_GetError()
        );
        g_window = NULL;
        g_renderer = NULL;
        return 0;
    }

    g_vsync_enabled = SDL_SetRenderVSync(g_renderer, 1);
    g_quit_requested = false;
    return 1;
}

void aware_sdl_display_clear(int64_t red, int64_t green, int64_t blue) {
    if (g_renderer == NULL) {
        return;
    }
    SDL_SetRenderDrawColor(g_renderer, clamp_u8(red), clamp_u8(green), clamp_u8(blue), 255u);
    SDL_RenderClear(g_renderer);
}

void aware_sdl_display_draw_rect(
    int64_t x,
    int64_t y,
    int64_t width,
    int64_t height,
    int64_t red,
    int64_t green,
    int64_t blue
) {
    if (g_renderer == NULL) {
        return;
    }
    SDL_FRect rect;
    rect.x = (float)x;
    rect.y = (float)y;
    rect.w = (float)width;
    rect.h = (float)height;
    SDL_SetRenderDrawColor(g_renderer, clamp_u8(red), clamp_u8(green), clamp_u8(blue), 255u);
    SDL_RenderFillRect(g_renderer, &rect);
}

void aware_sdl_display_present(void) {
    if (g_renderer == NULL) {
        return;
    }
    SDL_RenderPresent(g_renderer);
    if (!g_vsync_enabled) {
        SDL_Delay(16u);
    }
}

void aware_sdl_display_close(void) {
    if (g_beep_stream != NULL) {
        SDL_DestroyAudioStream(g_beep_stream);
        g_beep_stream = NULL;
    }
    if (g_wav_stream != NULL) {
        SDL_DestroyAudioStream(g_wav_stream);
        g_wav_stream = NULL;
    }
    if (g_renderer != NULL) {
        SDL_DestroyRenderer(g_renderer);
        g_renderer = NULL;
    }
    if (g_window != NULL) {
        SDL_DestroyWindow(g_window);
        g_window = NULL;
    }
    g_quit_requested = false;
    g_vsync_enabled = false;
    SDL_Quit();
}

/* === Input (r [Input]) === */

int64_t aware_sdl_input_poll(void) {
    SDL_Event ev;
    while (SDL_PollEvent(&ev)) {
        if (ev.type == SDL_EVENT_QUIT || ev.type == SDL_EVENT_WINDOW_CLOSE_REQUESTED) {
            g_quit_requested = true;
        }
    }
    g_mouse_buttons = SDL_GetMouseState(&g_mouse_x, &g_mouse_y);
    return g_quit_requested ? 1 : 0;
}

int64_t aware_sdl_input_key_down(int64_t scancode) {
    int numkeys = 0;
    const bool *state = SDL_GetKeyboardState(&numkeys);
    if (state == NULL || scancode < 0 || scancode >= (int64_t)numkeys) {
        return 0;
    }
    return state[(int)scancode] ? 1 : 0;
}

int64_t aware_sdl_input_mouse_x(void) {
    g_mouse_buttons = SDL_GetMouseState(&g_mouse_x, &g_mouse_y);
    return (int64_t)g_mouse_x;
}

int64_t aware_sdl_input_mouse_y(void) {
    g_mouse_buttons = SDL_GetMouseState(&g_mouse_x, &g_mouse_y);
    return (int64_t)g_mouse_y;
}

int64_t aware_sdl_input_mouse_down(int64_t button) {
    if (button < 1 || button > 5) {
        return 0;
    }
    g_mouse_buttons = SDL_GetMouseState(&g_mouse_x, &g_mouse_y);
    return (g_mouse_buttons & SDL_BUTTON_MASK((int)button)) != 0u ? 1 : 0;
}

/* === Audio (w [Audio]) === */

static bool ensure_audio_init(void) {
    if (!SDL_WasInit(SDL_INIT_AUDIO)) {
        if (!SDL_InitSubSystem(SDL_INIT_AUDIO)) {
            fprintf(stderr, "aware sdl3: SDL_InitSubSystem(AUDIO) failed: %s\n", SDL_GetError());
            return false;
        }
    }
    return true;
}

int64_t aware_sdl_audio_beep(int64_t freq, int64_t duration_ms) {
    if (freq <= 0 || duration_ms <= 0) {
        return 0;
    }
    if (!ensure_audio_init()) {
        return 0;
    }

    const int sample_rate = 44100;
    if (g_beep_stream == NULL) {
        SDL_AudioSpec spec;
        spec.format = SDL_AUDIO_F32;
        spec.channels = 1;
        spec.freq = sample_rate;
        g_beep_stream = SDL_OpenAudioDeviceStream(
            SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
            &spec,
            NULL,
            NULL
        );
        if (g_beep_stream == NULL) {
            fprintf(
                stderr,
                "aware sdl3: SDL_OpenAudioDeviceStream failed: %s\n",
                SDL_GetError()
            );
            return 0;
        }
    }

    int64_t clamped_ms = duration_ms > 5000 ? 5000 : duration_ms;
    size_t sample_count = (size_t)((clamped_ms * sample_rate) / 1000);
    if (sample_count == 0u) {
        return 1;
    }

    float *samples = (float *)malloc(sample_count * sizeof(float));
    if (samples == NULL) {
        return 0;
    }

    double step = (2.0 * AWARE_PI * (double)freq) / (double)sample_rate;
    size_t fade = sample_count / 20u;
    if (fade > 220u) {
        fade = 220u;
    }
    for (size_t i = 0u; i < sample_count; ++i) {
        double env = 0.25;
        if (fade > 0u && i < fade) {
            env *= (double)i / (double)fade;
        } else if (fade > 0u && i + fade > sample_count) {
            env *= (double)(sample_count - i) / (double)fade;
        }
        samples[i] = (float)(sin(step * (double)i) * env);
    }

    bool ok = SDL_PutAudioStreamData(
        g_beep_stream,
        samples,
        (int)(sample_count * sizeof(float))
    );
    free(samples);
    if (!ok) {
        return 0;
    }
    SDL_ResumeAudioStreamDevice(g_beep_stream);
    return 1;
}

int64_t aware_sdl_audio_play_wav(AwareString path) {
    if (!ensure_audio_init()) {
        return 0;
    }

    char *cpath = dup_aware_str(path);
    if (cpath == NULL) {
        return 0;
    }

    SDL_AudioSpec wav_spec;
    Uint8 *wav_buf = NULL;
    Uint32 wav_len = 0u;
    bool loaded = SDL_LoadWAV(cpath, &wav_spec, &wav_buf, &wav_len);
    free(cpath);
    if (!loaded || wav_buf == NULL || wav_len == 0u) {
        fprintf(stderr, "aware sdl3: SDL_LoadWAV failed: %s\n", SDL_GetError());
        return 0;
    }

    if (g_wav_stream != NULL) {
        SDL_DestroyAudioStream(g_wav_stream);
        g_wav_stream = NULL;
    }
    g_wav_stream = SDL_OpenAudioDeviceStream(
        SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
        &wav_spec,
        NULL,
        NULL
    );
    if (g_wav_stream == NULL) {
        SDL_free(wav_buf);
        fprintf(stderr, "aware sdl3: SDL_OpenAudioDeviceStream failed: %s\n", SDL_GetError());
        return 0;
    }

    bool ok = SDL_PutAudioStreamData(g_wav_stream, wav_buf, (int)wav_len);
    SDL_free(wav_buf);
    if (!ok) {
        return 0;
    }
    SDL_ResumeAudioStreamDevice(g_wav_stream);
    return 1;
}
