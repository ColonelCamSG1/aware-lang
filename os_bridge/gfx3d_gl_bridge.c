/* Aware Official 3D Graphics OS Bridge Implementation (Zone 1 — OpenGL 4.6 Core)
 *
 * Implements the backend-agnostic `os_bridge/gfx3d.aware` interface using:
 *   - SDL3 windowing + OpenGL 4.6 Core context (24-bit hardware depth buffer)
 *   - Dynamic GL 4.6 Core symbol loading via `SDL_GL_GetProcAddress` (zero GLAD/GLEW deps)
 *   - Embedded GLSL 4.60 Core (`#version 460 core`) directional + ambient lit vertex-color shader
 *   - Fixed-capacity handle-based VAO/VBO/EBO mesh table with zero per-frame heap allocations
 */
#include "gfx3d_gl_bridge.h"
#include "gfx3d_hud2d.h"

#include <SDL3/SDL.h>

#if defined(__has_include)
#if __has_include(<GL/glcorearb.h>)
#include <GL/glcorearb.h>
#define AWARE_HAVE_GLCOREARB 1
#endif
#endif

#ifndef AWARE_HAVE_GLCOREARB
#include <SDL3/SDL_opengl.h>
#include <SDL3/SDL_opengl_glext.h>
#endif

#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef AWARE_PI
#define AWARE_PI 3.14159265358979323846
#endif

#define AWARE_GFX3D_MAX_MESHES 512
#define AWARE_GFX3D_MAX_TEXTURES 256
#define AWARE_GFX3D_MAX_TEXTURE_DIM 8192
#define AWARE_GFX3D_MAX_POINT_LIGHTS 8
#define AWARE_GFX3D_SHADOW_MAP_SIZE 2048
#define AWARE_GFX3D_VERTEX_STRIDE 11 /* px, py, pz, nx, ny, nz, r, g, b, u, v */

/* --- OpenGL 4.6 Core Function Pointers (loaded via SDL_GL_GetProcAddress) --- */
typedef const GLubyte *(APIENTRYP AwarePFNGLGetString)(GLenum name);
typedef GLenum (APIENTRYP AwarePFNGLGetError)(void);
typedef void (APIENTRYP AwarePFNGLViewport)(GLint x, GLint y, GLsizei width, GLsizei height);
typedef void (APIENTRYP AwarePFNGLEnable)(GLenum cap);
typedef void (APIENTRYP AwarePFNGLDisable)(GLenum cap);
typedef void (APIENTRYP AwarePFNGLBlendFunc)(GLenum sfactor, GLenum dfactor);
typedef void (APIENTRYP AwarePFNGLDepthFunc)(GLenum func);
typedef void (APIENTRYP AwarePFNGLCullFace)(GLenum mode);
typedef void (APIENTRYP AwarePFNGLFrontFace)(GLenum mode);
typedef void (APIENTRYP AwarePFNGLClearColor)(GLfloat red, GLfloat green, GLfloat blue, GLfloat alpha);
typedef void (APIENTRYP AwarePFNGLClear)(GLbitfield mask);
typedef GLuint (APIENTRYP AwarePFNGLCreateShader)(GLenum type);
typedef void (APIENTRYP AwarePFNGLShaderSource)(GLuint shader, GLsizei count, const GLchar *const *string, const GLint *length);
typedef void (APIENTRYP AwarePFNGLCompileShader)(GLuint shader);
typedef void (APIENTRYP AwarePFNGLGetShaderiv)(GLuint shader, GLenum pname, GLint *params);
typedef void (APIENTRYP AwarePFNGLGetShaderInfoLog)(GLuint shader, GLsizei bufSize, GLsizei *length, GLchar *infoLog);
typedef void (APIENTRYP AwarePFNGLDeleteShader)(GLuint shader);
typedef GLuint (APIENTRYP AwarePFNGLCreateProgram)(void);
typedef void (APIENTRYP AwarePFNGLAttachShader)(GLuint program, GLuint shader);
typedef void (APIENTRYP AwarePFNGLLinkProgram)(GLuint program);
typedef void (APIENTRYP AwarePFNGLGetProgramiv)(GLuint program, GLenum pname, GLint *params);
typedef void (APIENTRYP AwarePFNGLGetProgramInfoLog)(GLuint program, GLsizei bufSize, GLsizei *length, GLchar *infoLog);
typedef void (APIENTRYP AwarePFNGLUseProgram)(GLuint program);
typedef void (APIENTRYP AwarePFNGLDeleteProgram)(GLuint program);
typedef GLint (APIENTRYP AwarePFNGLGetUniformLocation)(GLuint program, const GLchar *name);
typedef void (APIENTRYP AwarePFNGLUniformMatrix4fv)(GLint location, GLsizei count, GLboolean transpose, const GLfloat *value);
typedef void (APIENTRYP AwarePFNGLUniform3f)(GLint location, GLfloat v0, GLfloat v1, GLfloat v2);
typedef void (APIENTRYP AwarePFNGLUniform4fv)(GLint location, GLsizei count, const GLfloat *value);
typedef void (APIENTRYP AwarePFNGLUniform1i)(GLint location, GLint v0);
typedef void (APIENTRYP AwarePFNGLGenVertexArrays)(GLsizei n, GLuint *arrays);
typedef void (APIENTRYP AwarePFNGLBindVertexArray)(GLuint array);
typedef void (APIENTRYP AwarePFNGLDeleteVertexArrays)(GLsizei n, const GLuint *arrays);
typedef void (APIENTRYP AwarePFNGLGenBuffers)(GLsizei n, GLuint *buffers);
typedef void (APIENTRYP AwarePFNGLBindBuffer)(GLenum target, GLuint buffer);
typedef void (APIENTRYP AwarePFNGLBufferData)(GLenum target, GLsizeiptr size, const void *data, GLenum usage);
typedef void (APIENTRYP AwarePFNGLBufferSubData)(GLenum target, GLintptr offset, GLsizeiptr size, const void *data);
typedef void (APIENTRYP AwarePFNGLDeleteBuffers)(GLsizei n, const GLuint *buffers);
typedef void (APIENTRYP AwarePFNGLEnableVertexAttribArray)(GLuint index);
typedef void (APIENTRYP AwarePFNGLVertexAttribPointer)(GLuint index, GLint size, GLenum type, GLboolean normalized, GLsizei stride, const void *pointer);
typedef void (APIENTRYP AwarePFNGLDrawArrays)(GLenum mode, GLint first, GLsizei count);
typedef void (APIENTRYP AwarePFNGLDrawElements)(GLenum mode, GLsizei count, GLenum type, const void *indices);
typedef void (APIENTRYP AwarePFNGLGenTextures)(GLsizei n, GLuint *textures);
typedef void (APIENTRYP AwarePFNGLDeleteTextures)(GLsizei n, const GLuint *textures);
typedef void (APIENTRYP AwarePFNGLActiveTexture)(GLenum texture);
typedef void (APIENTRYP AwarePFNGLBindTexture)(GLenum target, GLuint texture);
typedef void (APIENTRYP AwarePFNGLTexParameteri)(GLenum target, GLenum pname, GLint param);
typedef void (APIENTRYP AwarePFNGLTexParameterfv)(GLenum target, GLenum pname, const GLfloat *params);
typedef void (APIENTRYP AwarePFNGLTexImage2D)(GLenum target, GLint level, GLint internalformat, GLsizei width, GLsizei height, GLint border, GLenum format, GLenum type, const void *pixels);
typedef void (APIENTRYP AwarePFNGLPixelStorei)(GLenum pname, GLint param);
typedef void (APIENTRYP AwarePFNGLGenFramebuffers)(GLsizei n, GLuint *framebuffers);
typedef void (APIENTRYP AwarePFNGLDeleteFramebuffers)(GLsizei n, const GLuint *framebuffers);
typedef void (APIENTRYP AwarePFNGLBindFramebuffer)(GLenum target, GLuint framebuffer);
typedef void (APIENTRYP AwarePFNGLFramebufferTexture2D)(GLenum target, GLenum attachment, GLenum textarget, GLuint texture, GLint level);
typedef GLenum (APIENTRYP AwarePFNGLCheckFramebufferStatus)(GLenum target);
typedef void (APIENTRYP AwarePFNGLDrawBuffer)(GLenum buf);
typedef void (APIENTRYP AwarePFNGLReadBuffer)(GLenum src);

typedef struct {
    AwarePFNGLGetString GetString;
    AwarePFNGLGetError GetError;
    AwarePFNGLViewport Viewport;
    AwarePFNGLEnable Enable;
    AwarePFNGLDisable Disable;
    AwarePFNGLBlendFunc BlendFunc;
    AwarePFNGLDepthFunc DepthFunc;
    AwarePFNGLCullFace CullFace;
    AwarePFNGLFrontFace FrontFace;
    AwarePFNGLClearColor ClearColor;
    AwarePFNGLClear Clear;
    AwarePFNGLCreateShader CreateShader;
    AwarePFNGLShaderSource ShaderSource;
    AwarePFNGLCompileShader CompileShader;
    AwarePFNGLGetShaderiv GetShaderiv;
    AwarePFNGLGetShaderInfoLog GetShaderInfoLog;
    AwarePFNGLDeleteShader DeleteShader;
    AwarePFNGLCreateProgram CreateProgram;
    AwarePFNGLAttachShader AttachShader;
    AwarePFNGLLinkProgram LinkProgram;
    AwarePFNGLGetProgramiv GetProgramiv;
    AwarePFNGLGetProgramInfoLog GetProgramInfoLog;
    AwarePFNGLUseProgram UseProgram;
    AwarePFNGLDeleteProgram DeleteProgram;
    AwarePFNGLGetUniformLocation GetUniformLocation;
    AwarePFNGLUniformMatrix4fv UniformMatrix4fv;
    AwarePFNGLUniform3f Uniform3f;
    AwarePFNGLUniform4fv Uniform4fv;
    AwarePFNGLUniform1i Uniform1i;
    AwarePFNGLGenVertexArrays GenVertexArrays;
    AwarePFNGLBindVertexArray BindVertexArray;
    AwarePFNGLDeleteVertexArrays DeleteVertexArrays;
    AwarePFNGLGenBuffers GenBuffers;
    AwarePFNGLBindBuffer BindBuffer;
    AwarePFNGLBufferData BufferData;
    AwarePFNGLBufferSubData BufferSubData;
    AwarePFNGLDeleteBuffers DeleteBuffers;
    AwarePFNGLEnableVertexAttribArray EnableVertexAttribArray;
    AwarePFNGLVertexAttribPointer VertexAttribPointer;
    AwarePFNGLDrawArrays DrawArrays;
    AwarePFNGLDrawElements DrawElements;
    AwarePFNGLGenTextures GenTextures;
    AwarePFNGLDeleteTextures DeleteTextures;
    AwarePFNGLActiveTexture ActiveTexture;
    AwarePFNGLBindTexture BindTexture;
    AwarePFNGLTexParameteri TexParameteri;
    AwarePFNGLTexParameterfv TexParameterfv;
    AwarePFNGLTexImage2D TexImage2D;
    AwarePFNGLPixelStorei PixelStorei;
    AwarePFNGLGenFramebuffers GenFramebuffers;
    AwarePFNGLDeleteFramebuffers DeleteFramebuffers;
    AwarePFNGLBindFramebuffer BindFramebuffer;
    AwarePFNGLFramebufferTexture2D FramebufferTexture2D;
    AwarePFNGLCheckFramebufferStatus CheckFramebufferStatus;
    AwarePFNGLDrawBuffer DrawBuffer;
    AwarePFNGLReadBuffer ReadBuffer;
} AwareGL46Procs;

typedef struct {
    bool is_clear_depth;
    GLuint vao;
    GLsizei index_count;
    GLuint tex;
    bool cast_shadow;
    bool unlit;
    float model[16];
    float mvp[16];
    float tint[4];
} AwareGlDrawCmd;

typedef struct {
    bool is_mesh;
    GLuint vao;
    GLuint vbo;
    GLuint ebo;
    GLuint tex;
} AwareGlDeferredDelete;

typedef struct {
    bool active;
    GLuint vao;
    GLuint vbo;
    GLuint ebo;
    GLsizei index_count;
} AwareGfx3dMeshSlot;

typedef struct {
    bool active;
    GLuint tex;
    int width;
    int height;
} AwareGfx3dTextureSlot;

static SDL_Window *g_gfx_window = NULL;
static SDL_GLContext g_gfx_gl_ctx = NULL;
static AwareGL46Procs g_gl;
static bool g_gl_loaded = false;

static GLuint g_shader_program = 0u;
static GLint g_loc_mvp = -1;
static GLint g_loc_model = -1;
static GLint g_loc_light_vp = -1;
static GLint g_loc_light_dir = -1;
static GLint g_loc_light_color = -1;
static GLint g_loc_ambient_color = -1;
static GLint g_loc_pt_pos_radius = -1;
static GLint g_loc_pt_color_intensity = -1;
static GLint g_loc_shadow_params = -1;
static GLint g_loc_tex = -1;
static GLint g_loc_shadow_map = -1;
static GLint g_loc_tint = -1;
static GLint g_loc_unlit = -1;

static GLuint g_shadow_program = 0u;
static GLint g_loc_shadow_mvp = -1;
static GLuint g_shadow_fbo = 0u;
static GLuint g_shadow_tex = 0u;

static GLuint g_hud_program = 0u;
static GLuint g_hud_vao = 0u;
static GLuint g_hud_vbo = 0u;
static size_t g_hud_vbo_cap = 0u;
static AwareHud2dBuffer g_hud_buf = { NULL, 0u, 0u };

static bool g_shadows_enabled = false;
static bool g_shadow_cast_enabled = true;
static bool g_unlit = false;
static float g_shadow_half_extent = 15.0f;
static float g_shadow_near = 0.5f;
static float g_shadow_far = 60.0f;
static float g_shadow_bias = 0.002f;
static float g_shadow_center[3] = { 0.0f, 0.0f, 0.0f };
static float g_light_vp_mat[16];
static SDL_AudioStream *g_gfx3d_beep_stream = NULL;

static bool g_gl_recording = false;
static float g_gl_clear_color[3] = { 0.0f, 0.0f, 0.0f };
static AwareGlDrawCmd *g_gl_draw_cmds = NULL;
static size_t g_gl_draw_cmd_count = 0u;
static size_t g_gl_draw_cmd_cap = 0u;
static AwareGlDeferredDelete *g_gl_deferred_deletes = NULL;
static size_t g_gl_deferred_delete_count = 0u;
static size_t g_gl_deferred_delete_cap = 0u;

static AwareGfx3dMeshSlot g_meshes[AWARE_GFX3D_MAX_MESHES];
/* Slot 0 is reserved for the built-in 1x1 white fallback texture; user handles are 1..=256. */
static AwareGfx3dTextureSlot g_textures[AWARE_GFX3D_MAX_TEXTURES + 1];
static int64_t g_bound_texture = 0;

static int g_fb_width = 800;
static int g_fb_height = 600;
static bool g_quit_requested = false;
static float g_mouse_x = 0.0f;
static float g_mouse_y = 0.0f;
static double g_mouse_dx = 0.0;
static double g_mouse_dy = 0.0;
static SDL_MouseButtonFlags g_mouse_buttons = 0u;
static Uint64 g_last_delta_ns = 0u;
static bool g_has_delta_stamp = false;

/* Camera & light state */
static float g_eye[3] = { 0.0f, 1.5f, 4.0f };
static float g_target[3] = { 0.0f, 0.0f, 0.0f };
static float g_fov_deg = 60.0f;
static float g_near_z = 0.1f;
static float g_far_z = 1000.0f;
static float g_view_mat[16];
static float g_proj_mat[16];
static float g_view_proj_mat[16];

static float g_light_dir[3] = { -0.45f, -0.75f, -0.48f };
static float g_light_color[3] = { 1.0f, 0.98f, 0.95f };
static float g_ambient_color[3] = { 0.18f, 0.20f, 0.24f };
static float g_pt_pos_radius[AWARE_GFX3D_MAX_POINT_LIGHTS * 4];
static float g_pt_color_intensity[AWARE_GFX3D_MAX_POINT_LIGHTS * 4];
static bool g_lights_dirty = true;

static char g_version_buf[256] = "uninitialized";
static size_t g_version_len = 13u;

/* --- Default GLSL 4.60 Core Shaders --- */
static const char *const k_shadow_vertex_shader_src =
    "#version 460 core\n"
    "layout(location = 0) in vec3 a_pos;\n"
    "uniform mat4 u_light_mvp;\n"
    "void main() {\n"
    "    gl_Position = u_light_mvp * vec4(a_pos, 1.0);\n"
    "}\n";

static const char *const k_shadow_fragment_shader_src =
    "#version 460 core\n"
    "void main() {\n"
    "}\n";

static const char *const k_hud_vertex_shader_src =
    "#version 460 core\n"
    "layout(location = 0) in vec2 a_pos;\n"
    "layout(location = 1) in vec4 a_color;\n"
    "out vec4 v_color;\n"
    "void main() {\n"
    "    gl_Position = vec4(a_pos, 0.0, 1.0);\n"
    "    v_color = a_color;\n"
    "}\n";

static const char *const k_hud_fragment_shader_src =
    "#version 460 core\n"
    "in vec4 v_color;\n"
    "out vec4 frag_color;\n"
    "void main() {\n"
    "    frag_color = v_color;\n"
    "}\n";

static const char *const k_vertex_shader_src =
    "#version 460 core\n"
    "layout(location = 0) in vec3 a_pos;\n"
    "layout(location = 1) in vec3 a_normal;\n"
    "layout(location = 2) in vec3 a_color;\n"
    "layout(location = 3) in vec2 a_uv;\n"
    "uniform mat4 u_mvp;\n"
    "uniform mat4 u_model;\n"
    "uniform mat4 u_light_vp;\n"
    "out vec3 v_world_normal;\n"
    "out vec3 v_color;\n"
    "out vec2 v_uv;\n"
    "out vec3 v_world_pos;\n"
    "out vec4 v_light_pos;\n"
    "void main() {\n"
    "    vec4 wp = u_model * vec4(a_pos, 1.0);\n"
    "    gl_Position = u_mvp * vec4(a_pos, 1.0);\n"
    "    v_world_normal = normalize(mat3(u_model) * a_normal);\n"
    "    v_color = a_color;\n"
    "    v_uv = a_uv;\n"
    "    v_world_pos = wp.xyz;\n"
    "    v_light_pos = u_light_vp * wp;\n"
    "}\n";

static const char *const k_fragment_shader_src =
    "#version 460 core\n"
    "in vec3 v_world_normal;\n"
    "in vec3 v_color;\n"
    "in vec2 v_uv;\n"
    "in vec3 v_world_pos;\n"
    "in vec4 v_light_pos;\n"
    "uniform vec3 u_light_dir;\n"
    "uniform vec3 u_light_color;\n"
    "uniform vec3 u_ambient_color;\n"
    "uniform vec4 u_pt_pos_radius[8];\n"
    "uniform vec4 u_pt_color_intensity[8];\n"
    "uniform vec3 u_shadow_params;\n"
    "uniform sampler2D u_tex;\n"
    "uniform sampler2D u_shadow_map;\n"
    "uniform vec4 u_tint;\n"
    "uniform int u_unlit;\n"
    "out vec4 frag_color;\n"
    "void main() {\n"
    "    vec3 n = normalize(v_world_normal);\n"
    "    vec3 l = normalize(-u_light_dir);\n"
    "    float ndotl = max(dot(n, l), 0.0);\n"
    "    float shadow_factor = 1.0;\n"
    "    if (u_shadow_params.x > 0.5) {\n"
    "        float safe_w = max(v_light_pos.w, 0.0001);\n"
    "        vec3 proj = v_light_pos.xyz / safe_w;\n"
    "        vec2 s_uv = proj.xy * 0.5 + 0.5;\n"
    "        float cur_d = proj.z * 0.5 + 0.5;\n"
    "        if (s_uv.x >= 0.0 && s_uv.x <= 1.0 && s_uv.y >= 0.0 && s_uv.y <= 1.0 && cur_d > 0.0 && cur_d < 1.0) {\n"
    "            float bias = u_shadow_params.y;\n"
    "            float texel = u_shadow_params.z;\n"
    "            float lit_sum = 0.0;\n"
    "            for (int dy = -1; dy <= 1; ++dy) {\n"
    "                for (int dx = -1; dx <= 1; ++dx) {\n"
    "                    float map_d = texture(u_shadow_map, s_uv + vec2(float(dx), float(dy)) * texel).r;\n"
    "                    lit_sum += ((cur_d - bias) <= map_d) ? 1.0 : 0.0;\n"
    "                }\n"
    "            }\n"
    "            shadow_factor = lit_sum * (1.0 / 9.0);\n"
    "        }\n"
    "    }\n"
    "    vec3 illum = u_ambient_color + u_light_color * (ndotl * shadow_factor);\n"
    "    for (int i = 0; i < 8; ++i) {\n"
    "        vec3 to_light = u_pt_pos_radius[i].xyz - v_world_pos;\n"
    "        float dist = length(to_light);\n"
    "        float safe_dist = max(dist, 0.0001);\n"
    "        vec3 pt_l = to_light / safe_dist;\n"
    "        float pt_ndotl = max(dot(n, pt_l), 0.0);\n"
    "        float safe_radius = max(u_pt_pos_radius[i].w, 0.0001);\n"
    "        float t = 1.0 - clamp(dist / safe_radius, 0.0, 1.0);\n"
    "        float atten = t * t;\n"
    "        float inten = u_pt_color_intensity[i].w;\n"
    "        illum += u_pt_color_intensity[i].xyz * (inten * atten * pt_ndotl);\n"
    "    }\n"
    "    vec4 texel_col = texture(u_tex, v_uv);\n"
    "    vec3 base_col = v_color * u_tint.rgb * texel_col.rgb;\n"
    "    vec3 lit = (u_unlit != 0) ? base_col : (base_col * illum);\n"
    "    frag_color = vec4(lit, texel_col.a * u_tint.a);\n"
    "}\n";

/* --- Helpers --- */

static const char *gfx3d_cstr_view(AwareString s, char *stack_buf, size_t stack_cap) {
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

static bool gfx3d_is_headless_driver(void) {
    const char *driver = SDL_GetCurrentVideoDriver();
    if (driver != NULL && (strcmp(driver, "dummy") == 0 || strcmp(driver, "offscreen") == 0)) {
        return true;
    }
    const char *env_driver = getenv("SDL_VIDEODRIVER");
    if (env_driver != NULL &&
        (strcmp(env_driver, "dummy") == 0 || strcmp(env_driver, "offscreen") == 0)) {
        return true;
    }
    return false;
}

static bool gfx3d_is_uncapped(void) {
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

static void mat4_identity(float out[16]) {
    memset(out, 0, sizeof(float) * 16u);
    out[0] = 1.0f;
    out[5] = 1.0f;
    out[10] = 1.0f;
    out[15] = 1.0f;
}

static void mat4_mul(const float a[16], const float b[16], float out[16]) {
    float res[16];
    for (int col = 0; col < 4; ++col) {
        for (int row = 0; row < 4; ++row) {
            float sum = 0.0f;
            for (int k = 0; k < 4; ++k) {
                sum += a[k * 4 + row] * b[col * 4 + k];
            }
            res[col * 4 + row] = sum;
        }
    }
    memcpy(out, res, sizeof(res));
}

static void mat4_perspective(float fov_deg, float aspect, float znear, float zfar, float out[16]) {
    memset(out, 0, sizeof(float) * 16u);
    if (fov_deg < 1.0f) {
        fov_deg = 1.0f;
    } else if (fov_deg > 175.0f) {
        fov_deg = 175.0f;
    }
    if (aspect <= 0.0001f) {
        aspect = 1.0f;
    }
    if (znear <= 0.0001f) {
        znear = 0.01f;
    }
    if (zfar <= znear + 0.001f) {
        zfar = znear + 100.0f;
    }
    float half_rad = (fov_deg * (float)AWARE_PI / 180.0f) * 0.5f;
    float f = 1.0f / tanf(half_rad);
    out[0] = f / aspect;
    out[5] = f;
    out[10] = (zfar + znear) / (znear - zfar);
    out[11] = -1.0f;
    out[14] = (2.0f * zfar * znear) / (znear - zfar);
}

static void mat4_look_at(
    const float eye[3],
    const float target[3],
    float out[16]
) {
    float fx = target[0] - eye[0];
    float fy = target[1] - eye[1];
    float fz = target[2] - eye[2];
    float flen = sqrtf(fx * fx + fy * fy + fz * fz);
    if (flen < 1e-6f) {
        fx = 0.0f;
        fy = 0.0f;
        fz = -1.0f;
    } else {
        fx /= flen;
        fy /= flen;
        fz /= flen;
    }

    float ux = 0.0f;
    float uy = 1.0f;
    float uz = 0.0f;
    if (fabsf(fy) > 0.999f) {
        ux = 0.0f;
        uy = 0.0f;
        uz = 1.0f;
    }

    /* side = normalize(cross(forward, up)) */
    float sx = fy * uz - fz * uy;
    float sy = fz * ux - fx * uz;
    float sz = fx * uy - fy * ux;
    float slen = sqrtf(sx * sx + sy * sy + sz * sz);
    if (slen < 1e-6f) {
        sx = 1.0f;
        sy = 0.0f;
        sz = 0.0f;
    } else {
        sx /= slen;
        sy /= slen;
        sz /= slen;
    }

    /* true_up = cross(side, forward) */
    float tx = sy * fz - sz * fy;
    float ty = sz * fx - sx * fz;
    float tz = sx * fy - sy * fx;

    mat4_identity(out);
    out[0] = sx;
    out[4] = sy;
    out[8] = sz;
    out[12] = -(sx * eye[0] + sy * eye[1] + sz * eye[2]);

    out[1] = tx;
    out[5] = ty;
    out[9] = tz;
    out[13] = -(tx * eye[0] + ty * eye[1] + tz * eye[2]);

    out[2] = -fx;
    out[6] = -fy;
    out[10] = -fz;
    out[14] = (fx * eye[0] + fy * eye[1] + fz * eye[2]);
}

static void mat4_ortho_gl(
    float half_extent,
    float znear,
    float zfar,
    float out[16]
) {
    memset(out, 0, sizeof(float) * 16u);
    out[0] = 1.0f / half_extent;
    out[5] = 1.0f / half_extent;
    out[10] = -2.0f / (zfar - znear);
    out[14] = -(zfar + znear) / (zfar - znear);
    out[15] = 1.0f;
}

static void rebuild_light_vp_matrix(void) {
    float mid_dist = 0.5f * (g_shadow_near + g_shadow_far);
    float light_eye[3];
    light_eye[0] = g_shadow_center[0] - g_light_dir[0] * mid_dist;
    light_eye[1] = g_shadow_center[1] - g_light_dir[1] * mid_dist;
    light_eye[2] = g_shadow_center[2] - g_light_dir[2] * mid_dist;

    float lview[16];
    float lproj[16];
    mat4_look_at(light_eye, g_shadow_center, lview);
    mat4_ortho_gl(g_shadow_half_extent, g_shadow_near, g_shadow_far, lproj);
    mat4_mul(lproj, lview, g_light_vp_mat);
}

static void rebuild_camera_matrices(void) {
    float aspect = (g_fb_height > 0) ? ((float)g_fb_width / (float)g_fb_height) : 1.0f;
    mat4_look_at(g_eye, g_target, g_view_mat);
    mat4_perspective(g_fov_deg, aspect, g_near_z, g_far_z, g_proj_mat);
    mat4_mul(g_proj_mat, g_view_mat, g_view_proj_mat);
}

static void sync_viewport_if_needed(void) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        return;
    }
    int pw = 0;
    int ph = 0;
    if (SDL_GetWindowSizeInPixels(g_gfx_window, &pw, &ph) && pw > 0 && ph > 0) {
        if (pw != g_fb_width || ph != g_fb_height) {
            g_fb_width = pw;
            g_fb_height = ph;
            g_gl.Viewport(0, 0, g_fb_width, g_fb_height);
            rebuild_camera_matrices();
        }
    }
}

#define AWARE_LOAD_GL(field, type, sym)                                               \
    do {                                                                              \
        SDL_FunctionPointer fp_ = SDL_GL_GetProcAddress(sym);                         \
        if (fp_ == NULL) {                                                            \
            fprintf(                                                                  \
                stderr,                                                               \
                "aware gfx3d (%s:%d): failed to load OpenGL 4.6 Core symbol '%s'\n",  \
                __FILE__,                                                             \
                __LINE__,                                                             \
                sym                                                                   \
            );                                                                        \
            fflush(stderr);                                                           \
            return false;                                                             \
        }                                                                             \
        g_gl.field = (type)fp_;                                                       \
    } while (0)

static bool load_gl46_procs(void) {
    memset(&g_gl, 0, sizeof(g_gl));
    AWARE_LOAD_GL(GetString, AwarePFNGLGetString, "glGetString");
    AWARE_LOAD_GL(GetError, AwarePFNGLGetError, "glGetError");
    AWARE_LOAD_GL(Viewport, AwarePFNGLViewport, "glViewport");
    AWARE_LOAD_GL(Enable, AwarePFNGLEnable, "glEnable");
    AWARE_LOAD_GL(Disable, AwarePFNGLDisable, "glDisable");
    AWARE_LOAD_GL(BlendFunc, AwarePFNGLBlendFunc, "glBlendFunc");
    AWARE_LOAD_GL(DepthFunc, AwarePFNGLDepthFunc, "glDepthFunc");
    AWARE_LOAD_GL(CullFace, AwarePFNGLCullFace, "glCullFace");
    AWARE_LOAD_GL(FrontFace, AwarePFNGLFrontFace, "glFrontFace");
    AWARE_LOAD_GL(ClearColor, AwarePFNGLClearColor, "glClearColor");
    AWARE_LOAD_GL(Clear, AwarePFNGLClear, "glClear");
    AWARE_LOAD_GL(CreateShader, AwarePFNGLCreateShader, "glCreateShader");
    AWARE_LOAD_GL(ShaderSource, AwarePFNGLShaderSource, "glShaderSource");
    AWARE_LOAD_GL(CompileShader, AwarePFNGLCompileShader, "glCompileShader");
    AWARE_LOAD_GL(GetShaderiv, AwarePFNGLGetShaderiv, "glGetShaderiv");
    AWARE_LOAD_GL(GetShaderInfoLog, AwarePFNGLGetShaderInfoLog, "glGetShaderInfoLog");
    AWARE_LOAD_GL(DeleteShader, AwarePFNGLDeleteShader, "glDeleteShader");
    AWARE_LOAD_GL(CreateProgram, AwarePFNGLCreateProgram, "glCreateProgram");
    AWARE_LOAD_GL(AttachShader, AwarePFNGLAttachShader, "glAttachShader");
    AWARE_LOAD_GL(LinkProgram, AwarePFNGLLinkProgram, "glLinkProgram");
    AWARE_LOAD_GL(GetProgramiv, AwarePFNGLGetProgramiv, "glGetProgramiv");
    AWARE_LOAD_GL(GetProgramInfoLog, AwarePFNGLGetProgramInfoLog, "glGetProgramInfoLog");
    AWARE_LOAD_GL(UseProgram, AwarePFNGLUseProgram, "glUseProgram");
    AWARE_LOAD_GL(DeleteProgram, AwarePFNGLDeleteProgram, "glDeleteProgram");
    AWARE_LOAD_GL(GetUniformLocation, AwarePFNGLGetUniformLocation, "glGetUniformLocation");
    AWARE_LOAD_GL(UniformMatrix4fv, AwarePFNGLUniformMatrix4fv, "glUniformMatrix4fv");
    AWARE_LOAD_GL(Uniform3f, AwarePFNGLUniform3f, "glUniform3f");
    AWARE_LOAD_GL(Uniform4fv, AwarePFNGLUniform4fv, "glUniform4fv");
    AWARE_LOAD_GL(Uniform1i, AwarePFNGLUniform1i, "glUniform1i");
    AWARE_LOAD_GL(GenVertexArrays, AwarePFNGLGenVertexArrays, "glGenVertexArrays");
    AWARE_LOAD_GL(BindVertexArray, AwarePFNGLBindVertexArray, "glBindVertexArray");
    AWARE_LOAD_GL(DeleteVertexArrays, AwarePFNGLDeleteVertexArrays, "glDeleteVertexArrays");
    AWARE_LOAD_GL(GenBuffers, AwarePFNGLGenBuffers, "glGenBuffers");
    AWARE_LOAD_GL(BindBuffer, AwarePFNGLBindBuffer, "glBindBuffer");
    AWARE_LOAD_GL(BufferData, AwarePFNGLBufferData, "glBufferData");
    AWARE_LOAD_GL(BufferSubData, AwarePFNGLBufferSubData, "glBufferSubData");
    AWARE_LOAD_GL(DeleteBuffers, AwarePFNGLDeleteBuffers, "glDeleteBuffers");
    AWARE_LOAD_GL(EnableVertexAttribArray, AwarePFNGLEnableVertexAttribArray, "glEnableVertexAttribArray");
    AWARE_LOAD_GL(VertexAttribPointer, AwarePFNGLVertexAttribPointer, "glVertexAttribPointer");
    AWARE_LOAD_GL(DrawArrays, AwarePFNGLDrawArrays, "glDrawArrays");
    AWARE_LOAD_GL(DrawElements, AwarePFNGLDrawElements, "glDrawElements");
    AWARE_LOAD_GL(GenTextures, AwarePFNGLGenTextures, "glGenTextures");
    AWARE_LOAD_GL(DeleteTextures, AwarePFNGLDeleteTextures, "glDeleteTextures");
    AWARE_LOAD_GL(ActiveTexture, AwarePFNGLActiveTexture, "glActiveTexture");
    AWARE_LOAD_GL(BindTexture, AwarePFNGLBindTexture, "glBindTexture");
    AWARE_LOAD_GL(TexParameteri, AwarePFNGLTexParameteri, "glTexParameteri");
    AWARE_LOAD_GL(TexParameterfv, AwarePFNGLTexParameterfv, "glTexParameterfv");
    AWARE_LOAD_GL(TexImage2D, AwarePFNGLTexImage2D, "glTexImage2D");
    AWARE_LOAD_GL(PixelStorei, AwarePFNGLPixelStorei, "glPixelStorei");
    AWARE_LOAD_GL(GenFramebuffers, AwarePFNGLGenFramebuffers, "glGenFramebuffers");
    AWARE_LOAD_GL(DeleteFramebuffers, AwarePFNGLDeleteFramebuffers, "glDeleteFramebuffers");
    AWARE_LOAD_GL(BindFramebuffer, AwarePFNGLBindFramebuffer, "glBindFramebuffer");
    AWARE_LOAD_GL(FramebufferTexture2D, AwarePFNGLFramebufferTexture2D, "glFramebufferTexture2D");
    AWARE_LOAD_GL(CheckFramebufferStatus, AwarePFNGLCheckFramebufferStatus, "glCheckFramebufferStatus");
    AWARE_LOAD_GL(DrawBuffer, AwarePFNGLDrawBuffer, "glDrawBuffer");
    AWARE_LOAD_GL(ReadBuffer, AwarePFNGLReadBuffer, "glReadBuffer");
    return true;
}

static GLuint compile_shader(GLenum stage, const char *src, const char *label) {
    GLuint sh = g_gl.CreateShader(stage);
    if (sh == 0u) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): glCreateShader failed for %s (glError=0x%x)\n",
            __FILE__,
            __LINE__,
            label,
            (unsigned int)g_gl.GetError()
        );
        fflush(stderr);
        return 0u;
    }
    const GLchar *sources[1];
    sources[0] = src;
    g_gl.ShaderSource(sh, 1, sources, NULL);
    g_gl.CompileShader(sh);
    GLint ok = 0;
    g_gl.GetShaderiv(sh, GL_COMPILE_STATUS, &ok);
    if (ok == 0) {
        char log_buf[1024];
        GLsizei log_len = 0;
        g_gl.GetShaderInfoLog(sh, (GLsizei)sizeof(log_buf), &log_len, log_buf);
        log_buf[(log_len < (GLsizei)sizeof(log_buf)) ? log_len : ((GLsizei)sizeof(log_buf) - 1)] = '\0';
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): GLSL 4.60 %s shader compile failed:\n%s\n",
            __FILE__,
            __LINE__,
            label,
            log_buf
        );
        fflush(stderr);
        g_gl.DeleteShader(sh);
        return 0u;
    }
    return sh;
}

static bool build_default_pipeline(void) {
    GLuint vs = compile_shader(GL_VERTEX_SHADER, k_vertex_shader_src, "vertex");
    if (vs == 0u) {
        return false;
    }
    GLuint fs = compile_shader(GL_FRAGMENT_SHADER, k_fragment_shader_src, "fragment");
    if (fs == 0u) {
        g_gl.DeleteShader(vs);
        return false;
    }
    GLuint prog = g_gl.CreateProgram();
    if (prog == 0u) {
        g_gl.DeleteShader(vs);
        g_gl.DeleteShader(fs);
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): glCreateProgram failed (glError=0x%x)\n",
            __FILE__,
            __LINE__,
            (unsigned int)g_gl.GetError()
        );
        fflush(stderr);
        return false;
    }
    g_gl.AttachShader(prog, vs);
    g_gl.AttachShader(prog, fs);
    g_gl.LinkProgram(prog);
    g_gl.DeleteShader(vs);
    g_gl.DeleteShader(fs);

    GLint linked = 0;
    g_gl.GetProgramiv(prog, GL_LINK_STATUS, &linked);
    if (linked == 0) {
        char log_buf[1024];
        GLsizei log_len = 0;
        g_gl.GetProgramInfoLog(prog, (GLsizei)sizeof(log_buf), &log_len, log_buf);
        log_buf[(log_len < (GLsizei)sizeof(log_buf)) ? log_len : ((GLsizei)sizeof(log_buf) - 1)] = '\0';
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): GLSL 4.60 program link failed:\n%s\n",
            __FILE__,
            __LINE__,
            log_buf
        );
        fflush(stderr);
        g_gl.DeleteProgram(prog);
        return false;
    }

    g_shader_program = prog;
    g_loc_mvp = g_gl.GetUniformLocation(prog, "u_mvp");
    g_loc_model = g_gl.GetUniformLocation(prog, "u_model");
    g_loc_light_vp = g_gl.GetUniformLocation(prog, "u_light_vp");
    g_loc_light_dir = g_gl.GetUniformLocation(prog, "u_light_dir");
    g_loc_light_color = g_gl.GetUniformLocation(prog, "u_light_color");
    g_loc_ambient_color = g_gl.GetUniformLocation(prog, "u_ambient_color");
    g_loc_pt_pos_radius = g_gl.GetUniformLocation(prog, "u_pt_pos_radius");
    g_loc_pt_color_intensity = g_gl.GetUniformLocation(prog, "u_pt_color_intensity");
    g_loc_shadow_params = g_gl.GetUniformLocation(prog, "u_shadow_params");
    g_loc_tex = g_gl.GetUniformLocation(prog, "u_tex");
    g_loc_shadow_map = g_gl.GetUniformLocation(prog, "u_shadow_map");
    g_loc_tint = g_gl.GetUniformLocation(prog, "u_tint");
    g_loc_unlit = g_gl.GetUniformLocation(prog, "u_unlit");
    return true;
}

static bool build_shadow_resources(void) {
    GLuint svs = compile_shader(GL_VERTEX_SHADER, k_shadow_vertex_shader_src, "shadow_vertex");
    if (svs == 0u) {
        return false;
    }
    GLuint sfs = compile_shader(GL_FRAGMENT_SHADER, k_shadow_fragment_shader_src, "shadow_fragment");
    if (sfs == 0u) {
        g_gl.DeleteShader(svs);
        return false;
    }
    GLuint sprog = g_gl.CreateProgram();
    if (sprog == 0u) {
        g_gl.DeleteShader(svs);
        g_gl.DeleteShader(sfs);
        return false;
    }
    g_gl.AttachShader(sprog, svs);
    g_gl.AttachShader(sprog, sfs);
    g_gl.LinkProgram(sprog);
    g_gl.DeleteShader(svs);
    g_gl.DeleteShader(sfs);

    GLint linked = 0;
    g_gl.GetProgramiv(sprog, GL_LINK_STATUS, &linked);
    if (linked == 0) {
        char log_buf[1024];
        GLsizei log_len = 0;
        g_gl.GetProgramInfoLog(sprog, (GLsizei)sizeof(log_buf), &log_len, log_buf);
        log_buf[(log_len < (GLsizei)sizeof(log_buf)) ? log_len : ((GLsizei)sizeof(log_buf) - 1)] = '\0';
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): GLSL 4.60 shadow program link failed:\n%s\n",
            __FILE__,
            __LINE__,
            log_buf
        );
        fflush(stderr);
        g_gl.DeleteProgram(sprog);
        return false;
    }
    g_shadow_program = sprog;
    g_loc_shadow_mvp = g_gl.GetUniformLocation(sprog, "u_light_mvp");

    g_gl.GenTextures(1, &g_shadow_tex);
    if (g_shadow_tex == 0u) {
        return false;
    }
    g_gl.ActiveTexture(GL_TEXTURE1);
    g_gl.BindTexture(GL_TEXTURE_2D, g_shadow_tex);
    g_gl.TexImage2D(
        GL_TEXTURE_2D,
        0,
        GL_DEPTH_COMPONENT32F,
        AWARE_GFX3D_SHADOW_MAP_SIZE,
        AWARE_GFX3D_SHADOW_MAP_SIZE,
        0,
        GL_DEPTH_COMPONENT,
        GL_FLOAT,
        NULL
    );
    g_gl.TexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    g_gl.TexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    g_gl.TexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_BORDER);
    g_gl.TexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_BORDER);
    static const GLfloat k_border[4] = { 1.0f, 1.0f, 1.0f, 1.0f };
    g_gl.TexParameterfv(GL_TEXTURE_2D, GL_TEXTURE_BORDER_COLOR, k_border);

    g_gl.GenFramebuffers(1, &g_shadow_fbo);
    if (g_shadow_fbo == 0u) {
        return false;
    }
    g_gl.BindFramebuffer(GL_FRAMEBUFFER, g_shadow_fbo);
    g_gl.FramebufferTexture2D(
        GL_FRAMEBUFFER,
        GL_DEPTH_ATTACHMENT,
        GL_TEXTURE_2D,
        g_shadow_tex,
        0
    );
    g_gl.DrawBuffer(GL_NONE);
    g_gl.ReadBuffer(GL_NONE);
    GLenum status = g_gl.CheckFramebufferStatus(GL_FRAMEBUFFER);
    if (status != GL_FRAMEBUFFER_COMPLETE) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): shadow framebuffer incomplete (status=0x%x)\n",
            __FILE__,
            __LINE__,
            (unsigned int)status
        );
        fflush(stderr);
        g_gl.BindFramebuffer(GL_FRAMEBUFFER, 0u);
        return false;
    }
    g_gl.Clear(GL_DEPTH_BUFFER_BIT);
    g_gl.BindFramebuffer(GL_FRAMEBUFFER, 0u);
    g_gl.ActiveTexture(GL_TEXTURE0);
    return true;
}

static bool build_hud2d_resources(void) {
    GLuint vs = compile_shader(GL_VERTEX_SHADER, k_hud_vertex_shader_src, "hud2d_vertex");
    if (vs == 0u) {
        return false;
    }
    GLuint fs = compile_shader(GL_FRAGMENT_SHADER, k_hud_fragment_shader_src, "hud2d_fragment");
    if (fs == 0u) {
        g_gl.DeleteShader(vs);
        return false;
    }
    GLuint prog = g_gl.CreateProgram();
    if (prog == 0u) {
        g_gl.DeleteShader(vs);
        g_gl.DeleteShader(fs);
        return false;
    }
    g_gl.AttachShader(prog, vs);
    g_gl.AttachShader(prog, fs);
    g_gl.LinkProgram(prog);
    g_gl.DeleteShader(vs);
    g_gl.DeleteShader(fs);

    GLint linked = 0;
    g_gl.GetProgramiv(prog, GL_LINK_STATUS, &linked);
    if (linked == 0) {
        char log_buf[1024];
        GLsizei log_len = 0;
        g_gl.GetProgramInfoLog(prog, (GLsizei)sizeof(log_buf), &log_len, log_buf);
        log_buf[(log_len < (GLsizei)sizeof(log_buf)) ? log_len : ((GLsizei)sizeof(log_buf) - 1)] = '\0';
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): GLSL 4.60 hud2d program link failed:\n%s\n",
            __FILE__,
            __LINE__,
            log_buf
        );
        fflush(stderr);
        g_gl.DeleteProgram(prog);
        return false;
    }

    g_hud_program = prog;
    g_gl.GenVertexArrays(1, &g_hud_vao);
    g_gl.GenBuffers(1, &g_hud_vbo);
    if (g_hud_vao == 0u || g_hud_vbo == 0u) {
        return false;
    }

    g_gl.BindVertexArray(g_hud_vao);
    g_gl.BindBuffer(GL_ARRAY_BUFFER, g_hud_vbo);
    g_hud_vbo_cap = 0u;

    const GLsizei stride = (GLsizei)sizeof(AwareHud2dVert);
    g_gl.EnableVertexAttribArray(0u);
    g_gl.VertexAttribPointer(0u, 2, GL_FLOAT, GL_FALSE, stride, (const void *)0);
    g_gl.EnableVertexAttribArray(1u);
    g_gl.VertexAttribPointer(
        1u,
        4,
        GL_FLOAT,
        GL_FALSE,
        stride,
        (const void *)(2u * sizeof(float))
    );
    g_gl.BindVertexArray(0u);
    g_gl.BindBuffer(GL_ARRAY_BUFFER, 0u);
    return true;
}

static void flush_gl_hud2d(void) {
    if (!g_gl_loaded || g_hud_program == 0u || g_hud_vao == 0u || g_hud_vbo == 0u) {
        aware_hud2d_clear(&g_hud_buf);
        return;
    }
    if (g_hud_buf.count == 0u) {
        return;
    }

    g_gl.BindFramebuffer(GL_FRAMEBUFFER, 0u);
    g_gl.Viewport(0, 0, g_fb_width, g_fb_height);
    g_gl.Disable(GL_DEPTH_TEST);
    g_gl.Disable(GL_CULL_FACE);
    g_gl.Enable(GL_BLEND);
    g_gl.BlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);

    g_gl.UseProgram(g_hud_program);
    g_gl.BindVertexArray(g_hud_vao);
    g_gl.BindBuffer(GL_ARRAY_BUFFER, g_hud_vbo);

    GLsizeiptr byte_size = (GLsizeiptr)(g_hud_buf.count * sizeof(AwareHud2dVert));
    if (g_hud_buf.count > g_hud_vbo_cap) {
        size_t new_cap = (g_hud_vbo_cap == 0u) ? 4096u : g_hud_vbo_cap;
        while (new_cap < g_hud_buf.count) {
            new_cap *= 2u;
        }
        g_gl.BufferData(
            GL_ARRAY_BUFFER,
            (GLsizeiptr)(new_cap * sizeof(AwareHud2dVert)),
            NULL,
            GL_STREAM_DRAW
        );
        g_hud_vbo_cap = new_cap;
    }
    g_gl.BufferSubData(GL_ARRAY_BUFFER, 0, byte_size, g_hud_buf.verts);
    g_gl.DrawArrays(GL_TRIANGLES, 0, (GLsizei)g_hud_buf.count);

    g_gl.BindVertexArray(0u);
    g_gl.Disable(GL_BLEND);
    g_gl.Enable(GL_CULL_FACE);
    g_gl.Enable(GL_DEPTH_TEST);
    aware_hud2d_clear(&g_hud_buf);
}

static void flush_gl_deferred_deletes(void) {
    if (g_gl_loaded) {
        for (size_t i = 0u; i < g_gl_deferred_delete_count; ++i) {
            AwareGlDeferredDelete *d = &g_gl_deferred_deletes[i];
            if (d->is_mesh) {
                if (d->ebo != 0u) {
                    g_gl.DeleteBuffers(1, &d->ebo);
                }
                if (d->vbo != 0u) {
                    g_gl.DeleteBuffers(1, &d->vbo);
                }
                if (d->vao != 0u) {
                    g_gl.DeleteVertexArrays(1, &d->vao);
                }
            } else if (d->tex != 0u) {
                g_gl.DeleteTextures(1, &d->tex);
            }
        }
    }
    g_gl_deferred_delete_count = 0u;
}

static void queue_gl_deferred_delete(const AwareGlDeferredDelete *item) {
    if (g_gl_deferred_delete_count == g_gl_deferred_delete_cap) {
        size_t new_cap = (g_gl_deferred_delete_cap == 0u) ? 32u : (g_gl_deferred_delete_cap * 2u);
        AwareGlDeferredDelete *grown = (AwareGlDeferredDelete *)realloc(
            g_gl_deferred_deletes,
            new_cap * sizeof(AwareGlDeferredDelete)
        );
        if (grown == NULL) {
            return;
        }
        g_gl_deferred_deletes = grown;
        g_gl_deferred_delete_cap = new_cap;
    }
    g_gl_deferred_deletes[g_gl_deferred_delete_count++] = *item;
}

static bool create_gl_texture_rgba(
    const uint8_t *pixels,
    int width,
    int height,
    GLuint *out_tex
) {
    GLuint tex = 0u;
    g_gl.GenTextures(1, &tex);
    if (tex == 0u) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): glGenTextures failed (glError=0x%x)\n",
            __FILE__,
            __LINE__,
            (unsigned int)g_gl.GetError()
        );
        fflush(stderr);
        return false;
    }
    g_gl.ActiveTexture(GL_TEXTURE0);
    g_gl.BindTexture(GL_TEXTURE_2D, tex);
    g_gl.PixelStorei(GL_UNPACK_ALIGNMENT, 1);
    g_gl.TexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    g_gl.TexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    g_gl.TexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_REPEAT);
    g_gl.TexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_REPEAT);
    g_gl.TexImage2D(
        GL_TEXTURE_2D,
        0,
        GL_RGBA8,
        (GLsizei)width,
        (GLsizei)height,
        0,
        GL_RGBA,
        GL_UNSIGNED_BYTE,
        pixels
    );
    GLenum err = g_gl.GetError();
    if (err != GL_NO_ERROR) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): OpenGL error 0x%x uploading %dx%d texture\n",
            __FILE__,
            __LINE__,
            (unsigned int)err,
            width,
            height
        );
        fflush(stderr);
        g_gl.BindTexture(GL_TEXTURE_2D, 0u);
        g_gl.DeleteTextures(1, &tex);
        return false;
    }
    *out_tex = tex;
    return true;
}

static void destroy_all_textures(void) {
    for (int i = 0; i <= AWARE_GFX3D_MAX_TEXTURES; ++i) {
        if (g_textures[i].active) {
            if (g_gl_loaded && g_textures[i].tex != 0u) {
                g_gl.DeleteTextures(1, &g_textures[i].tex);
            }
            g_textures[i].active = false;
            g_textures[i].tex = 0u;
            g_textures[i].width = 0;
            g_textures[i].height = 0;
        }
    }
    g_bound_texture = 0;
}

static void destroy_all_meshes(void) {
    for (int i = 0; i < AWARE_GFX3D_MAX_MESHES; ++i) {
        if (g_meshes[i].active) {
            if (g_gl_loaded) {
                if (g_meshes[i].ebo != 0u) {
                    g_gl.DeleteBuffers(1, &g_meshes[i].ebo);
                }
                if (g_meshes[i].vbo != 0u) {
                    g_gl.DeleteBuffers(1, &g_meshes[i].vbo);
                }
                if (g_meshes[i].vao != 0u) {
                    g_gl.DeleteVertexArrays(1, &g_meshes[i].vao);
                }
            }
            g_meshes[i].active = false;
            g_meshes[i].vao = 0u;
            g_meshes[i].vbo = 0u;
            g_meshes[i].ebo = 0u;
            g_meshes[i].index_count = 0;
        }
    }
}

/* === Public Zone 1 C-FFI Functions === */

int64_t aware_gfx3d_open(AwareString title, int64_t width, int64_t height) {
    if (g_gfx_window != NULL) {
        aware_gfx3d_close();
    }

    if (!SDL_WasInit(SDL_INIT_VIDEO)) {
        if (!SDL_Init(SDL_INIT_VIDEO)) {
            fprintf(
                stderr,
                "aware gfx3d (%s:%d): SDL_Init(VIDEO) failed: %s\n",
                __FILE__,
                __LINE__,
                SDL_GetError()
            );
            fflush(stderr);
            return 0;
        }
    }

    SDL_GL_ResetAttributes();
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_CORE);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 4);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MINOR_VERSION, 6);
    SDL_GL_SetAttribute(SDL_GL_DOUBLEBUFFER, 1);
    SDL_GL_SetAttribute(SDL_GL_DEPTH_SIZE, 24);
    SDL_GL_SetAttribute(SDL_GL_STENCIL_SIZE, 8);

    int w = (width > 0 && width <= 16384) ? (int)width : 800;
    int h = (height > 0 && height <= 16384) ? (int)height : 600;
    char title_buf[256];
    const char *win_title =
        (title.len > 0u) ? gfx3d_cstr_view(title, title_buf, sizeof(title_buf)) : "Aware 3D";

    g_gfx_window = SDL_CreateWindow(
        win_title,
        w,
        h,
        SDL_WINDOW_OPENGL | SDL_WINDOW_RESIZABLE
    );
    if (g_gfx_window == NULL) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): SDL_CreateWindow(OPENGL) failed: %s\n",
            __FILE__,
            __LINE__,
            SDL_GetError()
        );
        fflush(stderr);
        return 0;
    }

    g_gfx_gl_ctx = SDL_GL_CreateContext(g_gfx_window);
    if (g_gfx_gl_ctx == NULL) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): SDL_GL_CreateContext(OpenGL 4.6 Core) failed: %s\n",
            __FILE__,
            __LINE__,
            SDL_GetError()
        );
        fflush(stderr);
        SDL_DestroyWindow(g_gfx_window);
        g_gfx_window = NULL;
        return 0;
    }

    if (!SDL_GL_MakeCurrent(g_gfx_window, g_gfx_gl_ctx)) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): SDL_GL_MakeCurrent failed: %s\n",
            __FILE__,
            __LINE__,
            SDL_GetError()
        );
        fflush(stderr);
        SDL_GL_DestroyContext(g_gfx_gl_ctx);
        g_gfx_gl_ctx = NULL;
        SDL_DestroyWindow(g_gfx_window);
        g_gfx_window = NULL;
        return 0;
    }

    if (!load_gl46_procs()) {
        aware_gfx3d_close();
        return 0;
    }
    g_gl_loaded = true;

    if (!build_default_pipeline()) {
        aware_gfx3d_close();
        return 0;
    }
    if (!build_shadow_resources()) {
        aware_gfx3d_close();
        return 0;
    }
    if (!build_hud2d_resources()) {
        aware_gfx3d_close();
        return 0;
    }

    static const uint8_t k_white_pixel[4] = { 255u, 255u, 255u, 255u };
    GLuint white_tex = 0u;
    if (!create_gl_texture_rgba(k_white_pixel, 1, 1, &white_tex)) {
        aware_gfx3d_close();
        return 0;
    }
    g_textures[0].active = true;
    g_textures[0].tex = white_tex;
    g_textures[0].width = 1;
    g_textures[0].height = 1;
    g_bound_texture = 0;

    if (gfx3d_is_uncapped()) {
        SDL_GL_SetSwapInterval(0);
    } else {
        SDL_GL_SetSwapInterval(1);
    }

    g_gl.Enable(GL_DEPTH_TEST);
    g_gl.DepthFunc(GL_LESS);
    g_gl.Enable(GL_CULL_FACE);
    g_gl.CullFace(GL_BACK);
    g_gl.FrontFace(GL_CCW);

    g_fb_width = w;
    g_fb_height = h;
    int pw = 0;
    int ph = 0;
    if (SDL_GetWindowSizeInPixels(g_gfx_window, &pw, &ph) && pw > 0 && ph > 0) {
        g_fb_width = pw;
        g_fb_height = ph;
    }
    g_gl.Viewport(0, 0, g_fb_width, g_fb_height);

    const GLubyte *ver = g_gl.GetString(GL_VERSION);
    const GLubyte *ren = g_gl.GetString(GL_RENDERER);
    if (ver != NULL && ren != NULL) {
        snprintf(
            g_version_buf,
            sizeof(g_version_buf),
            "OpenGL %s | %s",
            (const char *)ver,
            (const char *)ren
        );
    } else if (ver != NULL) {
        snprintf(g_version_buf, sizeof(g_version_buf), "OpenGL %s", (const char *)ver);
    } else {
        snprintf(g_version_buf, sizeof(g_version_buf), "OpenGL 4.6 Core");
    }
    g_version_len = strlen(g_version_buf);

    g_eye[0] = 0.0f;
    g_eye[1] = 1.5f;
    g_eye[2] = 4.0f;
    g_target[0] = 0.0f;
    g_target[1] = 0.0f;
    g_target[2] = 0.0f;
    g_fov_deg = 60.0f;
    g_near_z = 0.1f;
    g_far_z = 1000.0f;
    rebuild_camera_matrices();

    g_light_dir[0] = -0.45f;
    g_light_dir[1] = -0.75f;
    g_light_dir[2] = -0.48f;
    g_light_color[0] = 1.0f;
    g_light_color[1] = 0.98f;
    g_light_color[2] = 0.95f;
    g_ambient_color[0] = 0.18f;
    g_ambient_color[1] = 0.20f;
    g_ambient_color[2] = 0.24f;
    memset(g_pt_pos_radius, 0, sizeof(g_pt_pos_radius));
    memset(g_pt_color_intensity, 0, sizeof(g_pt_color_intensity));
    g_shadows_enabled = false;
    g_shadow_cast_enabled = true;
    g_unlit = false;
    g_shadow_half_extent = 15.0f;
    g_shadow_near = 0.5f;
    g_shadow_far = 60.0f;
    g_shadow_bias = 0.002f;
    g_shadow_center[0] = 0.0f;
    g_shadow_center[1] = 0.0f;
    g_shadow_center[2] = 0.0f;
    rebuild_light_vp_matrix();
    g_gl_recording = false;
    g_gl_draw_cmd_count = 0u;
    g_lights_dirty = true;

    g_quit_requested = false;
    g_mouse_dx = 0.0;
    g_mouse_dy = 0.0;
    g_last_delta_ns = SDL_GetTicksNS();
    g_has_delta_stamp = false;
    return 1;
}

void aware_gfx3d_close(void) {
    flush_gl_deferred_deletes();
    free(g_gl_deferred_deletes);
    g_gl_deferred_deletes = NULL;
    g_gl_deferred_delete_cap = 0u;
    free(g_gl_draw_cmds);
    g_gl_draw_cmds = NULL;
    g_gl_draw_cmd_count = 0u;
    g_gl_draw_cmd_cap = 0u;
    g_gl_recording = false;

    destroy_all_meshes();
    destroy_all_textures();
    aware_hud2d_free(&g_hud_buf);
    g_hud_vbo_cap = 0u;
    if (g_gl_loaded) {
        if (g_hud_vbo != 0u) {
            g_gl.DeleteBuffers(1, &g_hud_vbo);
            g_hud_vbo = 0u;
        }
        if (g_hud_vao != 0u) {
            g_gl.DeleteVertexArrays(1, &g_hud_vao);
            g_hud_vao = 0u;
        }
        if (g_hud_program != 0u) {
            g_gl.DeleteProgram(g_hud_program);
            g_hud_program = 0u;
        }
        if (g_shadow_fbo != 0u) {
            g_gl.DeleteFramebuffers(1, &g_shadow_fbo);
            g_shadow_fbo = 0u;
        }
        if (g_shadow_tex != 0u) {
            g_gl.DeleteTextures(1, &g_shadow_tex);
            g_shadow_tex = 0u;
        }
        if (g_shadow_program != 0u) {
            g_gl.DeleteProgram(g_shadow_program);
            g_shadow_program = 0u;
        }
        if (g_shader_program != 0u) {
            g_gl.DeleteProgram(g_shader_program);
            g_shader_program = 0u;
        }
    }
    g_loc_mvp = -1;
    g_loc_model = -1;
    g_loc_light_vp = -1;
    g_loc_light_dir = -1;
    g_loc_light_color = -1;
    g_loc_ambient_color = -1;
    g_loc_pt_pos_radius = -1;
    g_loc_pt_color_intensity = -1;
    g_loc_shadow_params = -1;
    g_loc_tex = -1;
    g_loc_shadow_map = -1;
    g_loc_tint = -1;
    g_loc_unlit = -1;
    g_loc_shadow_mvp = -1;
    g_shadows_enabled = false;
    g_shadow_cast_enabled = true;
    g_unlit = false;
    g_shadow_half_extent = 15.0f;
    g_shadow_near = 0.5f;
    g_shadow_far = 60.0f;
    g_shadow_bias = 0.002f;
    g_ambient_color[0] = 0.18f;
    g_ambient_color[1] = 0.20f;
    g_ambient_color[2] = 0.24f;
    memset(g_pt_pos_radius, 0, sizeof(g_pt_pos_radius));
    memset(g_pt_color_intensity, 0, sizeof(g_pt_color_intensity));
    g_shadows_enabled = false;
    g_shadow_cast_enabled = true;
    g_unlit = false;
    g_shadow_half_extent = 15.0f;
    g_shadow_near = 0.5f;
    g_shadow_far = 60.0f;
    g_shadow_bias = 0.002f;
    g_shadow_center[0] = 0.0f;
    g_shadow_center[1] = 0.0f;
    g_shadow_center[2] = 0.0f;
    rebuild_light_vp_matrix();
    g_gl_recording = false;
    g_gl_draw_cmd_count = 0u;
    g_lights_dirty = true;
    g_gl_loaded = false;

    if (g_gfx3d_beep_stream != NULL) {
        SDL_DestroyAudioStream(g_gfx3d_beep_stream);
        g_gfx3d_beep_stream = NULL;
    }
    if (g_gfx_gl_ctx != NULL) {
        SDL_GL_DestroyContext(g_gfx_gl_ctx);
        g_gfx_gl_ctx = NULL;
    }
    if (g_gfx_window != NULL) {
        SDL_SetWindowRelativeMouseMode(g_gfx_window, false);
        SDL_DestroyWindow(g_gfx_window);
        g_gfx_window = NULL;
    }
    g_quit_requested = false;
    g_mouse_dx = 0.0;
    g_mouse_dy = 0.0;
    g_last_delta_ns = 0u;
    g_has_delta_stamp = false;
    snprintf(g_version_buf, sizeof(g_version_buf), "uninitialized");
    g_version_len = strlen(g_version_buf);
    SDL_Quit();
}

static void upload_gl_lights(void) {
    if (!g_gl_loaded || g_shader_program == 0u) {
        return;
    }
    if (g_loc_light_dir >= 0) {
        g_gl.Uniform3f(g_loc_light_dir, g_light_dir[0], g_light_dir[1], g_light_dir[2]);
    }
    if (g_loc_light_color >= 0) {
        g_gl.Uniform3f(g_loc_light_color, g_light_color[0], g_light_color[1], g_light_color[2]);
    }
    if (g_loc_ambient_color >= 0) {
        g_gl.Uniform3f(
            g_loc_ambient_color,
            g_ambient_color[0],
            g_ambient_color[1],
            g_ambient_color[2]
        );
    }
    if (g_loc_pt_pos_radius >= 0) {
        g_gl.Uniform4fv(g_loc_pt_pos_radius, AWARE_GFX3D_MAX_POINT_LIGHTS, g_pt_pos_radius);
    }
    if (g_loc_pt_color_intensity >= 0) {
        g_gl.Uniform4fv(
            g_loc_pt_color_intensity,
            AWARE_GFX3D_MAX_POINT_LIGHTS,
            g_pt_color_intensity
        );
    }
    if (g_loc_light_vp >= 0) {
        g_gl.UniformMatrix4fv(g_loc_light_vp, 1, GL_FALSE, g_light_vp_mat);
    }
    if (g_loc_shadow_params >= 0) {
        g_gl.Uniform3f(
            g_loc_shadow_params,
            g_shadows_enabled ? 1.0f : 0.0f,
            g_shadow_bias,
            1.0f / (float)AWARE_GFX3D_SHADOW_MAP_SIZE
        );
    }
    g_lights_dirty = false;
}

void aware_gfx3d_begin_frame(double r, double g, double b) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        return;
    }
    sync_viewport_if_needed();
    aware_hud2d_clear(&g_hud_buf);
    g_unlit = false;
    if (g_shadows_enabled) {
        g_gl_clear_color[0] = (float)r;
        g_gl_clear_color[1] = (float)g;
        g_gl_clear_color[2] = (float)b;
        g_gl_draw_cmd_count = 0u;
        g_gl_recording = true;
        return;
    }
    g_gl_recording = false;
    g_gl.BindFramebuffer(GL_FRAMEBUFFER, 0u);
    g_gl.Viewport(0, 0, g_fb_width, g_fb_height);
    g_gl.Enable(GL_BLEND);
    g_gl.BlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
    g_gl.ClearColor((GLfloat)r, (GLfloat)g, (GLfloat)b, 1.0f);
    g_gl.Clear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
    g_gl.UseProgram(g_shader_program);
    upload_gl_lights();
    if (g_loc_tex >= 0) {
        g_gl.Uniform1i(g_loc_tex, 0);
    }
    if (g_loc_shadow_map >= 0) {
        g_gl.Uniform1i(g_loc_shadow_map, 1);
    }
    g_gl.ActiveTexture(GL_TEXTURE1);
    g_gl.BindTexture(GL_TEXTURE_2D, g_shadow_tex);
    g_gl.ActiveTexture(GL_TEXTURE0);
    if (g_bound_texture >= 0 && g_bound_texture <= AWARE_GFX3D_MAX_TEXTURES &&
        g_textures[g_bound_texture].active) {
        g_gl.BindTexture(GL_TEXTURE_2D, g_textures[g_bound_texture].tex);
    } else if (g_textures[0].active) {
        g_gl.BindTexture(GL_TEXTURE_2D, g_textures[0].tex);
    }
}

void aware_gfx3d_end_frame(void) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        return;
    }
    if (g_gl_recording) {
        rebuild_light_vp_matrix();

        /* Pass 1: 2048x2048 directional shadow depth map */
        g_gl.BindFramebuffer(GL_FRAMEBUFFER, g_shadow_fbo);
        g_gl.Viewport(0, 0, AWARE_GFX3D_SHADOW_MAP_SIZE, AWARE_GFX3D_SHADOW_MAP_SIZE);
        g_gl.Clear(GL_DEPTH_BUFFER_BIT);
        g_gl.UseProgram(g_shadow_program);
        for (size_t i = 0u; i < g_gl_draw_cmd_count; ++i) {
            const AwareGlDrawCmd *dc = &g_gl_draw_cmds[i];
            if (dc->is_clear_depth || !dc->cast_shadow) {
                continue;
            }
            float light_mvp[16];
            mat4_mul(g_light_vp_mat, dc->model, light_mvp);
            if (g_loc_shadow_mvp >= 0) {
                g_gl.UniformMatrix4fv(g_loc_shadow_mvp, 1, GL_FALSE, light_mvp);
            }
            g_gl.BindVertexArray(dc->vao);
            g_gl.DrawElements(GL_TRIANGLES, dc->index_count, GL_UNSIGNED_INT, (const void *)0);
        }

        /* Pass 2: Main color + depth pass sampling shadow map on texture unit 1 */
        g_gl.BindFramebuffer(GL_FRAMEBUFFER, 0u);
        g_gl.Viewport(0, 0, g_fb_width, g_fb_height);
        g_gl.Enable(GL_BLEND);
        g_gl.BlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
        g_gl.ClearColor(g_gl_clear_color[0], g_gl_clear_color[1], g_gl_clear_color[2], 1.0f);
        g_gl.Clear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
        g_gl.UseProgram(g_shader_program);
        upload_gl_lights();
        if (g_loc_tex >= 0) {
            g_gl.Uniform1i(g_loc_tex, 0);
        }
        if (g_loc_shadow_map >= 0) {
            g_gl.Uniform1i(g_loc_shadow_map, 1);
        }
        g_gl.ActiveTexture(GL_TEXTURE1);
        g_gl.BindTexture(GL_TEXTURE_2D, g_shadow_tex);
        g_gl.ActiveTexture(GL_TEXTURE0);
        for (size_t i = 0u; i < g_gl_draw_cmd_count; ++i) {
            const AwareGlDrawCmd *dc = &g_gl_draw_cmds[i];
            if (dc->is_clear_depth) {
                g_gl.Clear(GL_DEPTH_BUFFER_BIT);
                continue;
            }
            g_gl.BindTexture(GL_TEXTURE_2D, dc->tex);
            if (g_loc_mvp >= 0) {
                g_gl.UniformMatrix4fv(g_loc_mvp, 1, GL_FALSE, dc->mvp);
            }
            if (g_loc_model >= 0) {
                g_gl.UniformMatrix4fv(g_loc_model, 1, GL_FALSE, dc->model);
            }
            if (g_loc_tint >= 0) {
                g_gl.Uniform4fv(g_loc_tint, 1, dc->tint);
            }
            if (g_loc_unlit >= 0) {
                g_gl.Uniform1i(g_loc_unlit, dc->unlit ? 1 : 0);
            }
            g_gl.BindVertexArray(dc->vao);
            g_gl.DrawElements(GL_TRIANGLES, dc->index_count, GL_UNSIGNED_INT, (const void *)0);
        }
        g_gl_draw_cmd_count = 0u;
        g_gl_recording = false;
        flush_gl_deferred_deletes();
    }
    flush_gl_hud2d();
    SDL_GL_SwapWindow(g_gfx_window);
    if (!g_has_delta_stamp) {
        g_last_delta_ns = SDL_GetTicksNS();
    }
}

void aware_gfx3d_clear_depth(void) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        return;
    }
    if (g_gl_recording) {
        if (g_gl_draw_cmd_count == g_gl_draw_cmd_cap) {
            size_t new_cap = (g_gl_draw_cmd_cap == 0u) ? 64u : (g_gl_draw_cmd_cap * 2u);
            AwareGlDrawCmd *grown = (AwareGlDrawCmd *)realloc(
                g_gl_draw_cmds,
                new_cap * sizeof(AwareGlDrawCmd)
            );
            if (grown == NULL) {
                return;
            }
            g_gl_draw_cmds = grown;
            g_gl_draw_cmd_cap = new_cap;
        }
        AwareGlDrawCmd *dc = &g_gl_draw_cmds[g_gl_draw_cmd_count++];
        memset(dc, 0, sizeof(*dc));
        dc->is_clear_depth = true;
        dc->cast_shadow = false;
        return;
    }
    g_gl.Clear(GL_DEPTH_BUFFER_BIT);
}

void aware_gfx3d_set_unlit(bool enabled) {
    g_unlit = enabled;
}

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
) {
    g_eye[0] = (float)eye_x;
    g_eye[1] = (float)eye_y;
    g_eye[2] = (float)eye_z;
    g_target[0] = (float)target_x;
    g_target[1] = (float)target_y;
    g_target[2] = (float)target_z;
    g_fov_deg = (float)fov_deg;
    g_near_z = (float)near_z;
    g_far_z = (float)far_z;
    rebuild_camera_matrices();
}

void aware_gfx3d_set_light(
    double dir_x,
    double dir_y,
    double dir_z,
    double r,
    double g,
    double b
) {
    float dx = (float)dir_x;
    float dy = (float)dir_y;
    float dz = (float)dir_z;
    float len = sqrtf(dx * dx + dy * dy + dz * dz);
    if (len < 1e-6f) {
        dx = 0.0f;
        dy = -1.0f;
        dz = 0.0f;
    } else {
        dx /= len;
        dy /= len;
        dz /= len;
    }
    g_light_dir[0] = dx;
    g_light_dir[1] = dy;
    g_light_dir[2] = dz;
    g_light_color[0] = (float)r;
    g_light_color[1] = (float)g;
    g_light_color[2] = (float)b;
    rebuild_light_vp_matrix();
    g_lights_dirty = true;
}

void aware_gfx3d_set_ambient(double r, double g, double b) {
    g_ambient_color[0] = (r > 0.0) ? (float)r : 0.0f;
    g_ambient_color[1] = (g > 0.0) ? (float)g : 0.0f;
    g_ambient_color[2] = (b > 0.0) ? (float)b : 0.0f;
    g_lights_dirty = true;
}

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
) {
    if (index < 0 || index >= AWARE_GFX3D_MAX_POINT_LIGHTS) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): gfx3d_point_light_set invalid light index %lld (valid: 0..%d)\n",
            __FILE__,
            __LINE__,
            (long long)index,
            AWARE_GFX3D_MAX_POINT_LIGHTS - 1
        );
        fflush(stderr);
        return;
    }
    float rad = (radius > 0.0) ? (float)radius : 0.0f;
    float inten = (intensity > 0.0) ? (float)intensity : 0.0f;
    if (rad <= 0.0f || inten <= 0.0f) {
        rad = 0.0f;
        inten = 0.0f;
    }
    float cr = (r > 0.0) ? (float)r : 0.0f;
    float cg = (g > 0.0) ? (float)g : 0.0f;
    float cb = (b > 0.0) ? (float)b : 0.0f;

    size_t base = (size_t)index * 4u;
    g_pt_pos_radius[base + 0u] = (float)x;
    g_pt_pos_radius[base + 1u] = (float)y;
    g_pt_pos_radius[base + 2u] = (float)z;
    g_pt_pos_radius[base + 3u] = rad;

    g_pt_color_intensity[base + 0u] = cr;
    g_pt_color_intensity[base + 1u] = cg;
    g_pt_color_intensity[base + 2u] = cb;
    g_pt_color_intensity[base + 3u] = inten;
    g_lights_dirty = true;
}

void aware_gfx3d_point_light_disable(int64_t index) {
    if (index < 0 || index >= AWARE_GFX3D_MAX_POINT_LIGHTS) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): gfx3d_point_light_disable invalid light index %lld (valid: 0..%d)\n",
            __FILE__,
            __LINE__,
            (long long)index,
            AWARE_GFX3D_MAX_POINT_LIGHTS - 1
        );
        fflush(stderr);
        return;
    }
    size_t base = (size_t)index * 4u;
    g_pt_pos_radius[base + 0u] = 0.0f;
    g_pt_pos_radius[base + 1u] = 0.0f;
    g_pt_pos_radius[base + 2u] = 0.0f;
    g_pt_pos_radius[base + 3u] = 0.0f;
    g_pt_color_intensity[base + 0u] = 0.0f;
    g_pt_color_intensity[base + 1u] = 0.0f;
    g_pt_color_intensity[base + 2u] = 0.0f;
    g_pt_color_intensity[base + 3u] = 0.0f;
    g_lights_dirty = true;
}

void aware_gfx3d_point_lights_clear(void) {
    memset(g_pt_pos_radius, 0, sizeof(g_pt_pos_radius));
    memset(g_pt_color_intensity, 0, sizeof(g_pt_color_intensity));
    g_lights_dirty = true;
}

void aware_gfx3d_shadows_set_enabled(int64_t enabled) {
    g_shadows_enabled = (enabled != 0);
    g_lights_dirty = true;
}

void aware_gfx3d_shadows_set_bounds(double half_extent, double near_plane, double far_plane) {
    if (half_extent <= 0.0 || near_plane <= 0.0 || far_plane <= near_plane) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): gfx3d_shadows_set_bounds invalid bounds (half_extent=%.4f, near=%.4f, far=%.4f); clamping to safe defaults\n",
            __FILE__,
            __LINE__,
            half_extent,
            near_plane,
            far_plane
        );
        fflush(stderr);
    }
    float he = (half_extent > 0.0) ? (float)half_extent : 1.0f;
    float np = (near_plane > 0.0) ? (float)near_plane : 0.1f;
    float fp = (far_plane > (double)np + 0.01) ? (float)far_plane : (np + 10.0f);
    g_shadow_half_extent = he;
    g_shadow_near = np;
    g_shadow_far = fp;
    rebuild_light_vp_matrix();
    g_lights_dirty = true;
}

void aware_gfx3d_shadows_set_bias(double bias) {
    if (bias < 0.0 || bias > 0.1) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): gfx3d_shadows_set_bias out-of-range bias %.6f (clamping to 0.0..0.1)\n",
            __FILE__,
            __LINE__,
            bias
        );
        fflush(stderr);
    }
    float b = (float)bias;
    if (b < 0.0f) {
        b = 0.0f;
    } else if (b > 0.1f) {
        b = 0.1f;
    }
    g_shadow_bias = b;
    g_lights_dirty = true;
}

void aware_gfx3d_shadows_set_cast(int64_t enabled) {
    g_shadow_cast_enabled = (enabled != 0);
}

void aware_gfx3d_shadows_set_center(double x, double y, double z) {
    g_shadow_center[0] = (float)x;
    g_shadow_center[1] = (float)y;
    g_shadow_center[2] = (float)z;
    rebuild_light_vp_matrix();
    g_lights_dirty = true;
}

int64_t aware_gfx3d_mesh_create(AwareConstSlice_Float verts, AwareConstSlice_Int indices) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): gfx3d_mesh_create called before gfx3d_open\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return -1;
    }
    if (verts.ptr == NULL || verts.len <= 0 || (verts.len % AWARE_GFX3D_VERTEX_STRIDE) != 0) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): invalid vertex slice length %lld (must be positive multiple of %d: px,py,pz,nx,ny,nz,r,g,b,u,v)\n",
            __FILE__,
            __LINE__,
            (long long)verts.len,
            AWARE_GFX3D_VERTEX_STRIDE
        );
        fflush(stderr);
        return -1;
    }
    if (indices.ptr == NULL || indices.len <= 0 || (indices.len % 3) != 0) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): invalid index slice length %lld (must be positive multiple of 3)\n",
            __FILE__,
            __LINE__,
            (long long)indices.len
        );
        fflush(stderr);
        return -1;
    }

    int slot = -1;
    for (int i = 0; i < AWARE_GFX3D_MAX_MESHES; ++i) {
        if (!g_meshes[i].active) {
            slot = i;
            break;
        }
    }
    if (slot < 0) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): mesh table full (max %d)\n",
            __FILE__,
            __LINE__,
            AWARE_GFX3D_MAX_MESHES
        );
        fflush(stderr);
        return -1;
    }

    int64_t vertex_count = verts.len / AWARE_GFX3D_VERTEX_STRIDE;
    for (int64_t i = 0; i < indices.len; ++i) {
        int64_t idx = indices.ptr[i];
        if (idx < 0 || idx >= vertex_count) {
            fprintf(
                stderr,
                "aware gfx3d (%s:%d): mesh index[%lld]=%lld out of bounds (vertex_count=%lld)\n",
                __FILE__,
                __LINE__,
                (long long)i,
                (long long)idx,
                (long long)vertex_count
            );
            fflush(stderr);
            return -1;
        }
    }

    float *vdata = (float *)malloc((size_t)verts.len * sizeof(float));
    uint32_t *idata = (uint32_t *)malloc((size_t)indices.len * sizeof(uint32_t));
    if (vdata == NULL || idata == NULL) {
        free(vdata);
        free(idata);
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): out of memory staging mesh buffers\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return -1;
    }
    for (int64_t i = 0; i < verts.len; ++i) {
        vdata[i] = (float)verts.ptr[i];
    }
    for (int64_t i = 0; i < indices.len; ++i) {
        idata[i] = (uint32_t)indices.ptr[i];
    }

    GLuint vao = 0u;
    GLuint vbo = 0u;
    GLuint ebo = 0u;
    g_gl.GenVertexArrays(1, &vao);
    g_gl.GenBuffers(1, &vbo);
    g_gl.GenBuffers(1, &ebo);

    g_gl.BindVertexArray(vao);
    g_gl.BindBuffer(GL_ARRAY_BUFFER, vbo);
    g_gl.BufferData(
        GL_ARRAY_BUFFER,
        (GLsizeiptr)((size_t)verts.len * sizeof(float)),
        vdata,
        GL_STATIC_DRAW
    );

    g_gl.BindBuffer(GL_ELEMENT_ARRAY_BUFFER, ebo);
    g_gl.BufferData(
        GL_ELEMENT_ARRAY_BUFFER,
        (GLsizeiptr)((size_t)indices.len * sizeof(uint32_t)),
        idata,
        GL_STATIC_DRAW
    );

    const GLsizei stride = (GLsizei)(AWARE_GFX3D_VERTEX_STRIDE * sizeof(float));
    g_gl.EnableVertexAttribArray(0u);
    g_gl.VertexAttribPointer(0u, 3, GL_FLOAT, GL_FALSE, stride, (const void *)0);
    g_gl.EnableVertexAttribArray(1u);
    g_gl.VertexAttribPointer(1u, 3, GL_FLOAT, GL_FALSE, stride, (const void *)(3u * sizeof(float)));
    g_gl.EnableVertexAttribArray(2u);
    g_gl.VertexAttribPointer(2u, 3, GL_FLOAT, GL_FALSE, stride, (const void *)(6u * sizeof(float)));
    g_gl.EnableVertexAttribArray(3u);
    g_gl.VertexAttribPointer(3u, 2, GL_FLOAT, GL_FALSE, stride, (const void *)(9u * sizeof(float)));

    g_gl.BindVertexArray(0u);
    free(vdata);
    free(idata);

    GLenum err = g_gl.GetError();
    if (err != GL_NO_ERROR) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): OpenGL error 0x%x during gfx3d_mesh_create\n",
            __FILE__,
            __LINE__,
            (unsigned int)err
        );
        fflush(stderr);
        g_gl.DeleteBuffers(1, &ebo);
        g_gl.DeleteBuffers(1, &vbo);
        g_gl.DeleteVertexArrays(1, &vao);
        return -1;
    }

    g_meshes[slot].active = true;
    g_meshes[slot].vao = vao;
    g_meshes[slot].vbo = vbo;
    g_meshes[slot].ebo = ebo;
    g_meshes[slot].index_count = (GLsizei)indices.len;
    return (int64_t)slot;
}

void aware_gfx3d_mesh_destroy(int64_t handle) {
    if (handle < 0 || handle >= AWARE_GFX3D_MAX_MESHES) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): gfx3d_mesh_destroy invalid mesh handle %lld\n",
            __FILE__,
            __LINE__,
            (long long)handle
        );
        fflush(stderr);
        return;
    }
    AwareGfx3dMeshSlot *slot = &g_meshes[handle];
    if (!slot->active) {
        return;
    }
    if (g_gl_recording) {
        AwareGlDeferredDelete d;
        memset(&d, 0, sizeof(d));
        d.is_mesh = true;
        d.vao = slot->vao;
        d.vbo = slot->vbo;
        d.ebo = slot->ebo;
        queue_gl_deferred_delete(&d);
    } else if (g_gl_loaded) {
        if (slot->ebo != 0u) {
            g_gl.DeleteBuffers(1, &slot->ebo);
        }
        if (slot->vbo != 0u) {
            g_gl.DeleteBuffers(1, &slot->vbo);
        }
        if (slot->vao != 0u) {
            g_gl.DeleteVertexArrays(1, &slot->vao);
        }
    }
    slot->active = false;
    slot->vao = 0u;
    slot->vbo = 0u;
    slot->ebo = 0u;
    slot->index_count = 0;
}

int64_t aware_gfx3d_texture_create(AwareConstSlice_Int rgba, int64_t width, int64_t height) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): gfx3d_texture_create called before gfx3d_open\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return -1;
    }
    if (width <= 0 || height <= 0 ||
        width > AWARE_GFX3D_MAX_TEXTURE_DIM || height > AWARE_GFX3D_MAX_TEXTURE_DIM) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): invalid texture dimensions %lldx%lld (must be 1..=%d)\n",
            __FILE__,
            __LINE__,
            (long long)width,
            (long long)height,
            AWARE_GFX3D_MAX_TEXTURE_DIM
        );
        fflush(stderr);
        return -1;
    }
    int64_t expected_len = width * height * 4;
    if (rgba.ptr == NULL || rgba.len != expected_len) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): invalid texture RGBA slice length %lld (expected %lld for %lldx%lld RGBA)\n",
            __FILE__,
            __LINE__,
            (long long)rgba.len,
            (long long)expected_len,
            (long long)width,
            (long long)height
        );
        fflush(stderr);
        return -1;
    }

    int slot = -1;
    for (int i = 1; i <= AWARE_GFX3D_MAX_TEXTURES; ++i) {
        if (!g_textures[i].active) {
            slot = i;
            break;
        }
    }
    if (slot < 0) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): texture table full (max %d)\n",
            __FILE__,
            __LINE__,
            AWARE_GFX3D_MAX_TEXTURES
        );
        fflush(stderr);
        return -1;
    }

    uint8_t *pixels = (uint8_t *)malloc((size_t)expected_len);
    if (pixels == NULL) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): out of memory staging %lldx%lld texture\n",
            __FILE__,
            __LINE__,
            (long long)width,
            (long long)height
        );
        fflush(stderr);
        return -1;
    }
    for (int64_t i = 0; i < expected_len; ++i) {
        int64_t v = rgba.ptr[i];
        if (v < 0) {
            v = 0;
        } else if (v > 255) {
            v = 255;
        }
        pixels[i] = (uint8_t)v;
    }

    GLuint tex = 0u;
    bool ok = create_gl_texture_rgba(pixels, (int)width, (int)height, &tex);
    free(pixels);

    /* Restore previously bound texture so creation has no hidden binding side effect. */
    g_gl.ActiveTexture(GL_TEXTURE0);
    if (g_bound_texture >= 0 && g_bound_texture <= AWARE_GFX3D_MAX_TEXTURES &&
        g_textures[g_bound_texture].active) {
        g_gl.BindTexture(GL_TEXTURE_2D, g_textures[g_bound_texture].tex);
    }
    if (!ok) {
        return -1;
    }

    g_textures[slot].active = true;
    g_textures[slot].tex = tex;
    g_textures[slot].width = (int)width;
    g_textures[slot].height = (int)height;
    return (int64_t)slot;
}

void aware_gfx3d_texture_destroy(int64_t handle) {
    if (handle == 0) {
        return; /* Built-in 1x1 white fallback texture: silent no-op */
    }
    if (handle < 0 || handle > AWARE_GFX3D_MAX_TEXTURES) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): gfx3d_texture_destroy invalid texture handle %lld\n",
            __FILE__,
            __LINE__,
            (long long)handle
        );
        fflush(stderr);
        return;
    }
    AwareGfx3dTextureSlot *slot = &g_textures[handle];
    if (!slot->active) {
        return;
    }
    if (g_gl_recording) {
        AwareGlDeferredDelete d;
        memset(&d, 0, sizeof(d));
        d.is_mesh = false;
        d.tex = slot->tex;
        queue_gl_deferred_delete(&d);
    } else if (g_gl_loaded && slot->tex != 0u) {
        g_gl.DeleteTextures(1, &slot->tex);
    }
    slot->active = false;
    slot->tex = 0u;
    slot->width = 0;
    slot->height = 0;
    if (g_bound_texture == handle) {
        g_bound_texture = 0;
        if (g_gl_loaded && g_textures[0].active) {
            g_gl.ActiveTexture(GL_TEXTURE0);
            g_gl.BindTexture(GL_TEXTURE_2D, g_textures[0].tex);
        }
    }
}

void aware_gfx3d_bind_texture(int64_t handle) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        return;
    }
    if (handle == 0 || handle == -1) {
        g_bound_texture = 0;
        if (g_textures[0].active) {
            g_gl.ActiveTexture(GL_TEXTURE0);
            g_gl.BindTexture(GL_TEXTURE_2D, g_textures[0].tex);
        }
        return;
    }
    if (handle < 1 || handle > AWARE_GFX3D_MAX_TEXTURES || !g_textures[handle].active) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): invalid texture handle %lld\n",
            __FILE__,
            __LINE__,
            (long long)handle
        );
        fflush(stderr);
        g_bound_texture = 0;
        if (g_textures[0].active) {
            g_gl.ActiveTexture(GL_TEXTURE0);
            g_gl.BindTexture(GL_TEXTURE_2D, g_textures[0].tex);
        }
        return;
    }
    g_bound_texture = handle;
    g_gl.ActiveTexture(GL_TEXTURE0);
    g_gl.BindTexture(GL_TEXTURE_2D, g_textures[handle].tex);
}

static void draw_mesh_with_mat4_tinted(
    int64_t handle,
    const float model[16],
    const float tint[4]
) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        return;
    }
    if (handle < 0 || handle >= AWARE_GFX3D_MAX_MESHES || !g_meshes[handle].active) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): invalid mesh handle %lld\n",
            __FILE__,
            __LINE__,
            (long long)handle
        );
        fflush(stderr);
        return;
    }
    float mvp[16];
    mat4_mul(g_view_proj_mat, model, mvp);
    if (g_gl_recording) {
        if (g_gl_draw_cmd_count == g_gl_draw_cmd_cap) {
            size_t new_cap = (g_gl_draw_cmd_cap == 0u) ? 64u : (g_gl_draw_cmd_cap * 2u);
            AwareGlDrawCmd *grown = (AwareGlDrawCmd *)realloc(
                g_gl_draw_cmds,
                new_cap * sizeof(AwareGlDrawCmd)
            );
            if (grown == NULL) {
                return;
            }
            g_gl_draw_cmds = grown;
            g_gl_draw_cmd_cap = new_cap;
        }
        AwareGlDrawCmd *dc = &g_gl_draw_cmds[g_gl_draw_cmd_count++];
        dc->is_clear_depth = false;
        dc->vao = g_meshes[handle].vao;
        dc->index_count = g_meshes[handle].index_count;
        int64_t tex_idx = (g_bound_texture >= 0 && g_bound_texture <= AWARE_GFX3D_MAX_TEXTURES &&
                           g_textures[g_bound_texture].active)
            ? g_bound_texture
            : 0;
        dc->tex = g_textures[tex_idx].active ? g_textures[tex_idx].tex : 0u;
        dc->cast_shadow = g_shadow_cast_enabled;
        dc->unlit = g_unlit;
        memcpy(dc->model, model, sizeof(dc->model));
        memcpy(dc->mvp, mvp, sizeof(dc->mvp));
        memcpy(dc->tint, tint, sizeof(dc->tint));
        return;
    }
    if (g_lights_dirty) {
        upload_gl_lights();
    }
    if (g_loc_mvp >= 0) {
        g_gl.UniformMatrix4fv(g_loc_mvp, 1, GL_FALSE, mvp);
    }
    if (g_loc_model >= 0) {
        g_gl.UniformMatrix4fv(g_loc_model, 1, GL_FALSE, model);
    }
    if (g_loc_tint >= 0) {
        g_gl.Uniform4fv(g_loc_tint, 1, tint);
    }
    if (g_loc_unlit >= 0) {
        g_gl.Uniform1i(g_loc_unlit, g_unlit ? 1 : 0);
    }
    g_gl.BindVertexArray(g_meshes[handle].vao);
    g_gl.DrawElements(GL_TRIANGLES, g_meshes[handle].index_count, GL_UNSIGNED_INT, (const void *)0);
}

void aware_gfx3d_draw_mesh(int64_t handle, AwareConstSlice_Float model_mat) {
    if (model_mat.ptr == NULL || model_mat.len != 16) {
        fprintf(
            stderr,
            "aware gfx3d (%s:%d): gfx3d_draw_mesh expects 16-element 4x4 matrix slice, got %lld\n",
            __FILE__,
            __LINE__,
            (long long)model_mat.len
        );
        fflush(stderr);
        return;
    }
    float model[16];
    for (int i = 0; i < 16; ++i) {
        model[i] = (float)model_mat.ptr[i];
    }
    static const float k_default_tint[4] = { 1.0f, 1.0f, 1.0f, 1.0f };
    draw_mesh_with_mat4_tinted(handle, model, k_default_tint);
}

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
) {
    float cx = cosf((float)rx);
    float srx = sinf((float)rx);
    float cy = cosf((float)ry);
    float sry = sinf((float)ry);
    float cz = cosf((float)rz);
    float srz = sinf((float)rz);

    /* Column-major T * Rz * Ry * Rx * S */
    float m[16];
    m[0] = (cz * cy) * (float)sx;
    m[1] = (srz * cy) * (float)sx;
    m[2] = (-sry) * (float)sx;
    m[3] = 0.0f;

    m[4] = (cz * sry * srx - srz * cx) * (float)sy;
    m[5] = (srz * sry * srx + cz * cx) * (float)sy;
    m[6] = (cy * srx) * (float)sy;
    m[7] = 0.0f;

    m[8] = (cz * sry * cx + srz * srx) * (float)sz;
    m[9] = (srz * sry * cx - cz * srx) * (float)sz;
    m[10] = (cy * cx) * (float)sz;
    m[11] = 0.0f;

    m[12] = (float)tx;
    m[13] = (float)ty;
    m[14] = (float)tz;
    m[15] = 1.0f;

    float tint[4];
    tint[0] = (r > 0.0) ? (float)r : 0.0f;
    tint[1] = (g > 0.0) ? (float)g : 0.0f;
    tint[2] = (b > 0.0) ? (float)b : 0.0f;
    float fa = (float)a;
    if (fa < 0.0f) {
        fa = 0.0f;
    } else if (fa > 1.0f) {
        fa = 1.0f;
    }
    tint[3] = fa;

    draw_mesh_with_mat4_tinted(handle, m, tint);
}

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
) {
    aware_gfx3d_draw_mesh_trs_tinted(
        handle,
        tx,
        ty,
        tz,
        rx,
        ry,
        rz,
        sx,
        sy,
        sz,
        1.0,
        1.0,
        1.0,
        1.0
    );
}

/* === 2D Screen-Space HUD / Overlay Pass (w [Display]) === */

static void get_gl_hud_size(float *out_w, float *out_h) {
    int lw = 0;
    int lh = 0;
    if (g_gfx_window != NULL && SDL_GetWindowSize(g_gfx_window, &lw, &lh) && lw > 0 && lh > 0) {
        *out_w = (float)lw;
        *out_h = (float)lh;
    } else {
        *out_w = (g_fb_width > 0) ? (float)g_fb_width : 800.0f;
        *out_h = (g_fb_height > 0) ? (float)g_fb_height : 600.0f;
    }
}

void aware_gfx3d_draw_rect(
    double x,
    double y,
    double w,
    double h,
    double r,
    double g,
    double b,
    double a
) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        return;
    }
    float hud_w = 0.0f;
    float hud_h = 0.0f;
    get_gl_hud_size(&hud_w, &hud_h);
    aware_hud2d_push_rect(&g_hud_buf, hud_w, hud_h, x, y, w, h, r, g, b, a);
}

void aware_gfx3d_draw_line(
    double x1,
    double y1,
    double x2,
    double y2,
    double r,
    double g,
    double b,
    double a
) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        return;
    }
    float hud_w = 0.0f;
    float hud_h = 0.0f;
    get_gl_hud_size(&hud_w, &hud_h);
    aware_hud2d_push_line(&g_hud_buf, hud_w, hud_h, x1, y1, x2, y2, r, g, b, a);
}

void aware_gfx3d_draw_text(
    AwareString text,
    double x,
    double y,
    double scale,
    double r,
    double g,
    double b,
    double a
) {
    if (g_gfx_window == NULL || !g_gl_loaded) {
        return;
    }
    float hud_w = 0.0f;
    float hud_h = 0.0f;
    get_gl_hud_size(&hud_w, &hud_h);
    aware_hud2d_push_text(&g_hud_buf, hud_w, hud_h, text.ptr, text.len, x, y, scale, r, g, b, a);
}

AwareString aware_gfx3d_backend_name(void) {
    static const char k_name[] = "OpenGL 4.6 Core";
    AwareString s;
    s.ptr = k_name;
    s.len = sizeof(k_name) - 1u;
    return s;
}

AwareString aware_gfx3d_version_string(void) {
    AwareString s;
    s.ptr = g_version_buf;
    s.len = g_version_len;
    return s;
}

int64_t aware_gfx3d_window_width(void) {
    if (g_gfx_window == NULL) {
        return 0;
    }
    int lw = 0;
    int lh = 0;
    if (SDL_GetWindowSize(g_gfx_window, &lw, &lh) && lw > 0) {
        return (int64_t)lw;
    }
    return (g_fb_width > 0) ? (int64_t)g_fb_width : 0;
}

int64_t aware_gfx3d_window_height(void) {
    if (g_gfx_window == NULL) {
        return 0;
    }
    int lw = 0;
    int lh = 0;
    if (SDL_GetWindowSize(g_gfx_window, &lw, &lh) && lh > 0) {
        return (int64_t)lh;
    }
    return (g_fb_height > 0) ? (int64_t)g_fb_height : 0;
}

/* === Input & Timing === */

int64_t aware_gfx3d_poll_event(void) {
    g_mouse_dx = 0.0;
    g_mouse_dy = 0.0;
    SDL_Event ev;
    while (SDL_PollEvent(&ev)) {
        if (ev.type == SDL_EVENT_QUIT || ev.type == SDL_EVENT_WINDOW_CLOSE_REQUESTED) {
            g_quit_requested = true;
        } else if (
            ev.type == SDL_EVENT_WINDOW_RESIZED ||
            ev.type == SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED
        ) {
            sync_viewport_if_needed();
        } else if (ev.type == SDL_EVENT_MOUSE_MOTION) {
            g_mouse_dx += (double)ev.motion.xrel;
            g_mouse_dy += (double)ev.motion.yrel;
        }
    }
    g_mouse_buttons = SDL_GetMouseState(&g_mouse_x, &g_mouse_y);
    return g_quit_requested ? 1 : 0;
}

int64_t aware_gfx3d_key_down(int64_t scancode) {
    int numkeys = 0;
    const bool *state = SDL_GetKeyboardState(&numkeys);
    if (state == NULL || scancode < 0 || scancode >= (int64_t)numkeys) {
        return 0;
    }
    return state[(int)scancode] ? 1 : 0;
}

int64_t aware_gfx3d_mouse_x(void) {
    g_mouse_buttons = SDL_GetMouseState(&g_mouse_x, &g_mouse_y);
    return (int64_t)g_mouse_x;
}

int64_t aware_gfx3d_mouse_y(void) {
    g_mouse_buttons = SDL_GetMouseState(&g_mouse_x, &g_mouse_y);
    return (int64_t)g_mouse_y;
}

int64_t aware_gfx3d_mouse_down(int64_t button) {
    if (button < 1 || button > 5) {
        return 0;
    }
    g_mouse_buttons = SDL_GetMouseState(&g_mouse_x, &g_mouse_y);
    return (g_mouse_buttons & SDL_BUTTON_MASK((int)button)) != 0u ? 1 : 0;
}

bool aware_gfx3d_set_relative_mouse(bool enabled) {
    g_mouse_dx = 0.0;
    g_mouse_dy = 0.0;
    if (g_gfx_window == NULL) {
        return false;
    }
    bool ok = SDL_SetWindowRelativeMouseMode(g_gfx_window, enabled);
    if (!ok) {
        if (!gfx3d_is_headless_driver()) {
            fprintf(
                stderr,
                "aware gfx3d (%s:%d): SDL_SetWindowRelativeMouseMode failed: %s\n",
                __FILE__,
                __LINE__,
                SDL_GetError()
            );
            fflush(stderr);
        }
        return false;
    }
    return true;
}

double aware_gfx3d_mouse_dx(void) {
    return g_mouse_dx;
}

double aware_gfx3d_mouse_dy(void) {
    return g_mouse_dy;
}

int64_t aware_gfx3d_time_ticks_ms(void) {
    return (int64_t)SDL_GetTicks();
}

int64_t aware_gfx3d_time_ticks_us(void) {
    return (int64_t)(SDL_GetTicksNS() / 1000u);
}

double aware_gfx3d_time_delta(void) {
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

/* === Audio (w [Audio]) === */

static bool ensure_gfx3d_audio_init(void) {
    if (!SDL_WasInit(SDL_INIT_AUDIO)) {
        if (!SDL_InitSubSystem(SDL_INIT_AUDIO)) {
            fprintf(
                stderr,
                "aware gfx3d (%s:%d): SDL_InitSubSystem(AUDIO) failed: %s\n",
                __FILE__,
                __LINE__,
                SDL_GetError()
            );
            fflush(stderr);
            return false;
        }
    }
    return true;
}

void aware_gfx3d_audio_beep(double freq, int64_t duration_ms) {
    if (freq <= 0.0 || duration_ms <= 0) {
        return;
    }
    if (!ensure_gfx3d_audio_init()) {
        return;
    }

    const int sample_rate = 44100;
    if (g_gfx3d_beep_stream == NULL) {
        SDL_AudioSpec spec;
        spec.format = SDL_AUDIO_F32;
        spec.channels = 1;
        spec.freq = sample_rate;
        g_gfx3d_beep_stream = SDL_OpenAudioDeviceStream(
            SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
            &spec,
            NULL,
            NULL
        );
        if (g_gfx3d_beep_stream == NULL) {
            if (!gfx3d_is_headless_driver()) {
                fprintf(
                    stderr,
                    "aware gfx3d (%s:%d): SDL_OpenAudioDeviceStream failed: %s\n",
                    __FILE__,
                    __LINE__,
                    SDL_GetError()
                );
                fflush(stderr);
            }
            return;
        }
    }

    int64_t clamped_ms = duration_ms > 5000 ? 5000 : duration_ms;
    size_t sample_count = (size_t)((clamped_ms * sample_rate) / 1000);
    if (sample_count == 0u) {
        return;
    }

    float *samples = (float *)malloc(sample_count * sizeof(float));
    if (samples == NULL) {
        return;
    }

    double step = (2.0 * AWARE_PI * freq) / (double)sample_rate;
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
        g_gfx3d_beep_stream,
        samples,
        (int)(sample_count * sizeof(float))
    );
    free(samples);
    if (ok) {
        SDL_ResumeAudioStreamDevice(g_gfx3d_beep_stream);
    }
}
