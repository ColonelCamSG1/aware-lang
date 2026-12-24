/* Aware Official 3D Graphics GLB Asset Loader Implementation (Zone 1)
 *
 * Loads binary glTF 2.0 (.glb) mesh geometry into the canonical 11-float
 * interleaved layout (px, py, pz, nx, ny, nz, r, g, b, u, v) and decodes
 * embedded baseColorTexture PNG/JPEG images to RGBA via vendored single-header
 * cgltf.h (MIT) and stb_image.h (Public Domain / MIT).
 *
 * Uploads directly through aware_gfx3d_mesh_create / aware_gfx3d_texture_create
 * so OpenGL 4.6 Core and Vulkan 1.4 render loaded .glb assets identically.
 */
#include "gfx3d_glb_loader.h"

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

static cgltf_data *glb_open_and_load(const char *cpath, const char *fn_label) {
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

    return data;
}

static const cgltf_primitive *glb_first_primitive(const cgltf_data *data) {
    if (data == NULL || data->meshes_count == 0u || data->meshes == NULL) {
        return NULL;
    }
    for (cgltf_size m = 0u; m < data->meshes_count; ++m) {
        if (data->meshes[m].primitives_count > 0u && data->meshes[m].primitives != NULL) {
            return &data->meshes[m].primitives[0];
        }
    }
    return NULL;
}

int64_t aware_gfx3d_load_glb_mesh(AwareString path) {
    char cpath[AWARE_GLB_PATH_BUF_SIZE];
    if (!glb_copy_path(path, cpath, sizeof(cpath))) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): gfx3d_load_glb_mesh received empty or overly long path\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return -1;
    }

    cgltf_data *data = glb_open_and_load(cpath, "gfx3d_load_glb_mesh");
    if (data == NULL) {
        return -1;
    }

    const cgltf_primitive *prim = glb_first_primitive(data);
    if (prim == NULL) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): '%s' contains no mesh primitives\n",
            __FILE__,
            __LINE__,
            cpath
        );
        fflush(stderr);
        cgltf_free(data);
        return -1;
    }
    if (prim->type != cgltf_primitive_type_triangles) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): '%s' first primitive is not a triangle list (type=%d)\n",
            __FILE__,
            __LINE__,
            cpath,
            (int)prim->type
        );
        fflush(stderr);
        cgltf_free(data);
        return -1;
    }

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
            "aware gfx3d_glb (%s:%d): '%s' mesh primitive is missing POSITION attribute\n",
            __FILE__,
            __LINE__,
            cpath
        );
        fflush(stderr);
        cgltf_free(data);
        return -1;
    }

    if (nrm_acc == NULL || col_acc == NULL || uv_acc == NULL) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): warning: '%s' missing optional attribute(s) [%s%s%s]; using defaults\n",
            __FILE__,
            __LINE__,
            cpath,
            (nrm_acc == NULL) ? "NORMAL " : "",
            (col_acc == NULL) ? "COLOR_0 " : "",
            (uv_acc == NULL) ? "TEXCOORD_0" : ""
        );
        fflush(stderr);
    }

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
        cgltf_free(data);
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

        double *dst = &verts[(size_t)i * (size_t)AWARE_GLB_VERTEX_STRIDE];
        dst[0] = (double)p[0];
        dst[1] = (double)p[1];
        dst[2] = (double)p[2];
        dst[3] = (double)n[0];
        dst[4] = (double)n[1];
        dst[5] = (double)n[2];
        dst[6] = (double)c[0];
        dst[7] = (double)c[1];
        dst[8] = (double)c[2];
        dst[9] = (double)uv[0];
        dst[10] = (double)uv[1];
    }

    cgltf_size icount = (prim->indices != NULL) ? prim->indices->count : vcount;
    if (icount == 0u || (icount % 3u) != 0u) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): '%s' invalid triangle index count %zu (must be positive multiple of 3)\n",
            __FILE__,
            __LINE__,
            cpath,
            (size_t)icount
        );
        fflush(stderr);
        free(verts);
        cgltf_free(data);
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
        cgltf_free(data);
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

    AwareConstSlice_Float vert_slice;
    vert_slice.ptr = verts;
    vert_slice.len = (int64_t)vert_floats;

    AwareConstSlice_Int idx_slice;
    idx_slice.ptr = indices;
    idx_slice.len = (int64_t)icount;

    int64_t handle = aware_gfx3d_mesh_create(vert_slice, idx_slice);
    free(indices);
    free(verts);
    cgltf_free(data);
    return handle;
}

int64_t aware_gfx3d_load_glb_texture(AwareString path) {
    char cpath[AWARE_GLB_PATH_BUF_SIZE];
    if (!glb_copy_path(path, cpath, sizeof(cpath))) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): gfx3d_load_glb_texture received empty or overly long path\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return -1;
    }

    cgltf_data *data = glb_open_and_load(cpath, "gfx3d_load_glb_texture");
    if (data == NULL) {
        return -1;
    }

    const cgltf_primitive *prim = glb_first_primitive(data);
    if (prim == NULL ||
        prim->material == NULL ||
        !prim->material->has_pbr_metallic_roughness ||
        prim->material->pbr_metallic_roughness.base_color_texture.texture == NULL ||
        prim->material->pbr_metallic_roughness.base_color_texture.texture->image == NULL) {
        cgltf_free(data);
        return 0; /* No baseColorTexture -> bindable built-in 1x1 white fallback */
    }

    const cgltf_image *img = prim->material->pbr_metallic_roughness.base_color_texture.texture->image;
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
        cgltf_free(data);
        return 0;
    }

    if (decoded == NULL || width <= 0 || height <= 0) {
        fprintf(
            stderr,
            "aware gfx3d_glb (%s:%d): failed to decode embedded baseColorTexture in '%s' (%s)\n",
            __FILE__,
            __LINE__,
            cpath,
            (stbi_failure_reason() != NULL) ? stbi_failure_reason() : "unknown decode error"
        );
        fflush(stderr);
        if (decoded != NULL) {
            stbi_image_free(decoded);
        }
        cgltf_free(data);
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
        cgltf_free(data);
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
    cgltf_free(data);
    return handle;
}
