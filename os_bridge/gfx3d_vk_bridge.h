/* Aware Official 3D Graphics OS Bridge Header (Zone 1 — Vulkan 1.4 Backend)
 * Implements the exact same backend-agnostic C11 ABI as os_bridge/gfx3d_gl_bridge.h
 * for os_bridge/gfx3d.aware so games switch backends via `--gfx3d=vulkan` with
 * zero Aware source changes.
 */
#ifndef AWARE_GFX3D_VK_BRIDGE_H
#define AWARE_GFX3D_VK_BRIDGE_H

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

#ifndef AWARE_CONST_SLICE_Float_DEFINED
#define AWARE_CONST_SLICE_Float_DEFINED
typedef struct {
    const double *ptr;
    int64_t len;
} AwareConstSlice_Float;
#endif

#ifndef AWARE_CONST_SLICE_Int_DEFINED
#define AWARE_CONST_SLICE_Int_DEFINED
typedef struct {
    const int64_t *ptr;
    int64_t len;
} AwareConstSlice_Int;
#endif

/* Lifecycle & Window / Frame Control (w [Display]) */
int64_t aware_gfx3d_open(AwareString title, int64_t width, int64_t height);
void aware_gfx3d_close(void);
void aware_gfx3d_begin_frame(double r, double g, double b);
void aware_gfx3d_end_frame(void);
void aware_gfx3d_clear_depth(void);
void aware_gfx3d_set_unlit(bool enabled);

/* Camera & Lighting (w [Display]) */
void aware_gfx3d_set_camera(
    double eye_x,
    double eye_y,
    double eye_z,
    double target_x,
    double target_y,
    double target_z,
    double fov_deg,
    double near_z,
    double far_z
);
void aware_gfx3d_set_light(
    double dir_x,
    double dir_y,
    double dir_z,
    double r,
    double g,
    double b
);
void aware_gfx3d_set_ambient(double r, double g, double b);
void aware_gfx3d_point_light_set(
    int64_t index,
    double x,
    double y,
    double z,
    double r,
    double g,
    double b,
    double intensity,
    double radius
);
void aware_gfx3d_point_light_disable(int64_t index);
void aware_gfx3d_point_lights_clear(void);
void aware_gfx3d_shadows_set_enabled(int64_t enabled);
void aware_gfx3d_shadows_set_bounds(double half_extent, double near_plane, double far_plane);
void aware_gfx3d_shadows_set_bias(double bias);
void aware_gfx3d_shadows_set_cast(int64_t enabled);
void aware_gfx3d_shadows_set_center(double x, double y, double z);

/* Mesh & Texture Handles and Drawing (w [Display]) */
int64_t aware_gfx3d_mesh_create(AwareConstSlice_Float verts, AwareConstSlice_Int indices);
void aware_gfx3d_mesh_destroy(int64_t handle);
int64_t aware_gfx3d_texture_create(AwareConstSlice_Int rgba, int64_t width, int64_t height);
void aware_gfx3d_texture_destroy(int64_t handle);
void aware_gfx3d_bind_texture(int64_t handle);
int64_t aware_gfx3d_glb_primitive_count(AwareString path);
int64_t aware_gfx3d_load_glb_mesh(AwareString path);
int64_t aware_gfx3d_load_glb_texture(AwareString path);
int64_t aware_gfx3d_load_glb_mesh_at(AwareString path, int64_t prim_index);
int64_t aware_gfx3d_load_glb_texture_at(AwareString path, int64_t prim_index);
int64_t aware_gfx3d_glb_open(AwareString path);
void aware_gfx3d_glb_close(int64_t doc);
int64_t aware_gfx3d_glb_doc_primitive_count(int64_t doc);
int64_t aware_gfx3d_glb_doc_load_mesh(int64_t doc, int64_t prim_index);
int64_t aware_gfx3d_glb_doc_load_texture(int64_t doc, int64_t prim_index);
void aware_gfx3d_draw_mesh(int64_t handle, AwareConstSlice_Float model_mat);
void aware_gfx3d_draw_mesh_trs(
    int64_t handle,
    double tx,
    double ty,
    double tz,
    double rx,
    double ry,
    double rz,
    double sx,
    double sy,
    double sz
);
void aware_gfx3d_draw_mesh_trs_tinted(
    int64_t handle,
    double tx,
    double ty,
    double tz,
    double rx,
    double ry,
    double rz,
    double sx,
    double sy,
    double sz,
    double r,
    double g,
    double b,
    double a
);

/* 2D Screen-Space HUD / Overlay Pass (w [Display]) */
void aware_gfx3d_draw_rect(
    double x,
    double y,
    double w,
    double h,
    double r,
    double g,
    double b,
    double a
);
void aware_gfx3d_draw_line(
    double x1,
    double y1,
    double x2,
    double y2,
    double r,
    double g,
    double b,
    double a
);
void aware_gfx3d_draw_text(
    AwareString text,
    double x,
    double y,
    double scale,
    double r,
    double g,
    double b,
    double a
);

/* Backend Introspection & Window Size (r [Display]) */
AwareString aware_gfx3d_backend_name(void);
AwareString aware_gfx3d_version_string(void);
int64_t aware_gfx3d_window_width(void);
int64_t aware_gfx3d_window_height(void);

/* Input & Frame Timing (r [Input] / w [Input] / r [Time]) */
int64_t aware_gfx3d_poll_event(void);
int64_t aware_gfx3d_key_down(int64_t scancode);
int64_t aware_gfx3d_mouse_x(void);
int64_t aware_gfx3d_mouse_y(void);
int64_t aware_gfx3d_mouse_down(int64_t button);
bool aware_gfx3d_set_relative_mouse(bool enabled);
double aware_gfx3d_mouse_dx(void);
double aware_gfx3d_mouse_dy(void);
int64_t aware_gfx3d_time_ticks_ms(void);
int64_t aware_gfx3d_time_ticks_us(void);
double aware_gfx3d_time_delta(void);

/* Audio (w [Audio]) */
void aware_gfx3d_audio_beep(double freq, int64_t duration_ms);

#endif /* AWARE_GFX3D_VK_BRIDGE_H */
