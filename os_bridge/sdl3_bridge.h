/* Aware Official SDL3 OS Bridge Header (Zone 1)
 * Thin, zero-boilerplate C11 wrapper around <SDL3/SDL.h> for
 * Display (window, shapes, textures, debug text), Input, Audio, and Time.
 */
#ifndef AWARE_SDL3_BRIDGE_H
#define AWARE_SDL3_BRIDGE_H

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

/* Display (w [Display]) */
int64_t aware_sdl_display_open(AwareString title, int64_t width, int64_t height);
void aware_sdl_display_clear(int64_t red, int64_t green, int64_t blue);
void aware_sdl_display_draw_rect(
    int64_t x,
    int64_t y,
    int64_t width,
    int64_t height,
    int64_t red,
    int64_t green,
    int64_t blue
);
void aware_sdl_display_draw_line(
    int64_t x1,
    int64_t y1,
    int64_t x2,
    int64_t y2,
    int64_t red,
    int64_t green,
    int64_t blue
);
void aware_sdl_display_begin_lines(void);
void aware_sdl_display_push_line(
    int64_t x1,
    int64_t y1,
    int64_t x2,
    int64_t y2,
    int64_t red,
    int64_t green,
    int64_t blue,
    int64_t alpha
);
void aware_sdl_display_flush_lines(void);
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
);
void aware_sdl_display_begin_triangles(void);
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
);
void aware_sdl_display_flush_triangles(void);
int64_t aware_sdl_display_load_bmp(AwareString path);
void aware_sdl_display_draw_texture(
    int64_t id,
    int64_t x,
    int64_t y,
    int64_t width,
    int64_t height
);
void aware_sdl_display_free_texture(int64_t id);
void aware_sdl_display_draw_text(
    AwareString text,
    int64_t x,
    int64_t y,
    int64_t red,
    int64_t green,
    int64_t blue
);
void aware_sdl_display_present(void);
void aware_sdl_display_close(void);

/* Input (r [Input] / w [Input]) */
int64_t aware_sdl_input_poll(void);
int64_t aware_sdl_input_key_down(int64_t scancode);
int64_t aware_sdl_input_mouse_x(void);
int64_t aware_sdl_input_mouse_y(void);
int64_t aware_sdl_input_mouse_down(int64_t button);
bool aware_sdl_input_set_relative_mouse(bool enabled);
double aware_sdl_input_mouse_dx(void);
double aware_sdl_input_mouse_dy(void);

/* Audio (w [Audio]) */
int64_t aware_sdl_audio_beep(int64_t freq, int64_t duration_ms);
int64_t aware_sdl_audio_play_wav(AwareString path);

/* Frame Timing (r [Time]) */
int64_t aware_sdl_time_ticks_ms(void);
double aware_sdl_time_delta(void);
void aware_sdl_time_sleep_ms(int64_t ms);

#endif /* AWARE_SDL3_BRIDGE_H */
