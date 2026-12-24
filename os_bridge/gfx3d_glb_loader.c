/* Aware Official 3D Graphics GLB Asset Loader Implementation (Zone 1)
 *
 * Loads binary glTF 2.0 (.glb) single-primitive, multi-primitive, and cached
 * document-handle assets into the canonical 11-float interleaved layout
 * (px, py, pz, nx, ny, nz, r, g, b, u, v), baking node world transforms
 * (translation/rotation/scale, inverse-transpose normals, mirrored winding flip)
 * and pbrMetallicRoughness.baseColorFactor RGB tint, and decoding embedded
 * baseColorTexture PNG/JPEG images to RGBA via vendored single-header cgltf.h (MIT)
 * and stb_image.h (Public Domain / MIT).
 *
 * Cached document handles (gfx3d_glb_open / gfx3d_glb_close) parse the .glb once
 * and cache uploaded GPU texture handles per glTF image index so multiple primitives
 * sharing the same image reuse a single VRAM texture without duplicate uploads.
 *
 * Uploads directly through aware_gfx3d_mesh_create / aware_gfx3d_texture_create
 * so OpenGL 4.6 Core and Vulkan 1.4 render loaded .glb assets identically.
 */
#include "gfx3d_glb_loader.h"

#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* Suppress third-party vendor warnings strictly around vendored headers. */
#if defined(__GNUC__) || defined(__clang__)
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wall"
#pragma GCC diagnostic ignored "-Wextra"
#pragma GCC diagnostic ignored "-Wpedantic"
#pragma GCC diagnostic ignored "-Wunused-function"
#pragma GCC diagnostic ignored "-Wunused-parameter"
#pragma GCC diagnostic ignored "-Wsign-compare"
#pragma GCC diagnostic ignored "-Wmissing-field-initializers"
#endif

#define CGLTF_IMPLEMENTATION
#include "cgltf.h"

#define STB_IMAGE_IMPLEMENTATION
#define STBI_ONLY_PNG
#define STBI_ONLY_JPEG
#include "stb_image.h"

#if defined(__GNUC__) || defined(__clang__)
#pragma GCC diagnostic pop
#endif

#define AWARE_GLB_VERTEX_STRIDE 11 /* px, py, pz, nx, ny, nz, r, g, b, u, v */
#define AWARE_GLB_PATH_BUF_SIZE 4096
#define AWARE_GLB_MAX_DOCS 32
#define AWARE_GLB_TEX_UNCACHED ((int64_t)-2)

typedef struct {
    const cgltf_primitive *prim;
    float world_mat[16];
} AwareGlbPrimEntry;

typedef struct {
    bool active;
    char path[AWARE_GLB_PATH_BUF_SIZE];
    cgltf_data *data;
    AwareGlbPrimEntry *prims;
    size_t prim_count;
    int64_t *image_tex_handles;
    size_t image_count;
} AwareGlbDocSlot;

static AwareGlbDocSlot g_glb_docs[AWARE_GLB_MAX_DOCS];

static bool glb_copy_path(AwareString path, char *out_buf, size_t cap) {
    if (path.ptr == NULL || path.len == 0u) {
        return false;
    }
    if (path.len >= cap) {
        return false;
    }
    memcpy(out_buf, path.ptr, path.len);
    out_buf[path.len] = '\0';
    return true;
}

static const char *glb_result_name(cgltf_result r) {
    switch (r) {
        case cgltf_result_success: return "success";
        case cgltf_result_data_too_short: return "data_too_short";
        case cgltf_result_unknown_format: return "unknown_format";
        case cgltf_result_invalid_json: return "invalid_json";
        case cgltf_result_invalid_gltf: return "invalid_gltf";
        case cgltf_result_invalid_options: return "invalid_options";
        case cgltf_result_file_not_found: return "file_not_found";
        case cgltf_result_io_error: return "io_error";
        case cgltf_result_out_of_memory: return "out_of_memory";
        case cgltf_result_legacy_gltf: return "legacy_gltf";
        default: return "unknown_error";
    }
}

static void glb_mat4_identity(float out[16]) {
    memset(out, 0, sizeof(float) * 16u);
    out[0] = 1.0f;
    out[5] = 1.0f;
    out[10] = 1.0f;
    out[15] = 1.0f;
}

static float glb_clamp01(float v) {
    if (v < 0.0f) {
        return 0.0f;
    }
    if (v > 1.0f) {
        return 1.0f;
    }
    return v;
}

/* Computes column-major 3x3 normal matrix (inverse transpose of upper-left 3x3 of m)
 * and returns the determinant of the upper-left 3x3 (negative => mirrored winding). */
static float glb_compute_normal_mat3(const float m[16], float out_nmat[9]) {
    float c0x = m[0], c0y = m[1], c0z = m[2];
    float c1x = m[4], c1y = m[5], c1z = m[6];
    float c2x = m[8], c2y = m[9], c2z = m[10];

    float x0 = c1y * c2z - c1z * c2y;
    float y0 = c1z * c2x - c1x * c2z;
    float z0 = c1x * c2y - c1y * c2x;

    float x1 = c2y * c0z - c2z * c0y;
    float y1 = c2z * c0x - c2x * c0z;
    float z1 = c2x * c0y - c2y * c0x;

    float x2 = c0y * c1z - c0z * c1y;
    float y2 = c0z * c1x - c0x * c1z;
    float z2 = c0x * c1y - c0y * c1x;

    float det = c0x * x0 + c0y * y0 + c0z * z0;
    if (fabsf(det) > 1e-8f) {
        float inv_det = 1.0f / det;
        out_nmat[0] = x0 * inv_det;
        out_nmat[1] = y0 * inv_det;
        out_nmat[2] = z0 * inv_det;
        out_nmat[3] = x1 * inv_det;
        out_nmat[4] = y1 * inv_det;
        out_nmat[5] = z1 * inv_det;
        out_nmat[6] = x2 * inv_det;
        out_nmat[7] = y2 * inv_det;
        out_nmat[8] = z2 * inv_det;
    } else {
        out_nmat[0] = c0x;
        out_nmat[1] = c0y;
        out_nmat[2] = c0z;
        out_nmat[3] = c1x;
        out_nmat[4] = c1y;
        out_nmat[5] = c1z;
        out_nmat[6] = c2x;
        out_nmat[7] = c2y;
        out_nmat[8] = c2z;
    }
    return det;
}

static cgltf_data *glb_open_and_load(const char *cpath, const char *fn_label, bool load_buffers) {
    cgltf_options options;
    memset(&options, 0, sizeof(options));
    cgltf_data *data = NULL;

    cgltf_result res = cgltf_parse_file(&options, cpath, &data);
    if (res != cgltf_result_success || data == NULL) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): %s failed to parse '%s' (%s)\n",
            __FILE__,
            __LINE__,
            fn_label,
            cpath,
            glb_result_name(res)
        );
        fflush(stderr);
        if (data != NULL) {
            cgltf_free(data);
        }
        return NULL;
    }

    if (load_buffers) {
        res = cgltf_load_buffers(&options, data, cpath);
        if (res != cgltf_result_success) {
            fprintf(
                stderr,
                "aware gfx3d_glb (%s:%d): %s failed to load buffers for '%s' (%s)\n",
                __FILE__,
                __LINE__,
                fn_label,
                cpath,
                glb_result_name(res)
            );
            fflush(stderr);
            cgltf_free(data);
            return NULL;
        }
    }

    return data;
}

/* Consistently enumerates triangle primitives across all mesh-bearing nodes (with world
 * transforms) or, for minimal node-less .glb files, across all meshes (with identity).
 * If out_entries != NULL, populates up to out_cap entries. Returns total triangle primitive count. */
static size_t glb_flatten_primitives(
    const cgltf_data *data,
    AwareGlbPrimEntry *out_entries,
    size_t out_cap
) {
    if (data == NULL) {
        return 0u;
    }

    bool has_mesh_nodes = false;
    for (cgltf_size n = 0u; n < data->nodes_count; ++n) {
        if (data->nodes[n].mesh != NULL) {
            has_mesh_nodes = true;
            break;
        }
    }

    size_t count = 0u;
    if (has_mesh_nodes) {
        for (cgltf_size n = 0u; n < data->nodes_count; ++n) {
            const cgltf_node *node = &data->nodes[n];
            if (node->mesh == NULL) {
                continue;
            }
            const cgltf_mesh *mesh = node->mesh;
            for (cgltf_size p = 0u; p < mesh->primitives_count; ++p) {
                const cgltf_primitive *prim = &mesh->primitives[p];
                if (prim->type != cgltf_primitive_type_triangles) {
                    continue;
                }
                if (out_entries != NULL && count < out_cap) {
                    out_entries[count].prim = prim;
                    cgltf_node_transform_world(node, out_entries[count].world_mat);
                }
                count += 1u;
            }
        }
    } else {
        for (cgltf_size m = 0u; m < data->meshes_count; ++m) {
            const cgltf_mesh *mesh = &data->meshes[m];
            for (cgltf_size p = 0u; p < mesh->primitives_count; ++p) {
                const cgltf_primitive *prim = &mesh->primitives[p];
                if (prim->type != cgltf_primitive_type_triangles) {
                    continue;
                }
                if (out_entries != NULL && count < out_cap) {
                    out_entries[count].prim = prim;
                    glb_mat4_identity(out_entries[count].world_mat);
                }
                count += 1u;
            }
        }
    }

    return count;
}

static size_t glb_resolve_primitive(
    const cgltf_data *data,
    int64_t target_index,
    const cgltf_primitive **out_prim,
    float out_world_mat[16]
) {
    if (out_prim != NULL) {
        *out_prim = NULL;
    }
    if (out_world_mat != NULL) {
        glb_mat4_identity(out_world_mat);
    }
    if (data == NULL) {
        return 0u;
    }

    bool has_mesh_nodes = false;
    for (cgltf_size n = 0u; n < data->nodes_count; ++n) {
        if (data->nodes[n].mesh != NULL) {
            has_mesh_nodes = true;
            break;
        }
    }

    size_t count = 0u;
    if (has_mesh_nodes) {
        for (cgltf_size n = 0u; n < data->nodes_count; ++n) {
            const cgltf_node *node = &data->nodes[n];
            if (node->mesh == NULL) {
                continue;
            }
            const cgltf_mesh *mesh = node->mesh;
            for (cgltf_size p = 0u; p < mesh->primitives_count; ++p) {
                const cgltf_primitive *prim = &mesh->primitives[p];
                if (prim->type != cgltf_primitive_type_triangles) {
                    continue;
                }
                if (target_index >= 0 && (size_t)target_index == count) {
                    if (out_prim != NULL) {
                        *out_prim = prim;
                    }
                    if (out_world_mat != NULL) {
                        cgltf_node_transform_world(node, out_world_mat);
                    }
                }
                count += 1u;
            }
        }
    } else {
        for (cgltf_size m = 0u; m < data->meshes_count; ++m) {
            const cgltf_mesh *mesh = &data->meshes[m];
            for (cgltf_size p = 0u; p < mesh->primitives_count; ++p) {
                const cgltf_primitive *prim = &mesh->primitives[p];
                if (prim->type != cgltf_primitive_type_triangles) {
                    continue;
                }
                if (target_index >= 0 && (size_t)target_index == count) {
                    if (out_prim != NULL) {
                        *out_prim = prim;
                    }
                    if (out_world_mat != NULL) {
                        glb_mat4_identity(out_world_mat);
                    }
                }
                count += 1u;
            }
        }
    }

    return count;
}

static int64_t glb_upload_primitive_mesh(
    const char *cpath,
    int64_t prim_index,
    const cgltf_primitive *prim,
    const float world_mat[16]
) {
    const cgltf_accessor *pos_acc = NULL;
    const cgltf_accessor *nrm_acc = NULL;
    const cgltf_accessor *col_acc = NULL;
    const cgltf_accessor *uv_acc = NULL;

    for (cgltf_size i = 0u; i < prim->attributes_count; ++i) {
        const cgltf_attribute *attr = &prim->attributes[i];
        if (attr->type == cgltf_attribute_type_position && pos_acc == NULL) {
            pos_acc = attr->data;
        } else if (attr->type == cgltf_attribute_type_normal && nrm_acc == NULL) {
            nrm_acc = attr->data;
        } else if (attr->type == cgltf_attribute_type_color && attr->index == 0 && col_acc == NULL) {
            col_acc = attr->data;
        } else if (attr->type == cgltf_attribute_type_texcoord && attr->index == 0 && uv_acc == NULL) {
            uv_acc = attr->data;
        }
    }

    if (pos_acc == NULL || pos_acc->count == 0u) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): '%s' primitive %lld is missing POSITION attribute\n",
            __FILE__,
            __LINE__,
            cpath,
            (long long)prim_index
        );
        fflush(stderr);
        return -1;
    }

    if (nrm_acc == NULL || col_acc == NULL || uv_acc == NULL) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): warning: '%s' primitive %lld missing optional attribute(s) [%s%s%s]; using defaults\n",
            __FILE__,
            __LINE__,
            cpath,
            (long long)prim_index,
            (nrm_acc == NULL) ? "NORMAL " : "",
            (col_acc == NULL) ? "COLOR_0 " : "",
            (uv_acc == NULL) ? "TEXCOORD_0" : ""
        );
        fflush(stderr);
    }

    float base_rgb[3] = { 1.0f, 1.0f, 1.0f };
    if (prim->material != NULL && prim->material->has_pbr_metallic_roughness) {
        base_rgb[0] = glb_clamp01(prim->material->pbr_metallic_roughness.base_color_factor[0]);
        base_rgb[1] = glb_clamp01(prim->material->pbr_metallic_roughness.base_color_factor[1]);
        base_rgb[2] = glb_clamp01(prim->material->pbr_metallic_roughness.base_color_factor[2]);
    }

    float nmat[9];
    float det = glb_compute_normal_mat3(world_mat, nmat);
    bool flip_winding = (det < 0.0f);

    cgltf_size vcount = pos_acc->count;
    size_t vert_floats = (size_t)vcount * (size_t)AWARE_GLB_VERTEX_STRIDE;
    double *verts = (double *)malloc(vert_floats * sizeof(double));
    if (verts == NULL) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): out of memory allocating %zu vertices for '%s'\n",
            __FILE__,
            __LINE__,
            (size_t)vcount,
            cpath
        );
        fflush(stderr);
        return -1;
    }

    for (cgltf_size i = 0u; i < vcount; ++i) {
        float p[3] = { 0.0f, 0.0f, 0.0f };
        float n[3] = { 0.0f, 1.0f, 0.0f };
        float c[4] = { 1.0f, 1.0f, 1.0f, 1.0f };
        float uv[2] = { 0.0f, 0.0f };

        cgltf_accessor_read_float(pos_acc, i, p, 3u);
        if (nrm_acc != NULL && i < nrm_acc->count) {
            cgltf_accessor_read_float(nrm_acc, i, n, 3u);
        }
        if (col_acc != NULL && i < col_acc->count) {
            cgltf_size col_comps = cgltf_num_components(col_acc->type);
            if (col_comps >= 4u) {
                cgltf_accessor_read_float(col_acc, i, c, 4u);
            } else if (col_comps == 3u) {
                cgltf_accessor_read_float(col_acc, i, c, 3u);
            }
        }
        if (uv_acc != NULL && i < uv_acc->count) {
            cgltf_accessor_read_float(uv_acc, i, uv, 2u);
        }

        /* Apply node world transform to position and inverse-transpose to normal. */
        float wp0 = world_mat[0] * p[0] + world_mat[4] * p[1] + world_mat[8]  * p[2] + world_mat[12];
        float wp1 = world_mat[1] * p[0] + world_mat[5] * p[1] + world_mat[9]  * p[2] + world_mat[13];
        float wp2 = world_mat[2] * p[0] + world_mat[6] * p[1] + world_mat[10] * p[2] + world_mat[14];

        float wn0 = nmat[0] * n[0] + nmat[3] * n[1] + nmat[6] * n[2];
        float wn1 = nmat[1] * n[0] + nmat[4] * n[1] + nmat[7] * n[2];
        float wn2 = nmat[2] * n[0] + nmat[5] * n[1] + nmat[8] * n[2];
        float nlen = sqrtf(wn0 * wn0 + wn1 * wn1 + wn2 * wn2);
        if (nlen > 1e-6f) {
            wn0 /= nlen;
            wn1 /= nlen;
            wn2 /= nlen;
        } else {
            wn0 = 0.0f;
            wn1 = 1.0f;
            wn2 = 0.0f;
        }

        double *dst = &verts[(size_t)i * (size_t)AWARE_GLB_VERTEX_STRIDE];
        dst[0] = (double)wp0;
        dst[1] = (double)wp1;
        dst[2] = (double)wp2;
        dst[3] = (double)wn0;
        dst[4] = (double)wn1;
        dst[5] = (double)wn2;
        dst[6] = (double)glb_clamp01(c[0] * base_rgb[0]);
        dst[7] = (double)glb_clamp01(c[1] * base_rgb[1]);
        dst[8] = (double)glb_clamp01(c[2] * base_rgb[2]);
        dst[9] = (double)uv[0];
        dst[10] = (double)uv[1];
    }

    cgltf_size icount = (prim->indices != NULL) ? prim->indices->count : vcount;
    if (icount == 0u || (icount % 3u) != 0u) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): '%s' primitive %lld invalid triangle index count %zu (must be positive multiple of 3)\n",
            __FILE__,
            __LINE__,
            cpath,
            (long long)prim_index,
            (size_t)icount
        );
        fflush(stderr);
        free(verts);
        return -1;
    }

    int64_t *indices = (int64_t *)malloc((size_t)icount * sizeof(int64_t));
    if (indices == NULL) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): out of memory allocating %zu indices for '%s'\n",
            __FILE__,
            __LINE__,
            (size_t)icount,
            cpath
        );
        fflush(stderr);
        free(verts);
        return -1;
    }

    if (prim->indices != NULL) {
        for (cgltf_size i = 0u; i < icount; ++i) {
            indices[i] = (int64_t)cgltf_accessor_read_index(prim->indices, i);
        }
    } else {
        for (cgltf_size i = 0u; i < icount; ++i) {
            indices[i] = (int64_t)i;
        }
    }

    if (flip_winding) {
        for (cgltf_size i = 0u; i + 2u < icount; i += 3u) {
            int64_t tmp = indices[i + 1u];
            indices[i + 1u] = indices[i + 2u];
            indices[i + 2u] = tmp;
        }
    }

    AwareConstSlice_Float vert_slice;
    vert_slice.ptr = verts;
    vert_slice.len = (int64_t)vert_floats;

    AwareConstSlice_Int idx_slice;
    idx_slice.ptr = indices;
    idx_slice.len = (int64_t)icount;

    int64_t handle = aware_gfx3d_mesh_create(vert_slice, idx_slice);
    free(indices);
    free(verts);
    return handle;
}

static int64_t glb_upload_image_texture(
    const char *cpath,
    int64_t prim_index,
    const cgltf_image *img
) {
    int width = 0;
    int height = 0;
    int channels = 0;
    unsigned char *decoded = NULL;

    /* Both OpenGL (glTexImage2D) and Vulkan (vkCmdCopyBufferToImage) map v=0 to row 0,
     * matching glTF 2.0's top-left (0, 0) texture coordinate origin without vertical flipping. */
    stbi_set_flip_vertically_on_load(0);

    if (img->buffer_view != NULL &&
        img->buffer_view->buffer != NULL &&
        img->buffer_view->buffer->data != NULL &&
        img->buffer_view->size > 0u) {
        const unsigned char *raw =
            (const unsigned char *)img->buffer_view->buffer->data + img->buffer_view->offset;
        decoded = stbi_load_from_memory(
            raw,
            (int)img->buffer_view->size,
            &width,
            &height,
            &channels,
            4
        );
    } else if (img->uri != NULL && img->uri[0] != '\0') {
        char uri_path[AWARE_GLB_PATH_BUF_SIZE];
        const char *slash = strrchr(cpath, '/');
        const char *bslash = strrchr(cpath, '\\');
        const char *sep = (bslash != NULL && (slash == NULL || bslash > slash)) ? bslash : slash;
        if (sep != NULL) {
            size_t dir_len = (size_t)(sep - cpath) + 1u;
            size_t uri_len = strlen(img->uri);
            if (dir_len + uri_len < sizeof(uri_path)) {
                memcpy(uri_path, cpath, dir_len);
                memcpy(uri_path + dir_len, img->uri, uri_len + 1u);
                decoded = stbi_load(uri_path, &width, &height, &channels, 4);
            }
        } else {
            decoded = stbi_load(img->uri, &width, &height, &channels, 4);
        }
    } else {
        return 0;
    }

    if (decoded == NULL || width <= 0 || height <= 0) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): failed to decode embedded baseColorTexture in '%s' primitive %lld (%s)\n",
            __FILE__,
            __LINE__,
            cpath,
            (long long)prim_index,
            (stbi_failure_reason() != NULL) ? stbi_failure_reason() : "unknown decode error"
        );
        fflush(stderr);
        if (decoded != NULL) {
            stbi_image_free(decoded);
        }
        return -1;
    }

    int64_t total_channels = (int64_t)width * (int64_t)height * 4;
    int64_t *rgba_i64 = (int64_t *)malloc((size_t)total_channels * sizeof(int64_t));
    if (rgba_i64 == NULL) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): out of memory converting %dx%d texture from '%s'\n",
            __FILE__,
            __LINE__,
            width,
            height,
            cpath
        );
        fflush(stderr);
        stbi_image_free(decoded);
        return -1;
    }

    for (int64_t i = 0; i < total_channels; ++i) {
        rgba_i64[i] = (int64_t)decoded[i];
    }

    AwareConstSlice_Int rgba_slice;
    rgba_slice.ptr = rgba_i64;
    rgba_slice.len = total_channels;

    int64_t handle = aware_gfx3d_texture_create(rgba_slice, (int64_t)width, (int64_t)height);
    free(rgba_i64);
    stbi_image_free(decoded);
    return handle;
}

static const cgltf_image *glb_primitive_base_color_image(const cgltf_primitive *prim) {
    if (prim == NULL ||
        prim->material == NULL ||
        !prim->material->has_pbr_metallic_roughness ||
        prim->material->pbr_metallic_roughness.base_color_texture.texture == NULL) {
        return NULL;
    }
    return prim->material->pbr_metallic_roughness.base_color_texture.texture->image;
}

/* === Path-Based GLB Asset Loader API (Backward-Compatible) === */

int64_t aware_gfx3d_glb_primitive_count(AwareString path) {
    char cpath[AWARE_GLB_PATH_BUF_SIZE];
    if (!glb_copy_path(path, cpath, sizeof(cpath))) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): gfx3d_glb_primitive_count received empty or overly long path\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return -1;
    }

    cgltf_data *data = glb_open_and_load(cpath, "gfx3d_glb_primitive_count", false);
    if (data == NULL) {
        return -1;
    }

    size_t total = glb_resolve_primitive(data, -1, NULL, NULL);
    cgltf_free(data);
    return (int64_t)total;
}

static int64_t glb_load_mesh_impl(AwareString path, int64_t prim_index, const char *fn_label) {
    char cpath[AWARE_GLB_PATH_BUF_SIZE];
    if (!glb_copy_path(path, cpath, sizeof(cpath))) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): %s received empty or overly long path\n",
            __FILE__,
            __LINE__,
            fn_label
        );
        fflush(stderr);
        return -1;
    }

    cgltf_data *data = glb_open_and_load(cpath, fn_label, true);
    if (data == NULL) {
        return -1;
    }

    const cgltf_primitive *prim = NULL;
    float world_mat[16];
    size_t total_prims = glb_resolve_primitive(data, prim_index, &prim, world_mat);
    if (total_prims == 0u) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): '%s' contains no triangle mesh primitives\n",
            __FILE__,
            __LINE__,
            cpath
        );
        fflush(stderr);
        cgltf_free(data);
        return -1;
    }
    if (prim == NULL) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): %s prim_index %lld out of range (valid: 0..%zu) for '%s'\n",
            __FILE__,
            __LINE__,
            fn_label,
            (long long)prim_index,
            total_prims,
            cpath
        );
        fflush(stderr);
        cgltf_free(data);
        return -1;
    }

    int64_t handle = glb_upload_primitive_mesh(cpath, prim_index, prim, world_mat);
    cgltf_free(data);
    return handle;
}

static int64_t glb_load_texture_impl(AwareString path, int64_t prim_index, const char *fn_label) {
    char cpath[AWARE_GLB_PATH_BUF_SIZE];
    if (!glb_copy_path(path, cpath, sizeof(cpath))) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): %s received empty or overly long path\n",
            __FILE__,
            __LINE__,
            fn_label
        );
        fflush(stderr);
        return -1;
    }

    cgltf_data *data = glb_open_and_load(cpath, fn_label, true);
    if (data == NULL) {
        return -1;
    }

    const cgltf_primitive *prim = NULL;
    size_t total_prims = glb_resolve_primitive(data, prim_index, &prim, NULL);
    if (total_prims == 0u || prim == NULL) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): %s prim_index %lld out of range (valid: 0..%zu) for '%s'\n",
            __FILE__,
            __LINE__,
            fn_label,
            (long long)prim_index,
            total_prims,
            cpath
        );
        fflush(stderr);
        cgltf_free(data);
        return -1;
    }

    const cgltf_image *img = glb_primitive_base_color_image(prim);
    if (img == NULL) {
        cgltf_free(data);
        return 0; /* No baseColorTexture -> bindable built-in 1x1 white fallback */
    }

    int64_t handle = glb_upload_image_texture(cpath, prim_index, img);
    cgltf_free(data);
    return handle;
}

int64_t aware_gfx3d_load_glb_mesh(AwareString path) {
    return glb_load_mesh_impl(path, 0, "gfx3d_load_glb_mesh");
}

int64_t aware_gfx3d_load_glb_texture(AwareString path) {
    return glb_load_texture_impl(path, 0, "gfx3d_load_glb_texture");
}

int64_t aware_gfx3d_load_glb_mesh_at(AwareString path, int64_t prim_index) {
    return glb_load_mesh_impl(path, prim_index, "gfx3d_load_glb_mesh_at");
}

int64_t aware_gfx3d_load_glb_texture_at(AwareString path, int64_t prim_index) {
    return glb_load_texture_impl(path, prim_index, "gfx3d_load_glb_texture_at");
}

/* === Cached GLB Document Handle API === */

static AwareGlbDocSlot *glb_get_doc_slot(int64_t doc, const char *fn_label) {
    if (doc < 0 || doc >= AWARE_GLB_MAX_DOCS || !g_glb_docs[doc].active) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): %s invalid or closed doc handle %lld\n",
            __FILE__,
            __LINE__,
            fn_label,
            (long long)doc
        );
        fflush(stderr);
        return NULL;
    }
    return &g_glb_docs[doc];
}

int64_t aware_gfx3d_glb_open(AwareString path) {
    char cpath[AWARE_GLB_PATH_BUF_SIZE];
    if (!glb_copy_path(path, cpath, sizeof(cpath))) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): gfx3d_glb_open received empty or overly long path\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return -1;
    }

    int slot_idx = -1;
    for (int i = 0; i < AWARE_GLB_MAX_DOCS; ++i) {
        if (!g_glb_docs[i].active) {
            slot_idx = i;
            break;
        }
    }
    if (slot_idx < 0) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): GLB document table full (max %d)\n",
            __FILE__,
            __LINE__,
            AWARE_GLB_MAX_DOCS
        );
        fflush(stderr);
        return -1;
    }

    cgltf_data *data = glb_open_and_load(cpath, "gfx3d_glb_open", true);
    if (data == NULL) {
        return -1;
    }

    size_t prim_count = glb_flatten_primitives(data, NULL, 0u);
    AwareGlbPrimEntry *prims = NULL;
    if (prim_count > 0u) {
        prims = (AwareGlbPrimEntry *)malloc(prim_count * sizeof(AwareGlbPrimEntry));
        if (prims == NULL) {
            fprintf(
                stderr,
                "aware gfx3d_glb (%s:%d): out of memory flattening %zu primitives for '%s'\n",
                __FILE__,
                __LINE__,
                prim_count,
                cpath
            );
            fflush(stderr);
            cgltf_free(data);
            return -1;
        }
        glb_flatten_primitives(data, prims, prim_count);
    }

    size_t image_count = (size_t)data->images_count;
    int64_t *image_tex_handles = NULL;
    if (image_count > 0u) {
        image_tex_handles = (int64_t *)malloc(image_count * sizeof(int64_t));
        if (image_tex_handles == NULL) {
            fprintf(
                stderr,
                "aware gfx3d_glb (%s:%d): out of memory allocating texture cache (%zu images) for '%s'\n",
                __FILE__,
                __LINE__,
                image_count,
                cpath
            );
            fflush(stderr);
            free(prims);
            cgltf_free(data);
            return -1;
        }
        for (size_t i = 0u; i < image_count; ++i) {
            image_tex_handles[i] = AWARE_GLB_TEX_UNCACHED;
        }
    }

    AwareGlbDocSlot *slot = &g_glb_docs[slot_idx];
    memset(slot, 0, sizeof(*slot));
    slot->active = true;
    memcpy(slot->path, cpath, strlen(cpath) + 1u);
    slot->data = data;
    slot->prims = prims;
    slot->prim_count = prim_count;
    slot->image_tex_handles = image_tex_handles;
    slot->image_count = image_count;
    return (int64_t)slot_idx;
}

void aware_gfx3d_glb_close(int64_t doc) {
    AwareGlbDocSlot *slot = glb_get_doc_slot(doc, "gfx3d_glb_close");
    if (slot == NULL) {
        return;
    }
    /* Does NOT destroy uploaded GPU mesh/texture handles — caller owns those handles. */
    free(slot->image_tex_handles);
    free(slot->prims);
    if (slot->data != NULL) {
        cgltf_free(slot->data);
    }
    memset(slot, 0, sizeof(*slot));
}

int64_t aware_gfx3d_glb_doc_primitive_count(int64_t doc) {
    AwareGlbDocSlot *slot = glb_get_doc_slot(doc, "gfx3d_glb_doc_primitive_count");
    if (slot == NULL) {
        return -1;
    }
    return (int64_t)slot->prim_count;
}

int64_t aware_gfx3d_glb_doc_load_mesh(int64_t doc, int64_t prim_index) {
    AwareGlbDocSlot *slot = glb_get_doc_slot(doc, "gfx3d_glb_doc_load_mesh");
    if (slot == NULL) {
        return -1;
    }
    if (prim_index < 0 || (size_t)prim_index >= slot->prim_count) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): gfx3d_glb_doc_load_mesh prim_index %lld out of range (valid: 0..%zu) for '%s'\n",
            __FILE__,
            __LINE__,
            (long long)prim_index,
            slot->prim_count,
            slot->path
        );
        fflush(stderr);
        return -1;
    }

    const AwareGlbPrimEntry *entry = &slot->prims[(size_t)prim_index];
    return glb_upload_primitive_mesh(slot->path, prim_index, entry->prim, entry->world_mat);
}

int64_t aware_gfx3d_glb_doc_load_texture(int64_t doc, int64_t prim_index) {
    AwareGlbDocSlot *slot = glb_get_doc_slot(doc, "gfx3d_glb_doc_load_texture");
    if (slot == NULL) {
        return -1;
    }
    if (prim_index < 0 || (size_t)prim_index >= slot->prim_count) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): gfx3d_glb_doc_load_texture prim_index %lld out of range (valid: 0..%zu) for '%s'\n",
            __FILE__,
            __LINE__,
            (long long)prim_index,
            slot->prim_count,
            slot->path
        );
        fflush(stderr);
        return -1;
    }

    const cgltf_primitive *prim = slot->prims[(size_t)prim_index].prim;
    const cgltf_image *img = glb_primitive_base_color_image(prim);
    if (img == NULL) {
        return 0; /* Untextured -> built-in 1x1 white fallback */
    }

    bool has_cache_idx = false;
    size_t img_idx = 0u;
    if (slot->data != NULL &&
        slot->data->images != NULL &&
        slot->image_tex_handles != NULL &&
        img >= slot->data->images &&
        img < slot->data->images + slot->image_count) {
        img_idx = (size_t)(img - slot->data->images);
        has_cache_idx = true;
        if (slot->image_tex_handles[img_idx] >= 0) {
            return slot->image_tex_handles[img_idx];
        }
    }

    int64_t handle = glb_upload_image_texture(slot->path, prim_index, img);
    if (has_cache_idx && handle >= 0) {
        slot->image_tex_handles[img_idx] = handle;
    }
    return handle;
}
