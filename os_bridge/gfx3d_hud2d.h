/* Aware Official 3D Graphics Bridge — Shared 2D HUD / Overlay Vertex Builder (Zone 1)
 *
 * Zero-dependency C11 header shared by both OpenGL 4.6 Core (gfx3d_gl_bridge.c)
 * and Vulkan 1.4 (gfx3d_vk_bridge.c) to build identical screen-space 2D overlay
 * geometry (filled rectangles, line segments, and built-in 5x7 ASCII bitmap text)
 * rendered on top of the 3D scene with depth testing disabled and alpha blending.
 */
#ifndef AWARE_GFX3D_HUD2D_H
#define AWARE_GFX3D_HUD2D_H

#include <math.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define AWARE_HUD2D_MAX_VERTS 262144u

typedef struct {
    float x;
    float y;
    float r;
    float g;
    float b;
    float a;
} AwareHud2dVert;

typedef struct {
    AwareHud2dVert *verts;
    size_t count;
    size_t cap;
} AwareHud2dBuffer;

/* Compact 5x7 printable ASCII bitmap font (0x20 ' ' .. 0x7E '~', 95 glyphs).
 * Each glyph has 5 column bytes; bit 0 is top row (y=0), bit 6 is bottom row (y=6).
 */
static const uint8_t k_aware_hud_font5x7[95][5] = {
    { 0x00, 0x00, 0x00, 0x00, 0x00 }, /* 0x20 ' ' */
    { 0x00, 0x00, 0x5f, 0x00, 0x00 }, /* 0x21 '!' */
    { 0x00, 0x07, 0x00, 0x07, 0x00 }, /* 0x22 '"' */
    { 0x14, 0x7f, 0x14, 0x7f, 0x14 }, /* 0x23 '#' */
    { 0x24, 0x2a, 0x7f, 0x2a, 0x12 }, /* 0x24 '$' */
    { 0x23, 0x13, 0x08, 0x64, 0x62 }, /* 0x25 '%' */
    { 0x36, 0x49, 0x55, 0x22, 0x50 }, /* 0x26 '&' */
    { 0x00, 0x05, 0x03, 0x00, 0x00 }, /* 0x27 ''' */
    { 0x00, 0x1c, 0x22, 0x41, 0x00 }, /* 0x28 '(' */
    { 0x00, 0x41, 0x22, 0x1c, 0x00 }, /* 0x29 ')' */
    { 0x14, 0x08, 0x3e, 0x08, 0x14 }, /* 0x2A '*' */
    { 0x08, 0x08, 0x3e, 0x08, 0x08 }, /* 0x2B '+' */
    { 0x00, 0x50, 0x30, 0x00, 0x00 }, /* 0x2C ',' */
    { 0x08, 0x08, 0x08, 0x08, 0x08 }, /* 0x2D '-' */
    { 0x00, 0x60, 0x60, 0x00, 0x00 }, /* 0x2E '.' */
    { 0x20, 0x10, 0x08, 0x04, 0x02 }, /* 0x2F '/' */
    { 0x3e, 0x51, 0x49, 0x45, 0x3e }, /* 0x30 '0' */
    { 0x00, 0x42, 0x7f, 0x40, 0x00 }, /* 0x31 '1' */
    { 0x42, 0x61, 0x51, 0x49, 0x46 }, /* 0x32 '2' */
    { 0x21, 0x41, 0x45, 0x4b, 0x31 }, /* 0x33 '3' */
    { 0x18, 0x14, 0x12, 0x7f, 0x10 }, /* 0x34 '4' */
    { 0x27, 0x45, 0x45, 0x45, 0x39 }, /* 0x35 '5' */
    { 0x3c, 0x4a, 0x49, 0x49, 0x30 }, /* 0x36 '6' */
    { 0x01, 0x71, 0x09, 0x05, 0x03 }, /* 0x37 '7' */
    { 0x36, 0x49, 0x49, 0x49, 0x36 }, /* 0x38 '8' */
    { 0x06, 0x49, 0x49, 0x29, 0x1e }, /* 0x39 '9' */
    { 0x00, 0x36, 0x36, 0x00, 0x00 }, /* 0x3A ':' */
    { 0x00, 0x56, 0x36, 0x00, 0x00 }, /* 0x3B ';' */
    { 0x08, 0x14, 0x22, 0x41, 0x00 }, /* 0x3C '<' */
    { 0x14, 0x14, 0x14, 0x14, 0x14 }, /* 0x3D '=' */
    { 0x00, 0x41, 0x22, 0x14, 0x08 }, /* 0x3E '>' */
    { 0x02, 0x01, 0x51, 0x09, 0x06 }, /* 0x3F '?' */
    { 0x32, 0x49, 0x79, 0x41, 0x3e }, /* 0x40 '@' */
    { 0x7e, 0x11, 0x11, 0x11, 0x7e }, /* 0x41 'A' */
    { 0x7f, 0x49, 0x49, 0x49, 0x36 }, /* 0x42 'B' */
    { 0x3e, 0x41, 0x41, 0x41, 0x22 }, /* 0x43 'C' */
    { 0x7f, 0x41, 0x41, 0x22, 0x1c }, /* 0x44 'D' */
    { 0x7f, 0x49, 0x49, 0x49, 0x41 }, /* 0x45 'E' */
    { 0x7f, 0x09, 0x09, 0x09, 0x01 }, /* 0x46 'F' */
    { 0x3e, 0x41, 0x49, 0x49, 0x7a }, /* 0x47 'G' */
    { 0x7f, 0x08, 0x08, 0x08, 0x7f }, /* 0x48 'H' */
    { 0x00, 0x41, 0x7f, 0x41, 0x00 }, /* 0x49 'I' */
    { 0x20, 0x40, 0x41, 0x3f, 0x01 }, /* 0x4A 'J' */
    { 0x7f, 0x08, 0x14, 0x22, 0x41 }, /* 0x4B 'K' */
    { 0x7f, 0x40, 0x40, 0x40, 0x40 }, /* 0x4C 'L' */
    { 0x7f, 0x02, 0x0c, 0x02, 0x7f }, /* 0x4D 'M' */
    { 0x7f, 0x04, 0x08, 0x10, 0x7f }, /* 0x4E 'N' */
    { 0x3e, 0x41, 0x41, 0x41, 0x3e }, /* 0x4F 'O' */
    { 0x7f, 0x09, 0x09, 0x09, 0x06 }, /* 0x50 'P' */
    { 0x3e, 0x41, 0x51, 0x21, 0x5e }, /* 0x51 'Q' */
    { 0x7f, 0x09, 0x19, 0x29, 0x46 }, /* 0x52 'R' */
    { 0x46, 0x49, 0x49, 0x49, 0x31 }, /* 0x53 'S' */
    { 0x01, 0x01, 0x7f, 0x01, 0x01 }, /* 0x54 'T' */
    { 0x3f, 0x40, 0x40, 0x40, 0x3f }, /* 0x55 'U' */
    { 0x1f, 0x20, 0x40, 0x20, 0x1f }, /* 0x56 'V' */
    { 0x3f, 0x40, 0x38, 0x40, 0x3f }, /* 0x57 'W' */
    { 0x63, 0x14, 0x08, 0x14, 0x63 }, /* 0x58 'X' */
    { 0x07, 0x08, 0x70, 0x08, 0x07 }, /* 0x59 'Y' */
    { 0x61, 0x51, 0x49, 0x45, 0x43 }, /* 0x5A 'Z' */
    { 0x00, 0x7f, 0x41, 0x41, 0x00 }, /* 0x5B '[' */
    { 0x02, 0x04, 0x08, 0x10, 0x20 }, /* 0x5C '\' */
    { 0x00, 0x41, 0x41, 0x7f, 0x00 }, /* 0x5D ']' */
    { 0x04, 0x02, 0x01, 0x02, 0x04 }, /* 0x5E '^' */
    { 0x40, 0x40, 0x40, 0x40, 0x40 }, /* 0x5F '_' */
    { 0x00, 0x01, 0x02, 0x04, 0x00 }, /* 0x60 '`' */
    { 0x20, 0x54, 0x54, 0x54, 0x78 }, /* 0x61 'a' */
    { 0x7f, 0x48, 0x44, 0x44, 0x38 }, /* 0x62 'b' */
    { 0x38, 0x44, 0x44, 0x44, 0x20 }, /* 0x63 'c' */
    { 0x38, 0x44, 0x44, 0x48, 0x7f }, /* 0x64 'd' */
    { 0x38, 0x54, 0x54, 0x54, 0x18 }, /* 0x65 'e' */
    { 0x08, 0x7e, 0x09, 0x01, 0x02 }, /* 0x66 'f' */
    { 0x0c, 0x52, 0x52, 0x52, 0x3e }, /* 0x67 'g' */
    { 0x7f, 0x08, 0x04, 0x04, 0x78 }, /* 0x68 'h' */
    { 0x00, 0x44, 0x7d, 0x40, 0x00 }, /* 0x69 'i' */
    { 0x20, 0x40, 0x44, 0x3d, 0x00 }, /* 0x6A 'j' */
    { 0x7f, 0x10, 0x28, 0x44, 0x00 }, /* 0x6B 'k' */
    { 0x00, 0x41, 0x7f, 0x40, 0x00 }, /* 0x6C 'l' */
    { 0x7c, 0x04, 0x18, 0x04, 0x78 }, /* 0x6D 'm' */
    { 0x7c, 0x08, 0x04, 0x04, 0x78 }, /* 0x6E 'n' */
    { 0x38, 0x44, 0x44, 0x44, 0x38 }, /* 0x6F 'o' */
    { 0x7c, 0x14, 0x14, 0x14, 0x08 }, /* 0x70 'p' */
    { 0x08, 0x14, 0x14, 0x18, 0x7c }, /* 0x71 'q' */
    { 0x7c, 0x08, 0x04, 0x04, 0x08 }, /* 0x72 'r' */
    { 0x48, 0x54, 0x54, 0x54, 0x20 }, /* 0x73 's' */
    { 0x04, 0x3f, 0x44, 0x40, 0x20 }, /* 0x74 't' */
    { 0x3c, 0x40, 0x40, 0x20, 0x7c }, /* 0x75 'u' */
    { 0x1c, 0x20, 0x40, 0x20, 0x1c }, /* 0x76 'v' */
    { 0x3c, 0x40, 0x30, 0x40, 0x3c }, /* 0x77 'w' */
    { 0x44, 0x28, 0x10, 0x28, 0x44 }, /* 0x78 'x' */
    { 0x0c, 0x50, 0x50, 0x50, 0x3c }, /* 0x79 'y' */
    { 0x44, 0x64, 0x54, 0x4c, 0x44 }, /* 0x7A 'z' */
    { 0x00, 0x08, 0x36, 0x41, 0x00 }, /* 0x7B '{' */
    { 0x00, 0x00, 0x7f, 0x00, 0x00 }, /* 0x7C '|' */
    { 0x00, 0x41, 0x36, 0x08, 0x00 }, /* 0x7D '}' */
    { 0x10, 0x08, 0x08, 0x10, 0x08 }  /* 0x7E '~' */
};

static inline float aware_hud2d_clamp01(double v) {
    if (v <= 0.0) {
        return 0.0f;
    }
    if (v >= 1.0) {
        return 1.0f;
    }
    return (float)v;
}

static inline void aware_hud2d_free(AwareHud2dBuffer *buf) {
    if (buf == NULL) {
        return;
    }
    free(buf->verts);
    buf->verts = NULL;
    buf->count = 0u;
    buf->cap = 0u;
}

static inline void aware_hud2d_clear(AwareHud2dBuffer *buf) {
    if (buf != NULL) {
        buf->count = 0u;
    }
}

static inline bool aware_hud2d_reserve(AwareHud2dBuffer *buf, size_t extra) {
    if (buf == NULL) {
        return false;
    }
    if (extra > AWARE_HUD2D_MAX_VERTS || buf->count > AWARE_HUD2D_MAX_VERTS - extra) {
        return false;
    }
    size_t need = buf->count + extra;
    if (need <= buf->cap) {
        return true;
    }
    size_t new_cap = (buf->cap == 0u) ? 4096u : buf->cap;
    while (new_cap < need) {
        if (new_cap >= AWARE_HUD2D_MAX_VERTS / 2u) {
            new_cap = AWARE_HUD2D_MAX_VERTS;
            break;
        }
        new_cap *= 2u;
    }
    AwareHud2dVert *grown =
        (AwareHud2dVert *)realloc(buf->verts, new_cap * sizeof(AwareHud2dVert));
    if (grown == NULL) {
        return false;
    }
    buf->verts = grown;
    buf->cap = new_cap;
    return true;
}

static inline void aware_hud2d_push_quad_px(
    AwareHud2dBuffer *buf,
    float hud_w,
    float hud_h,
    float x0,
    float y0,
    float x1,
    float y1,
    float x2,
    float y2,
    float x3,
    float y3,
    float r,
    float g,
    float b,
    float a
) {
    if (!aware_hud2d_reserve(buf, 6u)) {
        return;
    }
    float inv_w = 2.0f / hud_w;
    float inv_h = 2.0f / hud_h;
    float nx0 = x0 * inv_w - 1.0f;
    float ny0 = 1.0f - y0 * inv_h;
    float nx1 = x1 * inv_w - 1.0f;
    float ny1 = 1.0f - y1 * inv_h;
    float nx2 = x2 * inv_w - 1.0f;
    float ny2 = 1.0f - y2 * inv_h;
    float nx3 = x3 * inv_w - 1.0f;
    float ny3 = 1.0f - y3 * inv_h;

    AwareHud2dVert *v = &buf->verts[buf->count];
    v[0].x = nx0; v[0].y = ny0; v[0].r = r; v[0].g = g; v[0].b = b; v[0].a = a;
    v[1].x = nx1; v[1].y = ny1; v[1].r = r; v[1].g = g; v[1].b = b; v[1].a = a;
    v[2].x = nx2; v[2].y = ny2; v[2].r = r; v[2].g = g; v[2].b = b; v[2].a = a;
    v[3].x = nx0; v[3].y = ny0; v[3].r = r; v[3].g = g; v[3].b = b; v[3].a = a;
    v[4].x = nx2; v[4].y = ny2; v[4].r = r; v[4].g = g; v[4].b = b; v[4].a = a;
    v[5].x = nx3; v[5].y = ny3; v[5].r = r; v[5].g = g; v[5].b = b; v[5].a = a;
    buf->count += 6u;
}

static inline void aware_hud2d_push_rect(
    AwareHud2dBuffer *buf,
    float hud_w,
    float hud_h,
    double x,
    double y,
    double w,
    double h,
    double r,
    double g,
    double b,
    double a
) {
    if (hud_w <= 0.0f || hud_h <= 0.0f || w <= 0.0 || h <= 0.0) {
        return;
    }
    float cr = aware_hud2d_clamp01(r);
    float cg = aware_hud2d_clamp01(g);
    float cb = aware_hud2d_clamp01(b);
    float ca = aware_hud2d_clamp01(a);
    float fx0 = (float)x;
    float fy0 = (float)y;
    float fx1 = (float)(x + w);
    float fy1 = (float)(y + h);
    aware_hud2d_push_quad_px(
        buf,
        hud_w,
        hud_h,
        fx0,
        fy0,
        fx1,
        fy0,
        fx1,
        fy1,
        fx0,
        fy1,
        cr,
        cg,
        cb,
        ca
    );
}

static inline void aware_hud2d_push_line(
    AwareHud2dBuffer *buf,
    float hud_w,
    float hud_h,
    double x1,
    double y1,
    double x2,
    double y2,
    double r,
    double g,
    double b,
    double a
) {
    if (hud_w <= 0.0f || hud_h <= 0.0f) {
        return;
    }
    float cr = aware_hud2d_clamp01(r);
    float cg = aware_hud2d_clamp01(g);
    float cb = aware_hud2d_clamp01(b);
    float ca = aware_hud2d_clamp01(a);
    float fx1 = (float)x1;
    float fy1 = (float)y1;
    float fx2 = (float)x2;
    float fy2 = (float)y2;
    float dx = fx2 - fx1;
    float dy = fy2 - fy1;
    float len = sqrtf(dx * dx + dy * dy);
    const float half_w = 0.75f;
    if (len < 1e-4f) {
        aware_hud2d_push_quad_px(
            buf,
            hud_w,
            hud_h,
            fx1 - half_w,
            fy1 - half_w,
            fx1 + half_w,
            fy1 - half_w,
            fx1 + half_w,
            fy1 + half_w,
            fx1 - half_w,
            fy1 + half_w,
            cr,
            cg,
            cb,
            ca
        );
        return;
    }
    float px = (-dy / len) * half_w;
    float py = (dx / len) * half_w;
    aware_hud2d_push_quad_px(
        buf,
        hud_w,
        hud_h,
        fx1 - px,
        fy1 - py,
        fx2 - px,
        fy2 - py,
        fx2 + px,
        fy2 + py,
        fx1 + px,
        fy1 + py,
        cr,
        cg,
        cb,
        ca
    );
}

static inline void aware_hud2d_push_text(
    AwareHud2dBuffer *buf,
    float hud_w,
    float hud_h,
    const char *text,
    size_t len,
    double x,
    double y,
    double scale,
    double r,
    double g,
    double b,
    double a
) {
    if (hud_w <= 0.0f || hud_h <= 0.0f || text == NULL || len == 0u) {
        return;
    }
    float s = (scale > 0.0) ? (float)scale : 1.0f;
    float cr = aware_hud2d_clamp01(r);
    float cg = aware_hud2d_clamp01(g);
    float cb = aware_hud2d_clamp01(b);
    float ca = aware_hud2d_clamp01(a);

    float origin_x = (float)x;
    float pen_x = origin_x;
    float pen_y = (float)y;

    for (size_t i = 0u; i < len; ++i) {
        unsigned char ch = (unsigned char)text[i];
        if (ch == (unsigned char)'\n') {
            pen_x = origin_x;
            pen_y += 9.0f * s;
            continue;
        }
        if (ch == (unsigned char)'\r') {
            continue;
        }
        if (ch == (unsigned char)'\t') {
            pen_x += 24.0f * s;
            continue;
        }
        if (ch < 0x20u || ch > 0x7Eu) {
            ch = (unsigned char)'?';
        }
        const uint8_t *cols = k_aware_hud_font5x7[ch - 0x20u];
        /* Merge horizontal runs per row into single quads to keep vertex counts small. */
        for (int row = 0; row < 7; ++row) {
            uint8_t mask = (uint8_t)(1u << (unsigned)row);
            int col = 0;
            while (col < 5) {
                if ((cols[col] & mask) == 0u) {
                    col += 1;
                    continue;
                }
                int run_start = col;
                while (col < 5 && (cols[col] & mask) != 0u) {
                    col += 1;
                }
                float rx0 = pen_x + (float)run_start * s;
                float ry0 = pen_y + (float)row * s;
                float rx1 = pen_x + (float)col * s;
                float ry1 = ry0 + s;
                aware_hud2d_push_quad_px(
                    buf,
                    hud_w,
                    hud_h,
                    rx0,
                    ry0,
                    rx1,
                    ry0,
                    rx1,
                    ry1,
                    rx0,
                    ry1,
                    cr,
                    cg,
                    cb,
                    ca
                );
            }
        }
        pen_x += 6.0f * s;
    }
}

#endif /* AWARE_GFX3D_HUD2D_H */
