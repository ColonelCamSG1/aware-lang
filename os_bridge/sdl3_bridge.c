/* Aware Official SDL3 OS Bridge Implementation (Zone 1)
 * Wraps SDL3 window/renderer management, fixed-table textures, debug text,
 * input polling, audio streams, and frame timing behind simple deterministic
 * functions with zero SDL boilerplate in game code.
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

#define AWARE_SDL_MAX_TEXTURES 256
#ifndef AWARE_SDL_TRI_BATCH_MAX_TRIS
#define AWARE_SDL_TRI_BATCH_MAX_TRIS 16384
#endif
#define AWARE_SDL_TRI_BATCH_MAX_VERTS (AWARE_SDL_TRI_BATCH_MAX_TRIS * 3)

#ifndef AWARE_SDL_LINE_BATCH_MAX_SEGS
#define AWARE_SDL_LINE_BATCH_MAX_SEGS 16384
#endif
#define AWARE_SDL_LINE_BATCH_MAX_PTS (AWARE_SDL_LINE_BATCH_MAX_SEGS * 2)

static SDL_Window *g_window = NULL;
static SDL_Renderer *g_renderer = NULL;
static SDL_Texture *g_textures[AWARE_SDL_MAX_TEXTURES];
static SDL_Vertex g_tri_batch_verts[AWARE_SDL_TRI_BATCH_MAX_VERTS];
static int g_tri_batch_count = 0;
static SDL_BlendMode g_tri_batch_mode = SDL_BLENDMODE_NONE;
static SDL_FPoint g_line_batch_pts[AWARE_SDL_LINE_BATCH_MAX_PTS];
static int g_line_run_starts[AWARE_SDL_LINE_BATCH_MAX_SEGS];
static int g_line_run_lens[AWARE_SDL_LINE_BATCH_MAX_SEGS];
static int g_line_batch_pts_count = 0;
static int g_line_run_count = 0;
static Uint8 g_line_batch_r = 0u;
static Uint8 g_line_batch_g = 0u;
static Uint8 g_line_batch_b = 0u;
static Uint8 g_line_batch_a = 255u;
static SDL_BlendMode g_line_batch_mode = SDL_BLENDMODE_NONE;
static SDL_AudioStream *g_beep_stream = NULL;
static SDL_AudioStream *g_wav_stream = NULL;
static bool g_quit_requested = false;
static bool g_vsync_enabled = false;
static bool g_headless_uncapped = false;
static SDL_BlendMode g_blend_mode = SDL_BLENDMODE_NONE;
static float g_mouse_x = 0.0f;
static float g_mouse_y = 0.0f;
static double g_mouse_dx = 0.0;
static double g_mouse_dy = 0.0;
static SDL_MouseButtonFlags g_mouse_buttons = 0u;

static Uint64 g_last_delta_ns = 0u;
static bool g_has_delta_stamp = false;

static Uint8 clamp_u8(int64_t v) {
    if (v < 0) {
        return 0u;
    }
    if (v > 255) {
        return 255u;
    }
    return (Uint8)v;
}

/* Aware string literals, Str<N>, brief, and loan strings are always
 * null-terminated at s.ptr[s.len] == '\0'. This fast path passes s.ptr
 * directly to SDL3 with zero heap allocations and zero copies. If a
 * non-null-terminated view is ever supplied externally, it falls back to
 * the caller-provided stack buffer (still zero heap allocations).
 */
static const char *aware_cstr_view(AwareString s, char *stack_buf, size_t stack_cap) {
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

static bool should_skip_present_delay(void) {
    const char *driver = SDL_GetCurrentVideoDriver();
    if (driver != NULL && strcmp(driver, "dummy") == 0) {
        return true;
    }
    const char *env_driver = getenv("SDL_VIDEODRIVER");
    if (env_driver != NULL && strcmp(env_driver, "dummy") == 0) {
        return true;
    }
    const char *uncapped = getenv("AWARE_UNCAPPED");
    if (uncapped != NULL && uncapped[0] != '\0' && strcmp(uncapped, "0") != 0) {
        return true;
    }
    return false;
}

static void set_blend_mode_cached(SDL_BlendMode mode) {
    if (g_blend_mode != mode) {
        SDL_SetRenderDrawBlendMode(g_renderer, mode);
        g_blend_mode = mode;
    }
}

static void flush_tri_batch_internal(void) {
    if (g_renderer == NULL || g_tri_batch_count <= 0) {
        g_tri_batch_count = 0;
        return;
    }
    set_blend_mode_cached(g_tri_batch_mode);
    SDL_RenderGeometry(g_renderer, NULL, g_tri_batch_verts, g_tri_batch_count, NULL, 0);
    g_tri_batch_count = 0;
}

static void flush_line_batch_internal(void) {
    if (g_renderer == NULL || g_line_run_count <= 0) {
        g_line_batch_pts_count = 0;
        g_line_run_count = 0;
        return;
    }
    set_blend_mode_cached(g_line_batch_mode);
    SDL_SetRenderDrawColor(
        g_renderer,
        g_line_batch_r,
        g_line_batch_g,
        g_line_batch_b,
        g_line_batch_a
    );
    for (int i = 0; i < g_line_run_count; ++i) {
        SDL_RenderLines(g_renderer, &g_line_batch_pts[g_line_run_starts[i]], g_line_run_lens[i]);
    }
    g_line_batch_pts_count = 0;
    g_line_run_count = 0;
}

static void destroy_all_textures(void) {
    for (int i = 0; i < AWARE_SDL_MAX_TEXTURES; ++i) {
        if (g_textures[i] != NULL) {
            SDL_DestroyTexture(g_textures[i]);
            g_textures[i] = NULL;
        }
    }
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
    char title_buf[256];
    const char *win_title =
        (title.len > 0u) ? aware_cstr_view(title, title_buf, sizeof(title_buf)) : "Aware";

    bool ok = SDL_CreateWindowAndRenderer(win_title, w, h, 0, &g_window, &g_renderer);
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

    g_headless_uncapped = should_skip_present_delay();
    if (g_headless_uncapped) {
        SDL_SetRenderVSync(g_renderer, 0);
        g_vsync_enabled = false;
    } else {
        g_vsync_enabled = SDL_SetRenderVSync(g_renderer, 1);
    }
    SDL_SetRenderDrawBlendMode(g_renderer, SDL_BLENDMODE_NONE);
    g_blend_mode = SDL_BLENDMODE_NONE;
    g_tri_batch_count = 0;
    g_tri_batch_mode = SDL_BLENDMODE_NONE;
    g_line_batch_pts_count = 0;
    g_line_run_count = 0;
    g_line_batch_mode = SDL_BLENDMODE_NONE;
    g_quit_requested = false;
    g_mouse_dx = 0.0;
    g_mouse_dy = 0.0;
    g_last_delta_ns = SDL_GetTicksNS();
    g_has_delta_stamp = false;
    return 1;
}

void aware_sdl_display_clear(int64_t red, int64_t green, int64_t blue) {
    if (g_renderer == NULL) {
        return;
    }
    g_tri_batch_count = 0;
    g_line_batch_pts_count = 0;
    g_line_run_count = 0;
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
    set_blend_mode_cached(SDL_BLENDMODE_NONE);
    SDL_SetRenderDrawColor(g_renderer, clamp_u8(red), clamp_u8(green), clamp_u8(blue), 255u);
    SDL_RenderFillRect(g_renderer, &rect);
}

void aware_sdl_display_draw_line(
    int64_t x1,
    int64_t y1,
    int64_t x2,
    int64_t y2,
    int64_t red,
    int64_t green,
    int64_t blue
) {
    if (g_renderer == NULL) {
        return;
    }
    set_blend_mode_cached(SDL_BLENDMODE_NONE);
    SDL_SetRenderDrawColor(g_renderer, clamp_u8(red), clamp_u8(green), clamp_u8(blue), 255u);
    SDL_RenderLine(g_renderer, (float)x1, (float)y1, (float)x2, (float)y2);
}

void aware_sdl_display_begin_lines(void) {
    g_line_batch_pts_count = 0;
    g_line_run_count = 0;
}

void aware_sdl_display_push_line(
    int64_t x1,
    int64_t y1,
    int64_t x2,
    int64_t y2,
    int64_t red,
    int64_t green,
    int64_t blue,
    int64_t alpha
) {
    if (g_renderer == NULL) {
        return;
    }
    Uint8 r_u8 = clamp_u8(red);
    Uint8 g_u8 = clamp_u8(green);
    Uint8 b_u8 = clamp_u8(blue);
    Uint8 a_u8 = clamp_u8(alpha);
    SDL_BlendMode mode = (a_u8 < 255u) ? SDL_BLENDMODE_BLEND : SDL_BLENDMODE_NONE;

    float fx1 = (float)x1;
    float fy1 = (float)y1;
    float fx2 = (float)x2;
    float fy2 = (float)y2;

    bool state_changed = (g_line_run_count > 0) &&
        (g_line_batch_mode != mode ||
         g_line_batch_r != r_u8 ||
         g_line_batch_g != g_u8 ||
         g_line_batch_b != b_u8 ||
         g_line_batch_a != a_u8);

    bool can_extend = (!state_changed) &&
        (g_line_run_count > 0) &&
        (g_line_batch_pts_count > 0) &&
        (g_line_batch_pts[g_line_batch_pts_count - 1].x == fx1) &&
        (g_line_batch_pts[g_line_batch_pts_count - 1].y == fy1);

    int pts_needed = can_extend ? 1 : 2;
    int runs_needed = can_extend ? 0 : 1;

    if (state_changed ||
        (g_line_batch_pts_count + pts_needed > AWARE_SDL_LINE_BATCH_MAX_PTS) ||
        (g_line_run_count + runs_needed > AWARE_SDL_LINE_BATCH_MAX_SEGS)) {
        flush_line_batch_internal();
        can_extend = false;
    }

    if (g_line_run_count == 0) {
        g_line_batch_r = r_u8;
        g_line_batch_g = g_u8;
        g_line_batch_b = b_u8;
        g_line_batch_a = a_u8;
        g_line_batch_mode = mode;
    }

    if (can_extend) {
        g_line_batch_pts[g_line_batch_pts_count].x = fx2;
        g_line_batch_pts[g_line_batch_pts_count].y = fy2;
        g_line_batch_pts_count += 1;
        g_line_run_lens[g_line_run_count - 1] += 1;
    } else {
        g_line_run_starts[g_line_run_count] = g_line_batch_pts_count;
        g_line_run_lens[g_line_run_count] = 2;
        g_line_run_count += 1;
        g_line_batch_pts[g_line_batch_pts_count].x = fx1;
        g_line_batch_pts[g_line_batch_pts_count].y = fy1;
        g_line_batch_pts[g_line_batch_pts_count + 1].x = fx2;
        g_line_batch_pts[g_line_batch_pts_count + 1].y = fy2;
        g_line_batch_pts_count += 2;
    }
}

void aware_sdl_display_flush_lines(void) {
    flush_line_batch_internal();
}

void aware_sdl_display_draw_filled_triangle(
    int64_t x1,
    int64_t y1,
    int64_t x2,
    int64_t y2,
    int64_t x3,
    int64_t y3,
    int64_t red,
    int64_t green,
    int64_t blue,
    int64_t alpha
) {
    if (g_renderer == NULL) {
        return;
    }
    Uint8 r_u8 = clamp_u8(red);
    Uint8 g_u8 = clamp_u8(green);
    Uint8 b_u8 = clamp_u8(blue);
    Uint8 a_u8 = clamp_u8(alpha);
    SDL_FColor col;
    col.r = (float)r_u8 / 255.0f;
    col.g = (float)g_u8 / 255.0f;
    col.b = (float)b_u8 / 255.0f;
    col.a = (float)a_u8 / 255.0f;

    SDL_Vertex verts[3];
    verts[0].position.x = (float)x1;
    verts[0].position.y = (float)y1;
    verts[0].color = col;
    verts[0].tex_coord.x = 0.0f;
    verts[0].tex_coord.y = 0.0f;

    verts[1].position.x = (float)x2;
    verts[1].position.y = (float)y2;
    verts[1].color = col;
    verts[1].tex_coord.x = 0.0f;
    verts[1].tex_coord.y = 0.0f;

    verts[2].position.x = (float)x3;
    verts[2].position.y = (float)y3;
    verts[2].color = col;
    verts[2].tex_coord.x = 0.0f;
    verts[2].tex_coord.y = 0.0f;

    set_blend_mode_cached((a_u8 < 255u) ? SDL_BLENDMODE_BLEND : SDL_BLENDMODE_NONE);
    SDL_RenderGeometry(g_renderer, NULL, verts, 3, NULL, 0);
}

void aware_sdl_display_begin_triangles(void) {
    g_tri_batch_count = 0;
}

void aware_sdl_display_push_triangle(
    int64_t x1,
    int64_t y1,
    int64_t x2,
    int64_t y2,
    int64_t x3,
    int64_t y3,
    int64_t red,
    int64_t green,
    int64_t blue,
    int64_t alpha
) {
    if (g_renderer == NULL) {
        return;
    }
    Uint8 r_u8 = clamp_u8(red);
    Uint8 g_u8 = clamp_u8(green);
    Uint8 b_u8 = clamp_u8(blue);
    Uint8 a_u8 = clamp_u8(alpha);
    SDL_BlendMode mode = (a_u8 < 255u) ? SDL_BLENDMODE_BLEND : SDL_BLENDMODE_NONE;

    if (g_tri_batch_count > 0 &&
        (g_tri_batch_mode != mode || g_tri_batch_count + 3 > AWARE_SDL_TRI_BATCH_MAX_VERTS)) {
        flush_tri_batch_internal();
    }
    if (g_tri_batch_count == 0) {
        g_tri_batch_mode = mode;
    }

    const float inv255 = 1.0f / 255.0f;
    SDL_FColor col;
    col.r = (float)r_u8 * inv255;
    col.g = (float)g_u8 * inv255;
    col.b = (float)b_u8 * inv255;
    col.a = (float)a_u8 * inv255;

    SDL_Vertex *v = &g_tri_batch_verts[g_tri_batch_count];
    v[0].position.x = (float)x1;
    v[0].position.y = (float)y1;
    v[0].color = col;
    v[0].tex_coord.x = 0.0f;
    v[0].tex_coord.y = 0.0f;

    v[1].position.x = (float)x2;
    v[1].position.y = (float)y2;
    v[1].color = col;
    v[1].tex_coord.x = 0.0f;
    v[1].tex_coord.y = 0.0f;

    v[2].position.x = (float)x3;
    v[2].position.y = (float)y3;
    v[2].color = col;
    v[2].tex_coord.x = 0.0f;
    v[2].tex_coord.y = 0.0f;

    g_tri_batch_count += 3;
}

void aware_sdl_display_flush_triangles(void) {
    flush_tri_batch_internal();
}

int64_t aware_sdl_display_load_bmp(AwareString path) {
    if (g_renderer == NULL) {
        return -1;
    }

    int slot = -1;
    for (int i = 0; i < AWARE_SDL_MAX_TEXTURES; ++i) {
        if (g_textures[i] == NULL) {
            slot = i;
            break;
        }
    }
    if (slot < 0) {
        fprintf(stderr, "aware sdl3: texture table full (max %d)\n", AWARE_SDL_MAX_TEXTURES);
        return -1;
    }

    char path_buf[1024];
    const char *cpath = aware_cstr_view(path, path_buf, sizeof(path_buf));

    SDL_Surface *surface = SDL_LoadBMP(cpath);
    if (surface == NULL) {
        fprintf(stderr, "aware sdl3: SDL_LoadBMP failed: %s\n", SDL_GetError());
        return -1;
    }

    SDL_Texture *tex = SDL_CreateTextureFromSurface(g_renderer, surface);
    SDL_DestroySurface(surface);
    if (tex == NULL) {
        fprintf(
            stderr,
            "aware sdl3: SDL_CreateTextureFromSurface failed: %s\n",
            SDL_GetError()
        );
        return -1;
    }

    g_textures[slot] = tex;
    return (int64_t)slot;
}

void aware_sdl_display_draw_texture(
    int64_t id,
    int64_t x,
    int64_t y,
    int64_t width,
    int64_t height
) {
    if (g_renderer == NULL || id < 0 || id >= AWARE_SDL_MAX_TEXTURES) {
        return;
    }
    SDL_Texture *tex = g_textures[id];
    if (tex == NULL) {
        return;
    }
    SDL_FRect dst;
    dst.x = (float)x;
    dst.y = (float)y;
    dst.w = (float)width;
    dst.h = (float)height;
    SDL_RenderTexture(g_renderer, tex, NULL, &dst);
}

void aware_sdl_display_free_texture(int64_t id) {
    if (id < 0 || id >= AWARE_SDL_MAX_TEXTURES) {
        return;
    }
    if (g_textures[id] != NULL) {
        SDL_DestroyTexture(g_textures[id]);
        g_textures[id] = NULL;
    }
}

void aware_sdl_display_draw_text(
    AwareString text,
    int64_t x,
    int64_t y,
    int64_t red,
    int64_t green,
    int64_t blue
) {
    if (g_renderer == NULL || text.ptr == NULL || text.len == 0u) {
        return;
    }
    char text_buf[512];
    const char *ctext = aware_cstr_view(text, text_buf, sizeof(text_buf));
    SDL_SetRenderDrawColor(g_renderer, clamp_u8(red), clamp_u8(green), clamp_u8(blue), 255u);
    SDL_RenderDebugText(g_renderer, (float)x, (float)y, ctext);
}

void aware_sdl_display_present(void) {
    if (g_renderer == NULL) {
        return;
    }
    if (g_tri_batch_count > 0) {
        flush_tri_batch_internal();
    }
    if (g_line_run_count > 0) {
        flush_line_batch_internal();
    }
    SDL_RenderPresent(g_renderer);
    if (!g_vsync_enabled && !g_headless_uncapped) {
        SDL_Delay(16u);
    }
    if (!g_has_delta_stamp) {
        g_last_delta_ns = SDL_GetTicksNS();
    }
}

void aware_sdl_display_close(void) {
    destroy_all_textures();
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
        SDL_SetWindowRelativeMouseMode(g_window, false);
        SDL_DestroyWindow(g_window);
        g_window = NULL;
    }
    g_quit_requested = false;
    g_mouse_dx = 0.0;
    g_mouse_dy = 0.0;
    g_vsync_enabled = false;
    g_headless_uncapped = false;
    g_blend_mode = SDL_BLENDMODE_NONE;
    g_tri_batch_count = 0;
    g_tri_batch_mode = SDL_BLENDMODE_NONE;
    g_line_batch_pts_count = 0;
    g_line_run_count = 0;
    g_line_batch_mode = SDL_BLENDMODE_NONE;
    g_last_delta_ns = 0u;
    g_has_delta_stamp = false;
    SDL_Quit();
}

/* === Input (r [Input] / w [Input]) === */

int64_t aware_sdl_input_poll(void) {
    g_mouse_dx = 0.0;
    g_mouse_dy = 0.0;
    SDL_Event ev;
    while (SDL_PollEvent(&ev)) {
        if (ev.type == SDL_EVENT_QUIT || ev.type == SDL_EVENT_WINDOW_CLOSE_REQUESTED) {
            g_quit_requested = true;
        } else if (ev.type == SDL_EVENT_MOUSE_MOTION) {
            g_mouse_dx += (double)ev.motion.xrel;
            g_mouse_dy += (double)ev.motion.yrel;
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

bool aware_sdl_input_set_relative_mouse(bool enabled) {
    if (g_window == NULL) {
        return false;
    }
    bool ok = SDL_SetWindowRelativeMouseMode(g_window, enabled);
    if (!ok) {
        fprintf(
            stderr,
            "aware sdl3: SDL_SetWindowRelativeMouseMode failed: %s\n",
            SDL_GetError()
        );
        return false;
    }
    g_mouse_dx = 0.0;
    g_mouse_dy = 0.0;
    return true;
}

double aware_sdl_input_mouse_dx(void) {
    return g_mouse_dx;
}

double aware_sdl_input_mouse_dy(void) {
    return g_mouse_dy;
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

    char path_buf[1024];
    const char *cpath = aware_cstr_view(path, path_buf, sizeof(path_buf));

    SDL_AudioSpec wav_spec;
    Uint8 *wav_buf = NULL;
    Uint32 wav_len = 0u;
    bool loaded = SDL_LoadWAV(cpath, &wav_spec, &wav_buf, &wav_len);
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

/* === Frame Timing (r [Time]) === */

int64_t aware_sdl_time_ticks_ms(void) {
    return (int64_t)SDL_GetTicks();
}

double aware_sdl_time_delta(void) {
    Uint64 now = SDL_GetTicksNS();
    if (!g_has_delta_stamp) {
        g_last_delta_ns = now;
        g_has_delta_stamp = true;
        return 1.0 / 60.0;
    }
    Uint64 elapsed_ns = (now >= g_last_delta_ns) ? (now - g_last_delta_ns) : 0u;
    g_last_delta_ns = now;

    double dt = (double)elapsed_ns / 1000000000.0;
    if (dt < 0.0) {
        dt = 0.0;
    } else if (dt > 0.25) {
        dt = 0.25;
    }
    return dt;
}

void aware_sdl_time_sleep_ms(int64_t ms) {
    if (ms <= 0) {
        return;
    }
    Uint32 clamped = (ms > 0xFFFFFFFFLL) ? 0xFFFFFFFFu : (Uint32)ms;
    SDL_Delay(clamped);
}
