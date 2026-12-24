/* Aware Official 3D Graphics GLB Asset Loader Header (Zone 1 — Backend-Agnostic)
 *
 * Shared binary glTF 2.0 (.glb) single-primitive, multi-primitive, and cached
 * document-handle loader used identically by both OpenGL 4.6 Core (gfx3d_gl_bridge.c)
 * and Vulkan 1.4 (gfx3d_vk_bridge.c) via aware_gfx3d_mesh_create / aware_gfx3d_texture_create.
 */
#ifndef AWARE_GFX3D_GLB_LOADER_H
#define AWARE_GFX3D_GLB_LOADER_H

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

/* Active backend upload entry points (implemented by gfx3d_gl_bridge.c or gfx3d_vk_bridge.c). */
int64_t aware_gfx3d_mesh_create(AwareConstSlice_Float verts, AwareConstSlice_Int indices);
int64_t aware_gfx3d_texture_create(AwareConstSlice_Int rgba, int64_t width, int64_t height);

/* Path-based GLB Asset Loader API (backward-compatible) */
int64_t aware_gfx3d_glb_primitive_count(AwareString path);
int64_t aware_gfx3d_load_glb_mesh(AwareString path);
int64_t aware_gfx3d_load_glb_texture(AwareString path);
int64_t aware_gfx3d_load_glb_mesh_at(AwareString path, int64_t prim_index);
int64_t aware_gfx3d_load_glb_texture_at(AwareString path, int64_t prim_index);

/* Cached GLB Document Handle API (parse once, deduplicate shared GPU textures) */
int64_t aware_gfx3d_glb_open(AwareString path);
void aware_gfx3d_glb_close(int64_t doc);
int64_t aware_gfx3d_glb_doc_primitive_count(int64_t doc);
int64_t aware_gfx3d_glb_doc_load_mesh(int64_t doc, int64_t prim_index);
int64_t aware_gfx3d_glb_doc_load_texture(int64_t doc, int64_t prim_index);

#endif /* AWARE_GFX3D_GLB_LOADER_H */
