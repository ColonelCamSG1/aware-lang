/* Aware Official 3D Graphics OS Bridge Implementation (Zone 1 — Vulkan 1.4 Backend)
 *
 * Implements the exact same `os_bridge/gfx3d.aware` contract as `gfx3d_gl_bridge.c`
 * using:
 *   - SDL3 windowing (`SDL_WINDOW_VULKAN`, `SDL_Vulkan_CreateSurface`) with automatic
 *     `VK_EXT_headless_surface` fallback for headless software testing (e.g. lavapipe)
 *   - Vulkan 1.4 (`VK_API_VERSION_1_4`) instance, physical/logical device, graphics +
 *     present queues, swapchain, hardware depth buffer (`D32_SFLOAT` with fallback),
 *     render pass, framebuffers, graphics pipeline, and 2-frames-in-flight sync
 *   - Embedded precompiled SPIR-V bytecode matching the OpenGL GLSL 4.60 vertex/fragment
 *     shaders (MVP transform, directional diffuse + ambient lighting, per-vertex RGB color)
 *     with 128-byte push constants (zero runtime shader-compiler dependency)
 *   - Fixed 512-slot mesh table (vertex + index buffers) with loud file:line diagnostics
 *     and clean swapchain resize + deterministic `vkDeviceWaitIdle` teardown
 */
#include "gfx3d_vk_bridge.h"

#include <SDL3/SDL.h>
#include <SDL3/SDL_vulkan.h>
#include <vulkan/vulkan.h>

#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef AWARE_PI
#define AWARE_PI 3.14159265358979323846
#endif

#ifndef VK_API_VERSION_1_4
#define VK_API_VERSION_1_4 VK_MAKE_API_VERSION(0, 1, 4, 0)
#endif

#define AWARE_GFX3D_MAX_MESHES 512
#define AWARE_GFX3D_MAX_TEXTURES 256
#define AWARE_GFX3D_MAX_TEXTURE_DIM 8192
#define AWARE_GFX3D_MAX_POINT_LIGHTS 8
#define AWARE_GFX3D_SHADOW_MAP_SIZE 2048
#define AWARE_GFX3D_VERTEX_STRIDE 11 /* px, py, pz, nx, ny, nz, r, g, b, u, v */
#define AWARE_VK_MAX_FRAMES_IN_FLIGHT 2
#define AWARE_VK_MAX_SWAP_IMAGES 16

/* 128-byte push constant layout (guaranteed minimum across all Vulkan devices). */
typedef struct {
    float mvp[16];   /* offset 0..64:   mat4 u_mvp */
    float model[16]; /* offset 64..128: mat4 u_model */
} AwareVkPushConstants;

/* std140 UBO layout bound at set = 1, binding = 0 (384 bytes). */
typedef struct {
    float dir_dir[4];                                          /* offset 0..16 */
    float dir_color[4];                                        /* offset 16..32 */
    float ambient_color[4];                                    /* offset 32..48 */
    float pt_pos_radius[AWARE_GFX3D_MAX_POINT_LIGHTS][4];      /* offset 48..176 */
    float pt_color_intensity[AWARE_GFX3D_MAX_POINT_LIGHTS][4]; /* offset 176..304 */
    float light_vp[16];                                        /* offset 304..368 */
    float shadow_params[4];                                    /* offset 368..384: enabled, bias, texel_size, 0 */
} AwareVkLightUbo;

typedef struct {
    VkBuffer vbuf;
    VkBuffer ibuf;
    uint32_t index_count;
    VkDescriptorSet tex_desc_set;
    bool cast_shadow;
    float model[16];
    float mvp[16];
} AwareVkDrawCmd;

typedef enum {
    AWARE_VK_RETIRE_MESH = 1,
    AWARE_VK_RETIRE_TEXTURE = 2,
    AWARE_VK_RETIRE_STAGING = 3
} AwareVkRetireKind;

typedef struct {
    AwareVkRetireKind kind;
    uint64_t retire_epoch;
    VkBuffer vbuf;
    VkDeviceMemory vmem;
    VkBuffer ibuf;
    VkDeviceMemory imem;
    VkImage image;
    VkDeviceMemory tex_mem;
    VkImageView view;
    VkDescriptorSet desc_set;
    VkCommandBuffer upload_cmd;
} AwareVkRetiredResource;

typedef struct {
    VkBuffer stage_buf;
    VkDeviceMemory stage_mem;
    VkImage image;
    uint32_t width;
    uint32_t height;
} AwareVkPendingUpload;

typedef struct {
    bool active;
    VkBuffer vbuf;
    VkDeviceMemory vmem;
    VkBuffer ibuf;
    VkDeviceMemory imem;
    uint32_t index_count;
} AwareVkMeshSlot;

typedef struct {
    bool active;
    VkImage image;
    VkDeviceMemory memory;
    VkImageView view;
    VkDescriptorSet desc_set;
    uint32_t width;
    uint32_t height;
} AwareVkTextureSlot;

/* Precompiled SPIR-V 1.3 bytecode (matches GLSL 4.60 Core vertex + fragment shaders with UVs, sampler2D, and 8 point lights). */
static const uint32_t k_aware_vk_shadow_vert_spv[146] = {
    0x07230203u, 0x00010300u, 0x00000000u, 0x0000001au, 0x00000000u, 0x00020011u,
    0x00000001u, 0x0006000bu, 0x00000001u, 0x4c534c47u, 0x6474732eu, 0x3035342eu,
    0x00000000u, 0x0003000eu, 0x00000000u, 0x00000001u, 0x0007000fu, 0x00000000u,
    0x00000002u, 0x6e69616du, 0x00000000u, 0x00000003u, 0x00000004u, 0x00040047u,
    0x00000003u, 0x0000001eu, 0x00000000u, 0x00040047u, 0x00000004u, 0x0000000bu,
    0x00000000u, 0x00030047u, 0x0000000du, 0x00000002u, 0x00040048u, 0x0000000du,
    0x00000000u, 0x00000005u, 0x00050048u, 0x0000000du, 0x00000000u, 0x00000023u,
    0x00000000u, 0x00050048u, 0x0000000du, 0x00000000u, 0x00000007u, 0x00000010u,
    0x00020013u, 0x00000006u, 0x00030021u, 0x00000007u, 0x00000006u, 0x00030016u,
    0x00000008u, 0x00000020u, 0x00040017u, 0x00000009u, 0x00000008u, 0x00000003u,
    0x00040017u, 0x0000000au, 0x00000008u, 0x00000004u, 0x00040018u, 0x0000000bu,
    0x0000000au, 0x00000004u, 0x00040015u, 0x0000000cu, 0x00000020u, 0x00000001u,
    0x0003001eu, 0x0000000du, 0x0000000bu, 0x00040020u, 0x0000000eu, 0x00000001u,
    0x00000009u, 0x00040020u, 0x0000000fu, 0x00000003u, 0x0000000au, 0x00040020u,
    0x00000010u, 0x00000009u, 0x0000000du, 0x00040020u, 0x00000011u, 0x00000009u,
    0x0000000bu, 0x0004002bu, 0x00000008u, 0x00000012u, 0x3f800000u, 0x0004002bu,
    0x0000000cu, 0x00000013u, 0x00000000u, 0x0004003bu, 0x0000000eu, 0x00000003u,
    0x00000001u, 0x0004003bu, 0x0000000fu, 0x00000004u, 0x00000003u, 0x0004003bu,
    0x00000010u, 0x00000005u, 0x00000009u, 0x00050036u, 0x00000006u, 0x00000002u,
    0x00000000u, 0x00000007u, 0x000200f8u, 0x00000014u, 0x0004003du, 0x00000009u,
    0x00000015u, 0x00000003u, 0x00050050u, 0x0000000au, 0x00000016u, 0x00000015u,
    0x00000012u, 0x00050041u, 0x00000011u, 0x00000017u, 0x00000005u, 0x00000013u,
    0x0004003du, 0x0000000bu, 0x00000018u, 0x00000017u, 0x00050091u, 0x0000000au,
    0x00000019u, 0x00000018u, 0x00000016u, 0x0003003eu, 0x00000004u, 0x00000019u,
    0x000100fdu, 0x00010038u
};

static const uint32_t k_aware_vk_vert_spv[440] = {
    0x07230203u, 0x00010300u, 0x00000000u, 0x0000003eu, 0x00000000u, 0x00020011u,
    0x00000001u, 0x0006000bu, 0x00000001u, 0x4c534c47u, 0x6474732eu, 0x3035342eu,
    0x00000000u, 0x0003000eu, 0x00000000u, 0x00000001u, 0x000f000fu, 0x00000000u,
    0x00000002u, 0x6e69616du, 0x00000000u, 0x00000003u, 0x00000004u, 0x00000005u,
    0x00000006u, 0x00000007u, 0x00000008u, 0x00000009u, 0x0000000au, 0x0000000bu,
    0x0000000cu, 0x00040047u, 0x00000003u, 0x0000001eu, 0x00000000u, 0x00040047u,
    0x00000004u, 0x0000001eu, 0x00000001u, 0x00040047u, 0x00000005u, 0x0000001eu,
    0x00000002u, 0x00040047u, 0x00000006u, 0x0000001eu, 0x00000003u, 0x00040047u,
    0x00000007u, 0x0000000bu, 0x00000000u, 0x00040047u, 0x00000008u, 0x0000001eu,
    0x00000000u, 0x00040047u, 0x00000009u, 0x0000001eu, 0x00000001u, 0x00040047u,
    0x0000000au, 0x0000001eu, 0x00000002u, 0x00040047u, 0x0000000bu, 0x0000001eu,
    0x00000003u, 0x00040047u, 0x0000000cu, 0x0000001eu, 0x00000004u, 0x00030047u,
    0x0000001au, 0x00000002u, 0x00040048u, 0x0000001au, 0x00000000u, 0x00000005u,
    0x00050048u, 0x0000001au, 0x00000000u, 0x00000023u, 0x00000000u, 0x00050048u,
    0x0000001au, 0x00000000u, 0x00000007u, 0x00000010u, 0x00040048u, 0x0000001au,
    0x00000001u, 0x00000005u, 0x00050048u, 0x0000001au, 0x00000001u, 0x00000023u,
    0x00000040u, 0x00050048u, 0x0000001au, 0x00000001u, 0x00000007u, 0x00000010u,
    0x00040047u, 0x0000000eu, 0x00000022u, 0x00000001u, 0x00040047u, 0x0000000eu,
    0x00000021u, 0x00000000u, 0x00040047u, 0x00000019u, 0x00000006u, 0x00000010u,
    0x00030047u, 0x0000001bu, 0x00000002u, 0x00050048u, 0x0000001bu, 0x00000000u,
    0x00000023u, 0x00000000u, 0x00050048u, 0x0000001bu, 0x00000001u, 0x00000023u,
    0x00000010u, 0x00050048u, 0x0000001bu, 0x00000002u, 0x00000023u, 0x00000020u,
    0x00050048u, 0x0000001bu, 0x00000003u, 0x00000023u, 0x00000030u, 0x00050048u,
    0x0000001bu, 0x00000004u, 0x00000023u, 0x000000b0u, 0x00040048u, 0x0000001bu,
    0x00000005u, 0x00000005u, 0x00050048u, 0x0000001bu, 0x00000005u, 0x00000023u,
    0x00000130u, 0x00050048u, 0x0000001bu, 0x00000005u, 0x00000007u, 0x00000010u,
    0x00050048u, 0x0000001bu, 0x00000006u, 0x00000023u, 0x00000170u, 0x00020013u,
    0x0000000fu, 0x00030021u, 0x00000010u, 0x0000000fu, 0x00030016u, 0x00000011u,
    0x00000020u, 0x00040017u, 0x00000012u, 0x00000011u, 0x00000002u, 0x00040017u,
    0x00000013u, 0x00000011u, 0x00000003u, 0x00040017u, 0x00000014u, 0x00000011u,
    0x00000004u, 0x00040018u, 0x00000015u, 0x00000014u, 0x00000004u, 0x00040015u,
    0x00000016u, 0x00000020u, 0x00000000u, 0x00040015u, 0x00000017u, 0x00000020u,
    0x00000001u, 0x0004002bu, 0x00000016u, 0x00000018u, 0x00000008u, 0x0004001cu,
    0x00000019u, 0x00000014u, 0x00000018u, 0x0004001eu, 0x0000001au, 0x00000015u,
    0x00000015u, 0x0009001eu, 0x0000001bu, 0x00000014u, 0x00000014u, 0x00000014u,
    0x00000019u, 0x00000019u, 0x00000015u, 0x00000014u, 0x00040020u, 0x0000001cu,
    0x00000001u, 0x00000012u, 0x00040020u, 0x0000001du, 0x00000001u, 0x00000013u,
    0x00040020u, 0x0000001eu, 0x00000003u, 0x00000012u, 0x00040020u, 0x0000001fu,
    0x00000003u, 0x00000013u, 0x00040020u, 0x00000020u, 0x00000003u, 0x00000014u,
    0x00040020u, 0x00000021u, 0x00000009u, 0x0000001au, 0x00040020u, 0x00000022u,
    0x00000009u, 0x00000015u, 0x00040020u, 0x00000023u, 0x00000002u, 0x0000001bu,
    0x00040020u, 0x00000024u, 0x00000002u, 0x00000015u, 0x0004002bu, 0x00000011u,
    0x00000025u, 0x00000000u, 0x0004002bu, 0x00000011u, 0x00000026u, 0x3f800000u,
    0x0004002bu, 0x00000017u, 0x00000027u, 0x00000000u, 0x0004002bu, 0x00000017u,
    0x00000028u, 0x00000001u, 0x0004002bu, 0x00000017u, 0x00000029u, 0x00000005u,
    0x0004003bu, 0x0000001du, 0x00000003u, 0x00000001u, 0x0004003bu, 0x0000001du,
    0x00000004u, 0x00000001u, 0x0004003bu, 0x0000001du, 0x00000005u, 0x00000001u,
    0x0004003bu, 0x0000001cu, 0x00000006u, 0x00000001u, 0x0004003bu, 0x00000020u,
    0x00000007u, 0x00000003u, 0x0004003bu, 0x0000001fu, 0x00000008u, 0x00000003u,
    0x0004003bu, 0x0000001fu, 0x00000009u, 0x00000003u, 0x0004003bu, 0x0000001eu,
    0x0000000au, 0x00000003u, 0x0004003bu, 0x0000001fu, 0x0000000bu, 0x00000003u,
    0x0004003bu, 0x00000020u, 0x0000000cu, 0x00000003u, 0x0004003bu, 0x00000021u,
    0x0000000du, 0x00000009u, 0x0004003bu, 0x00000023u, 0x0000000eu, 0x00000002u,
    0x00050036u, 0x0000000fu, 0x00000002u, 0x00000000u, 0x00000010u, 0x000200f8u,
    0x0000002au, 0x0004003du, 0x00000013u, 0x0000002bu, 0x00000003u, 0x00050050u,
    0x00000014u, 0x0000002cu, 0x0000002bu, 0x00000026u, 0x00050041u, 0x00000022u,
    0x0000002du, 0x0000000du, 0x00000027u, 0x0004003du, 0x00000015u, 0x0000002eu,
    0x0000002du, 0x00050091u, 0x00000014u, 0x0000002fu, 0x0000002eu, 0x0000002cu,
    0x0003003eu, 0x00000007u, 0x0000002fu, 0x00050041u, 0x00000022u, 0x00000030u,
    0x0000000du, 0x00000028u, 0x0004003du, 0x00000015u, 0x00000031u, 0x00000030u,
    0x00050091u, 0x00000014u, 0x00000032u, 0x00000031u, 0x0000002cu, 0x0008004fu,
    0x00000013u, 0x00000033u, 0x00000032u, 0x00000032u, 0x00000000u, 0x00000001u,
    0x00000002u, 0x0003003eu, 0x0000000bu, 0x00000033u, 0x00050041u, 0x00000024u,
    0x00000034u, 0x0000000eu, 0x00000029u, 0x0004003du, 0x00000015u, 0x00000035u,
    0x00000034u, 0x00050091u, 0x00000014u, 0x00000036u, 0x00000035u, 0x00000032u,
    0x0003003eu, 0x0000000cu, 0x00000036u, 0x0004003du, 0x00000013u, 0x00000037u,
    0x00000004u, 0x00050050u, 0x00000014u, 0x00000038u, 0x00000037u, 0x00000025u,
    0x00050091u, 0x00000014u, 0x00000039u, 0x00000031u, 0x00000038u, 0x0008004fu,
    0x00000013u, 0x0000003au, 0x00000039u, 0x00000039u, 0x00000000u, 0x00000001u,
    0x00000002u, 0x0006000cu, 0x00000013u, 0x0000003bu, 0x00000001u, 0x00000045u,
    0x0000003au, 0x0003003eu, 0x00000008u, 0x0000003bu, 0x0004003du, 0x00000013u,
    0x0000003cu, 0x00000005u, 0x0003003eu, 0x00000009u, 0x0000003cu, 0x0004003du,
    0x00000012u, 0x0000003du, 0x00000006u, 0x0003003eu, 0x0000000au, 0x0000003du,
    0x000100fdu, 0x00010038u
};

static const uint32_t k_aware_vk_frag_spv[1261] = {
    0x07230203u, 0x00010300u, 0x00000000u, 0x000000dcu, 0x00000000u, 0x00020011u,
    0x00000001u, 0x0006000bu, 0x00000001u, 0x4c534c47u, 0x6474732eu, 0x3035342eu,
    0x00000000u, 0x0003000eu, 0x00000000u, 0x00000001u, 0x000b000fu, 0x00000004u,
    0x00000002u, 0x6e69616du, 0x00000000u, 0x00000005u, 0x00000006u, 0x00000007u,
    0x00000008u, 0x00000009u, 0x0000000au, 0x00030010u, 0x00000002u, 0x00000007u,
    0x00040047u, 0x00000005u, 0x0000001eu, 0x00000000u, 0x00040047u, 0x00000006u,
    0x0000001eu, 0x00000001u, 0x00040047u, 0x00000007u, 0x0000001eu, 0x00000002u,
    0x00040047u, 0x00000008u, 0x0000001eu, 0x00000003u, 0x00040047u, 0x00000009u,
    0x0000001eu, 0x00000004u, 0x00040047u, 0x0000000au, 0x0000001eu, 0x00000000u,
    0x00040047u, 0x0000000bu, 0x00000022u, 0x00000000u, 0x00040047u, 0x0000000bu,
    0x00000021u, 0x00000000u, 0x00040047u, 0x0000000cu, 0x00000022u, 0x00000001u,
    0x00040047u, 0x0000000cu, 0x00000021u, 0x00000000u, 0x00040047u, 0x0000000du,
    0x00000022u, 0x00000001u, 0x00040047u, 0x0000000du, 0x00000021u, 0x00000001u,
    0x00040047u, 0x00000019u, 0x00000006u, 0x00000010u, 0x00030047u, 0x0000001au,
    0x00000002u, 0x00050048u, 0x0000001au, 0x00000000u, 0x00000023u, 0x00000000u,
    0x00050048u, 0x0000001au, 0x00000001u, 0x00000023u, 0x00000010u, 0x00050048u,
    0x0000001au, 0x00000002u, 0x00000023u, 0x00000020u, 0x00050048u, 0x0000001au,
    0x00000003u, 0x00000023u, 0x00000030u, 0x00050048u, 0x0000001au, 0x00000004u,
    0x00000023u, 0x000000b0u, 0x00040048u, 0x0000001au, 0x00000005u, 0x00000005u,
    0x00050048u, 0x0000001au, 0x00000005u, 0x00000023u, 0x00000130u, 0x00050048u,
    0x0000001au, 0x00000005u, 0x00000007u, 0x00000010u, 0x00050048u, 0x0000001au,
    0x00000006u, 0x00000023u, 0x00000170u, 0x00020013u, 0x0000000eu, 0x00020014u,
    0x0000000fu, 0x00030021u, 0x00000010u, 0x0000000eu, 0x00030016u, 0x00000011u,
    0x00000020u, 0x00040017u, 0x00000012u, 0x00000011u, 0x00000002u, 0x00040017u,
    0x00000013u, 0x00000011u, 0x00000003u, 0x00040017u, 0x00000014u, 0x00000011u,
    0x00000004u, 0x00040018u, 0x00000015u, 0x00000014u, 0x00000004u, 0x00040015u,
    0x00000016u, 0x00000020u, 0x00000000u, 0x00040015u, 0x00000017u, 0x00000020u,
    0x00000001u, 0x0004002bu, 0x00000016u, 0x00000018u, 0x00000008u, 0x0004001cu,
    0x00000019u, 0x00000014u, 0x00000018u, 0x0009001eu, 0x0000001au, 0x00000014u,
    0x00000014u, 0x00000014u, 0x00000019u, 0x00000019u, 0x00000015u, 0x00000014u,
    0x00090019u, 0x0000001bu, 0x00000011u, 0x00000001u, 0x00000000u, 0x00000000u,
    0x00000000u, 0x00000001u, 0x00000000u, 0x0003001bu, 0x0000001cu, 0x0000001bu,
    0x00040020u, 0x0000001du, 0x00000001u, 0x00000012u, 0x00040020u, 0x0000001eu,
    0x00000001u, 0x00000013u, 0x00040020u, 0x0000001fu, 0x00000001u, 0x00000014u,
    0x00040020u, 0x00000020u, 0x00000003u, 0x00000014u, 0x00040020u, 0x00000021u,
    0x00000000u, 0x0000001cu, 0x00040020u, 0x00000022u, 0x00000002u, 0x0000001au,
    0x00040020u, 0x00000023u, 0x00000002u, 0x00000014u, 0x00070021u, 0x00000024u,
    0x00000013u, 0x00000013u, 0x00000013u, 0x00000014u, 0x00000014u, 0x00090021u,
    0x00000025u, 0x00000011u, 0x00000012u, 0x00000011u, 0x00000011u, 0x00000011u,
    0x00000011u, 0x00000011u, 0x0004002bu, 0x00000011u, 0x00000026u, 0xbf800000u,
    0x0004002bu, 0x00000011u, 0x00000027u, 0x00000000u, 0x0004002bu, 0x00000011u,
    0x00000028u, 0x3f000000u, 0x0004002bu, 0x00000011u, 0x00000029u, 0x3f800000u,
    0x0004002bu, 0x00000011u, 0x0000002au, 0x38d1b717u, 0x0004002bu, 0x00000011u,
    0x0000002bu, 0x3de38e39u, 0x0004002bu, 0x00000017u, 0x0000002cu, 0x00000000u,
    0x0004002bu, 0x00000017u, 0x0000002du, 0x00000001u, 0x0004002bu, 0x00000017u,
    0x0000002eu, 0x00000002u, 0x0004002bu, 0x00000017u, 0x0000002fu, 0x00000003u,
    0x0004002bu, 0x00000017u, 0x00000030u, 0x00000004u, 0x0004002bu, 0x00000017u,
    0x00000031u, 0x00000005u, 0x0004002bu, 0x00000017u, 0x00000032u, 0x00000006u,
    0x0004002bu, 0x00000017u, 0x00000033u, 0x00000007u, 0x0004003bu, 0x0000001eu,
    0x00000005u, 0x00000001u, 0x0004003bu, 0x0000001eu, 0x00000006u, 0x00000001u,
    0x0004003bu, 0x0000001du, 0x00000007u, 0x00000001u, 0x0004003bu, 0x0000001eu,
    0x00000008u, 0x00000001u, 0x0004003bu, 0x0000001fu, 0x00000009u, 0x00000001u,
    0x0004003bu, 0x00000020u, 0x0000000au, 0x00000003u, 0x0004003bu, 0x00000021u,
    0x0000000bu, 0x00000000u, 0x0004003bu, 0x00000022u, 0x0000000cu, 0x00000002u,
    0x0004003bu, 0x00000021u, 0x0000000du, 0x00000000u, 0x00050036u, 0x00000013u,
    0x00000003u, 0x00000000u, 0x00000024u, 0x00030037u, 0x00000013u, 0x00000034u,
    0x00030037u, 0x00000013u, 0x00000035u, 0x00030037u, 0x00000014u, 0x00000036u,
    0x00030037u, 0x00000014u, 0x00000037u, 0x000200f8u, 0x00000038u, 0x0008004fu,
    0x00000013u, 0x00000039u, 0x00000036u, 0x00000036u, 0x00000000u, 0x00000001u,
    0x00000002u, 0x00050083u, 0x00000013u, 0x0000003au, 0x00000039u, 0x00000035u,
    0x0006000cu, 0x00000011u, 0x0000003bu, 0x00000001u, 0x00000042u, 0x0000003au,
    0x0007000cu, 0x00000011u, 0x0000003cu, 0x00000001u, 0x00000028u, 0x0000003bu,
    0x0000002au, 0x00050088u, 0x00000011u, 0x0000003du, 0x00000029u, 0x0000003cu,
    0x0005008eu, 0x00000013u, 0x0000003eu, 0x0000003au, 0x0000003du, 0x00050094u,
    0x00000011u, 0x0000003fu, 0x00000034u, 0x0000003eu, 0x0007000cu, 0x00000011u,
    0x00000040u, 0x00000001u, 0x00000028u, 0x0000003fu, 0x00000027u, 0x00050051u,
    0x00000011u, 0x00000041u, 0x00000036u, 0x00000003u, 0x0007000cu, 0x00000011u,
    0x00000042u, 0x00000001u, 0x00000028u, 0x00000041u, 0x0000002au, 0x00050088u,
    0x00000011u, 0x00000043u, 0x0000003bu, 0x00000042u, 0x0008000cu, 0x00000011u,
    0x00000044u, 0x00000001u, 0x0000002bu, 0x00000043u, 0x00000027u, 0x00000029u,
    0x00050083u, 0x00000011u, 0x00000045u, 0x00000029u, 0x00000044u, 0x00050085u,
    0x00000011u, 0x00000046u, 0x00000045u, 0x00000045u, 0x00050051u, 0x00000011u,
    0x00000047u, 0x00000037u, 0x00000003u, 0x00050085u, 0x00000011u, 0x00000048u,
    0x00000047u, 0x00000046u, 0x00050085u, 0x00000011u, 0x00000049u, 0x00000048u,
    0x00000040u, 0x0008004fu, 0x00000013u, 0x0000004au, 0x00000037u, 0x00000037u,
    0x00000000u, 0x00000001u, 0x00000002u, 0x0005008eu, 0x00000013u, 0x0000004bu,
    0x0000004au, 0x00000049u, 0x000200feu, 0x0000004bu, 0x00010038u, 0x00050036u,
    0x00000011u, 0x00000004u, 0x00000000u, 0x00000025u, 0x00030037u, 0x00000012u,
    0x0000004cu, 0x00030037u, 0x00000011u, 0x0000004du, 0x00030037u, 0x00000011u,
    0x0000004eu, 0x00030037u, 0x00000011u, 0x0000004fu, 0x00030037u, 0x00000011u,
    0x00000050u, 0x00030037u, 0x00000011u, 0x00000051u, 0x000200f8u, 0x00000052u,
    0x00050050u, 0x00000012u, 0x00000053u, 0x0000004du, 0x0000004eu, 0x0005008eu,
    0x00000012u, 0x00000054u, 0x00000053u, 0x0000004fu, 0x00050081u, 0x00000012u,
    0x00000055u, 0x0000004cu, 0x00000054u, 0x0004003du, 0x0000001cu, 0x00000056u,
    0x0000000du, 0x00050057u, 0x00000014u, 0x00000057u, 0x00000056u, 0x00000055u,
    0x00050051u, 0x00000011u, 0x00000058u, 0x00000057u, 0x00000000u, 0x00050083u,
    0x00000011u, 0x00000059u, 0x00000050u, 0x00000051u, 0x000500bcu, 0x0000000fu,
    0x0000005au, 0x00000059u, 0x00000058u, 0x000600a9u, 0x00000011u, 0x0000005bu,
    0x0000005au, 0x00000029u, 0x00000027u, 0x000200feu, 0x0000005bu, 0x00010038u,
    0x00050036u, 0x0000000eu, 0x00000002u, 0x00000000u, 0x00000010u, 0x000200f8u,
    0x0000005cu, 0x0004003du, 0x00000013u, 0x0000005du, 0x00000005u, 0x0006000cu,
    0x00000013u, 0x0000005eu, 0x00000001u, 0x00000045u, 0x0000005du, 0x0004003du,
    0x00000013u, 0x0000005fu, 0x00000008u, 0x0004003du, 0x00000013u, 0x00000060u,
    0x00000006u, 0x0004003du, 0x00000012u, 0x00000061u, 0x00000007u, 0x0004003du,
    0x00000014u, 0x00000062u, 0x00000009u, 0x00050041u, 0x00000023u, 0x00000063u,
    0x0000000cu, 0x0000002cu, 0x0004003du, 0x00000014u, 0x00000064u, 0x00000063u,
    0x0008004fu, 0x00000013u, 0x00000065u, 0x00000064u, 0x00000064u, 0x00000000u,
    0x00000001u, 0x00000002u, 0x0004007fu, 0x00000013u, 0x00000066u, 0x00000065u,
    0x0006000cu, 0x00000013u, 0x00000067u, 0x00000001u, 0x00000045u, 0x00000066u,
    0x00050094u, 0x00000011u, 0x00000068u, 0x0000005eu, 0x00000067u, 0x0007000cu,
    0x00000011u, 0x00000069u, 0x00000001u, 0x00000028u, 0x00000068u, 0x00000027u,
    0x00050041u, 0x00000023u, 0x0000006au, 0x0000000cu, 0x00000032u, 0x0004003du,
    0x00000014u, 0x0000006bu, 0x0000006au, 0x00050051u, 0x00000011u, 0x0000006cu,
    0x0000006bu, 0x00000000u, 0x00050051u, 0x00000011u, 0x0000006du, 0x0000006bu,
    0x00000001u, 0x00050051u, 0x00000011u, 0x0000006eu, 0x0000006bu, 0x00000002u,
    0x00050051u, 0x00000011u, 0x0000006fu, 0x00000062u, 0x00000003u, 0x0007000cu,
    0x00000011u, 0x00000070u, 0x00000001u, 0x00000028u, 0x0000006fu, 0x0000002au,
    0x00050088u, 0x00000011u, 0x00000071u, 0x00000029u, 0x00000070u, 0x0008004fu,
    0x00000013u, 0x00000072u, 0x00000062u, 0x00000062u, 0x00000000u, 0x00000001u,
    0x00000002u, 0x0005008eu, 0x00000013u, 0x00000073u, 0x00000072u, 0x00000071u,
    0x00050051u, 0x00000011u, 0x00000074u, 0x00000073u, 0x00000000u, 0x00050051u,
    0x00000011u, 0x00000075u, 0x00000073u, 0x00000001u, 0x00050051u, 0x00000011u,
    0x00000076u, 0x00000073u, 0x00000002u, 0x00050085u, 0x00000011u, 0x00000077u,
    0x00000074u, 0x00000028u, 0x00050081u, 0x00000011u, 0x00000078u, 0x00000077u,
    0x00000028u, 0x00050085u, 0x00000011u, 0x00000079u, 0x00000075u, 0x00000028u,
    0x00050081u, 0x00000011u, 0x0000007au, 0x00000079u, 0x00000028u, 0x00050050u,
    0x00000012u, 0x0000007bu, 0x00000078u, 0x0000007au, 0x000a0039u, 0x00000011u,
    0x0000007cu, 0x00000004u, 0x0000007bu, 0x00000026u, 0x00000026u, 0x0000006eu,
    0x00000076u, 0x0000006du, 0x000a0039u, 0x00000011u, 0x0000007du, 0x00000004u,
    0x0000007bu, 0x00000027u, 0x00000026u, 0x0000006eu, 0x00000076u, 0x0000006du,
    0x00050081u, 0x00000011u, 0x0000007eu, 0x0000007cu, 0x0000007du, 0x000a0039u,
    0x00000011u, 0x0000007fu, 0x00000004u, 0x0000007bu, 0x00000029u, 0x00000026u,
    0x0000006eu, 0x00000076u, 0x0000006du, 0x00050081u, 0x00000011u, 0x00000080u,
    0x0000007eu, 0x0000007fu, 0x000a0039u, 0x00000011u, 0x00000081u, 0x00000004u,
    0x0000007bu, 0x00000026u, 0x00000027u, 0x0000006eu, 0x00000076u, 0x0000006du,
    0x00050081u, 0x00000011u, 0x00000082u, 0x00000080u, 0x00000081u, 0x000a0039u,
    0x00000011u, 0x00000083u, 0x00000004u, 0x0000007bu, 0x00000027u, 0x00000027u,
    0x0000006eu, 0x00000076u, 0x0000006du, 0x00050081u, 0x00000011u, 0x00000084u,
    0x00000082u, 0x00000083u, 0x000a0039u, 0x00000011u, 0x00000085u, 0x00000004u,
    0x0000007bu, 0x00000029u, 0x00000027u, 0x0000006eu, 0x00000076u, 0x0000006du,
    0x00050081u, 0x00000011u, 0x00000086u, 0x00000084u, 0x00000085u, 0x000a0039u,
    0x00000011u, 0x00000087u, 0x00000004u, 0x0000007bu, 0x00000026u, 0x00000029u,
    0x0000006eu, 0x00000076u, 0x0000006du, 0x00050081u, 0x00000011u, 0x00000088u,
    0x00000086u, 0x00000087u, 0x000a0039u, 0x00000011u, 0x00000089u, 0x00000004u,
    0x0000007bu, 0x00000027u, 0x00000029u, 0x0000006eu, 0x00000076u, 0x0000006du,
    0x00050081u, 0x00000011u, 0x0000008au, 0x00000088u, 0x00000089u, 0x000a0039u,
    0x00000011u, 0x0000008bu, 0x00000004u, 0x0000007bu, 0x00000029u, 0x00000029u,
    0x0000006eu, 0x00000076u, 0x0000006du, 0x00050081u, 0x00000011u, 0x0000008cu,
    0x0000008au, 0x0000008bu, 0x00050085u, 0x00000011u, 0x0000008du, 0x0000008cu,
    0x0000002bu, 0x000500bau, 0x0000000fu, 0x0000008eu, 0x0000006cu, 0x00000028u,
    0x000500beu, 0x0000000fu, 0x0000008fu, 0x00000078u, 0x00000027u, 0x000500bcu,
    0x0000000fu, 0x00000090u, 0x00000078u, 0x00000029u, 0x000500beu, 0x0000000fu,
    0x00000091u, 0x0000007au, 0x00000027u, 0x000500bcu, 0x0000000fu, 0x00000092u,
    0x0000007au, 0x00000029u, 0x000500bau, 0x0000000fu, 0x00000093u, 0x00000076u,
    0x00000027u, 0x000500b8u, 0x0000000fu, 0x00000094u, 0x00000076u, 0x00000029u,
    0x000500a7u, 0x0000000fu, 0x00000095u, 0x0000008fu, 0x00000090u, 0x000500a7u,
    0x0000000fu, 0x00000096u, 0x00000091u, 0x00000092u, 0x000500a7u, 0x0000000fu,
    0x00000097u, 0x00000093u, 0x00000094u, 0x000500a7u, 0x0000000fu, 0x00000098u,
    0x00000095u, 0x00000096u, 0x000500a7u, 0x0000000fu, 0x00000099u, 0x00000098u,
    0x00000097u, 0x000500a7u, 0x0000000fu, 0x0000009au, 0x0000008eu, 0x00000099u,
    0x000600a9u, 0x00000011u, 0x0000009bu, 0x0000009au, 0x0000008du, 0x00000029u,
    0x00050041u, 0x00000023u, 0x0000009cu, 0x0000000cu, 0x0000002du, 0x0004003du,
    0x00000014u, 0x0000009du, 0x0000009cu, 0x0008004fu, 0x00000013u, 0x0000009eu,
    0x0000009du, 0x0000009du, 0x00000000u, 0x00000001u, 0x00000002u, 0x00050085u,
    0x00000011u, 0x0000009fu, 0x00000069u, 0x0000009bu, 0x0005008eu, 0x00000013u,
    0x000000a0u, 0x0000009eu, 0x0000009fu, 0x00050041u, 0x00000023u, 0x000000a1u,
    0x0000000cu, 0x0000002eu, 0x0004003du, 0x00000014u, 0x000000a2u, 0x000000a1u,
    0x0008004fu, 0x00000013u, 0x000000a3u, 0x000000a2u, 0x000000a2u, 0x00000000u,
    0x00000001u, 0x00000002u, 0x00050081u, 0x00000013u, 0x000000a4u, 0x000000a3u,
    0x000000a0u, 0x00060041u, 0x00000023u, 0x000000a5u, 0x0000000cu, 0x0000002fu,
    0x0000002cu, 0x0004003du, 0x00000014u, 0x000000a6u, 0x000000a5u, 0x00060041u,
    0x00000023u, 0x000000a7u, 0x0000000cu, 0x00000030u, 0x0000002cu, 0x0004003du,
    0x00000014u, 0x000000a8u, 0x000000a7u, 0x00080039u, 0x00000013u, 0x000000a9u,
    0x00000003u, 0x0000005eu, 0x0000005fu, 0x000000a6u, 0x000000a8u, 0x00050081u,
    0x00000013u, 0x000000aau, 0x000000a4u, 0x000000a9u, 0x00060041u, 0x00000023u,
    0x000000abu, 0x0000000cu, 0x0000002fu, 0x0000002du, 0x0004003du, 0x00000014u,
    0x000000acu, 0x000000abu, 0x00060041u, 0x00000023u, 0x000000adu, 0x0000000cu,
    0x00000030u, 0x0000002du, 0x0004003du, 0x00000014u, 0x000000aeu, 0x000000adu,
    0x00080039u, 0x00000013u, 0x000000afu, 0x00000003u, 0x0000005eu, 0x0000005fu,
    0x000000acu, 0x000000aeu, 0x00050081u, 0x00000013u, 0x000000b0u, 0x000000aau,
    0x000000afu, 0x00060041u, 0x00000023u, 0x000000b1u, 0x0000000cu, 0x0000002fu,
    0x0000002eu, 0x0004003du, 0x00000014u, 0x000000b2u, 0x000000b1u, 0x00060041u,
    0x00000023u, 0x000000b3u, 0x0000000cu, 0x00000030u, 0x0000002eu, 0x0004003du,
    0x00000014u, 0x000000b4u, 0x000000b3u, 0x00080039u, 0x00000013u, 0x000000b5u,
    0x00000003u, 0x0000005eu, 0x0000005fu, 0x000000b2u, 0x000000b4u, 0x00050081u,
    0x00000013u, 0x000000b6u, 0x000000b0u, 0x000000b5u, 0x00060041u, 0x00000023u,
    0x000000b7u, 0x0000000cu, 0x0000002fu, 0x0000002fu, 0x0004003du, 0x00000014u,
    0x000000b8u, 0x000000b7u, 0x00060041u, 0x00000023u, 0x000000b9u, 0x0000000cu,
    0x00000030u, 0x0000002fu, 0x0004003du, 0x00000014u, 0x000000bau, 0x000000b9u,
    0x00080039u, 0x00000013u, 0x000000bbu, 0x00000003u, 0x0000005eu, 0x0000005fu,
    0x000000b8u, 0x000000bau, 0x00050081u, 0x00000013u, 0x000000bcu, 0x000000b6u,
    0x000000bbu, 0x00060041u, 0x00000023u, 0x000000bdu, 0x0000000cu, 0x0000002fu,
    0x00000030u, 0x0004003du, 0x00000014u, 0x000000beu, 0x000000bdu, 0x00060041u,
    0x00000023u, 0x000000bfu, 0x0000000cu, 0x00000030u, 0x00000030u, 0x0004003du,
    0x00000014u, 0x000000c0u, 0x000000bfu, 0x00080039u, 0x00000013u, 0x000000c1u,
    0x00000003u, 0x0000005eu, 0x0000005fu, 0x000000beu, 0x000000c0u, 0x00050081u,
    0x00000013u, 0x000000c2u, 0x000000bcu, 0x000000c1u, 0x00060041u, 0x00000023u,
    0x000000c3u, 0x0000000cu, 0x0000002fu, 0x00000031u, 0x0004003du, 0x00000014u,
    0x000000c4u, 0x000000c3u, 0x00060041u, 0x00000023u, 0x000000c5u, 0x0000000cu,
    0x00000030u, 0x00000031u, 0x0004003du, 0x00000014u, 0x000000c6u, 0x000000c5u,
    0x00080039u, 0x00000013u, 0x000000c7u, 0x00000003u, 0x0000005eu, 0x0000005fu,
    0x000000c4u, 0x000000c6u, 0x00050081u, 0x00000013u, 0x000000c8u, 0x000000c2u,
    0x000000c7u, 0x00060041u, 0x00000023u, 0x000000c9u, 0x0000000cu, 0x0000002fu,
    0x00000032u, 0x0004003du, 0x00000014u, 0x000000cau, 0x000000c9u, 0x00060041u,
    0x00000023u, 0x000000cbu, 0x0000000cu, 0x00000030u, 0x00000032u, 0x0004003du,
    0x00000014u, 0x000000ccu, 0x000000cbu, 0x00080039u, 0x00000013u, 0x000000cdu,
    0x00000003u, 0x0000005eu, 0x0000005fu, 0x000000cau, 0x000000ccu, 0x00050081u,
    0x00000013u, 0x000000ceu, 0x000000c8u, 0x000000cdu, 0x00060041u, 0x00000023u,
    0x000000cfu, 0x0000000cu, 0x0000002fu, 0x00000033u, 0x0004003du, 0x00000014u,
    0x000000d0u, 0x000000cfu, 0x00060041u, 0x00000023u, 0x000000d1u, 0x0000000cu,
    0x00000030u, 0x00000033u, 0x0004003du, 0x00000014u, 0x000000d2u, 0x000000d1u,
    0x00080039u, 0x00000013u, 0x000000d3u, 0x00000003u, 0x0000005eu, 0x0000005fu,
    0x000000d0u, 0x000000d2u, 0x00050081u, 0x00000013u, 0x000000d4u, 0x000000ceu,
    0x000000d3u, 0x0004003du, 0x0000001cu, 0x000000d5u, 0x0000000bu, 0x00050057u,
    0x00000014u, 0x000000d6u, 0x000000d5u, 0x00000061u, 0x0008004fu, 0x00000013u,
    0x000000d7u, 0x000000d6u, 0x000000d6u, 0x00000000u, 0x00000001u, 0x00000002u,
    0x00050051u, 0x00000011u, 0x000000d8u, 0x000000d6u, 0x00000003u, 0x00050085u,
    0x00000013u, 0x000000d9u, 0x00000060u, 0x000000d7u, 0x00050085u, 0x00000013u,
    0x000000dau, 0x000000d9u, 0x000000d4u, 0x00050050u, 0x00000014u, 0x000000dbu,
    0x000000dau, 0x000000d8u, 0x0003003eu, 0x0000000au, 0x000000dbu, 0x000100fdu,
    0x00010038u
};

/* --- Global Vulkan State --- */
static SDL_Window *g_vk_window = NULL;
static bool g_vk_headless = false;
static bool g_vk_initialized = false;

static VkInstance g_vk_instance = VK_NULL_HANDLE;
static VkSurfaceKHR g_vk_surface = VK_NULL_HANDLE;
static VkPhysicalDevice g_vk_phys = VK_NULL_HANDLE;
static VkDevice g_vk_device = VK_NULL_HANDLE;
static uint32_t g_vk_gfx_family = 0u;
static uint32_t g_vk_present_family = 0u;
static VkQueue g_vk_gfx_queue = VK_NULL_HANDLE;
static VkQueue g_vk_present_queue = VK_NULL_HANDLE;

static VkSwapchainKHR g_vk_swapchain = VK_NULL_HANDLE;
static VkFormat g_vk_swap_format = VK_FORMAT_B8G8R8A8_UNORM;
static VkExtent2D g_vk_extent = { 800u, 600u };
static uint32_t g_vk_swap_count = 0u;
static VkImage g_vk_swap_images[AWARE_VK_MAX_SWAP_IMAGES];
static VkImageView g_vk_swap_views[AWARE_VK_MAX_SWAP_IMAGES];
static VkFramebuffer g_vk_framebuffers[AWARE_VK_MAX_SWAP_IMAGES];
static VkSemaphore g_vk_render_finished[AWARE_VK_MAX_SWAP_IMAGES];

static VkFormat g_vk_depth_format = VK_FORMAT_D32_SFLOAT;
static VkImage g_vk_depth_image = VK_NULL_HANDLE;
static VkDeviceMemory g_vk_depth_mem = VK_NULL_HANDLE;
static VkImageView g_vk_depth_view = VK_NULL_HANDLE;

static VkRenderPass g_vk_render_pass = VK_NULL_HANDLE;
static VkDescriptorSetLayout g_vk_desc_layout = VK_NULL_HANDLE;
static VkDescriptorSetLayout g_vk_light_desc_layout = VK_NULL_HANDLE;
static VkDescriptorPool g_vk_desc_pool = VK_NULL_HANDLE;
static VkSampler g_vk_sampler = VK_NULL_HANDLE;
static VkBuffer g_vk_light_ubos[AWARE_VK_MAX_FRAMES_IN_FLIGHT];
static VkDeviceMemory g_vk_light_ubo_mems[AWARE_VK_MAX_FRAMES_IN_FLIGHT];
static void *g_vk_light_ubo_mapped[AWARE_VK_MAX_FRAMES_IN_FLIGHT];
static VkDescriptorSet g_vk_light_desc_sets[AWARE_VK_MAX_FRAMES_IN_FLIGHT];
static VkPipelineLayout g_vk_pipeline_layout = VK_NULL_HANDLE;
static VkPipeline g_vk_pipeline = VK_NULL_HANDLE;
static VkCommandPool g_vk_cmd_pool = VK_NULL_HANDLE;

/* 2048x2048 directional shadow map resources */
static VkFormat g_vk_shadow_format = VK_FORMAT_D32_SFLOAT;
static VkImage g_vk_shadow_image = VK_NULL_HANDLE;
static VkDeviceMemory g_vk_shadow_mem = VK_NULL_HANDLE;
static VkImageView g_vk_shadow_view = VK_NULL_HANDLE;
static VkSampler g_vk_shadow_sampler = VK_NULL_HANDLE;
static VkRenderPass g_vk_shadow_render_pass = VK_NULL_HANDLE;
static VkFramebuffer g_vk_shadow_framebuffer = VK_NULL_HANDLE;
static VkPipelineLayout g_vk_shadow_pipeline_layout = VK_NULL_HANDLE;
static VkPipeline g_vk_shadow_pipeline = VK_NULL_HANDLE;
static bool g_vk_shadow_layout_ready = false;

static bool g_shadows_enabled = false;
static bool g_shadow_cast_enabled = true;
static float g_shadow_half_extent = 15.0f;
static float g_shadow_near = 0.5f;
static float g_shadow_far = 60.0f;
static float g_shadow_bias = 0.002f;
static float g_light_vp_mat[16];

static bool g_vk_recording_shadow_frame = false;
static float g_vk_clear_color[3] = { 0.0f, 0.0f, 0.0f };
static AwareVkDrawCmd *g_vk_draw_cmds = NULL;
static size_t g_vk_draw_cmd_count = 0u;
static size_t g_vk_draw_cmd_cap = 0u;

static VkCommandBuffer g_vk_cmd_bufs[AWARE_VK_MAX_FRAMES_IN_FLIGHT];
static VkSemaphore g_vk_image_available[AWARE_VK_MAX_FRAMES_IN_FLIGHT];
static VkFence g_vk_in_flight[AWARE_VK_MAX_FRAMES_IN_FLIGHT];

static uint32_t g_vk_cur_frame = 0u;
static uint32_t g_vk_cur_image_idx = 0u;
static bool g_vk_in_frame = false;
static bool g_vk_need_resize = false;

/* Epoch-tagged deferred GPU resource retirement queue (avoids per-destroy vkDeviceWaitIdle). */
static uint64_t g_vk_frame_epoch = 0u;
static uint64_t g_vk_submitted_epoch[AWARE_VK_MAX_FRAMES_IN_FLIGHT];
static uint64_t g_vk_completed_epoch = 0u;
static AwareVkRetiredResource *g_vk_retire_items = NULL;
static size_t g_vk_retire_count = 0u;
static size_t g_vk_retire_cap = 0u;

/* Async out-of-frame texture staging uploads recorded before the next frame's render pass. */
static AwareVkPendingUpload *g_vk_pending_uploads = NULL;
static size_t g_vk_pending_upload_count = 0u;
static size_t g_vk_pending_upload_cap = 0u;

static AwareVkMeshSlot g_vk_meshes[AWARE_GFX3D_MAX_MESHES];
/* Slot 0 is reserved for the built-in 1x1 white fallback texture; user handles are 1..=256. */
static AwareVkTextureSlot g_vk_textures[AWARE_GFX3D_MAX_TEXTURES + 1];
static int64_t g_vk_bound_texture = 0;

static int g_fb_width = 800;
static int g_fb_height = 600;
static bool g_quit_requested = false;
static float g_mouse_x = 0.0f;
static float g_mouse_y = 0.0f;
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
static float g_pt_pos_radius[AWARE_GFX3D_MAX_POINT_LIGHTS][4];
static float g_pt_color_intensity[AWARE_GFX3D_MAX_POINT_LIGHTS][4];

static char g_version_buf[320] = "uninitialized";
static size_t g_version_len = 13u;

/* --- Helpers --- */

static const char *vk_cstr_view(AwareString s, char *stack_buf, size_t stack_cap) {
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

static bool vk_is_uncapped(void) {
    const char *driver = SDL_GetCurrentVideoDriver();
    if (driver != NULL && (strcmp(driver, "dummy") == 0 || strcmp(driver, "offscreen") == 0)) {
        return true;
    }
    const char *env_driver = getenv("SDL_VIDEODRIVER");
    if (env_driver != NULL &&
        (strcmp(env_driver, "dummy") == 0 || strcmp(env_driver, "offscreen") == 0)) {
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

/* Right-handed perspective with Vulkan [0, 1] depth range (Y flipped via negative viewport height). */
static void mat4_perspective_vk(
    float fov_deg,
    float aspect,
    float znear,
    float zfar,
    float out[16]
) {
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
    out[10] = zfar / (znear - zfar);
    out[11] = -1.0f;
    out[14] = (zfar * znear) / (znear - zfar);
}

static void mat4_look_at(const float eye[3], const float target[3], float out[16]) {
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

static void mat4_ortho_vk(
    float half_extent,
    float znear,
    float zfar,
    float out[16]
) {
    memset(out, 0, sizeof(float) * 16u);
    out[0] = 1.0f / half_extent;
    out[5] = 1.0f / half_extent;
    out[10] = -1.0f / (zfar - znear);
    out[14] = -znear / (zfar - znear);
    out[15] = 1.0f;
}

static void rebuild_light_vp_matrix(void) {
    float mid_dist = 0.5f * (g_shadow_near + g_shadow_far);
    float light_eye[3];
    float origin[3] = { 0.0f, 0.0f, 0.0f };
    light_eye[0] = -g_light_dir[0] * mid_dist;
    light_eye[1] = -g_light_dir[1] * mid_dist;
    light_eye[2] = -g_light_dir[2] * mid_dist;

    float lview[16];
    float lproj[16];
    mat4_look_at(light_eye, origin, lview);
    mat4_ortho_vk(g_shadow_half_extent, g_shadow_near, g_shadow_far, lproj);
    mat4_mul(lproj, lview, g_light_vp_mat);
}

static void rebuild_camera_matrices(void) {
    float aspect = (g_vk_extent.height > 0u)
        ? ((float)g_vk_extent.width / (float)g_vk_extent.height)
        : 1.0f;
    mat4_look_at(g_eye, g_target, g_view_mat);
    mat4_perspective_vk(g_fov_deg, aspect, g_near_z, g_far_z, g_proj_mat);
    mat4_mul(g_proj_mat, g_view_mat, g_view_proj_mat);
}

static uint32_t find_memory_type(uint32_t type_filter, VkMemoryPropertyFlags props) {
    VkPhysicalDeviceMemoryProperties mem_props;
    vkGetPhysicalDeviceMemoryProperties(g_vk_phys, &mem_props);
    for (uint32_t i = 0u; i < mem_props.memoryTypeCount; ++i) {
        if ((type_filter & (1u << i)) != 0u &&
            (mem_props.memoryTypes[i].propertyFlags & props) == props) {
            return i;
        }
    }
    return UINT32_MAX;
}

static VkFormat choose_depth_format(VkPhysicalDevice phys) {
    const VkFormat candidates[3] = {
        VK_FORMAT_D32_SFLOAT,
        VK_FORMAT_D32_SFLOAT_S8_UINT,
        VK_FORMAT_D24_UNORM_S8_UINT
    };
    for (int i = 0; i < 3; ++i) {
        VkFormatProperties props;
        vkGetPhysicalDeviceFormatProperties(phys, candidates[i], &props);
        if ((props.optimalTilingFeatures & VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT) != 0u) {
            return candidates[i];
        }
    }
    return VK_FORMAT_UNDEFINED;
}

static bool has_instance_extension(const char *ext_name) {
    uint32_t count = 0u;
    if (vkEnumerateInstanceExtensionProperties(NULL, &count, NULL) != VK_SUCCESS || count == 0u) {
        return false;
    }
    VkExtensionProperties *exts =
        (VkExtensionProperties *)malloc((size_t)count * sizeof(VkExtensionProperties));
    if (exts == NULL) {
        return false;
    }
    bool found = false;
    if (vkEnumerateInstanceExtensionProperties(NULL, &count, exts) == VK_SUCCESS) {
        for (uint32_t i = 0u; i < count; ++i) {
            if (strcmp(exts[i].extensionName, ext_name) == 0) {
                found = true;
                break;
            }
        }
    }
    free(exts);
    return found;
}

static bool device_supports_swapchain(VkPhysicalDevice phys) {
    uint32_t count = 0u;
    if (vkEnumerateDeviceExtensionProperties(phys, NULL, &count, NULL) != VK_SUCCESS ||
        count == 0u) {
        return false;
    }
    VkExtensionProperties *exts =
        (VkExtensionProperties *)malloc((size_t)count * sizeof(VkExtensionProperties));
    if (exts == NULL) {
        return false;
    }
    bool found = false;
    if (vkEnumerateDeviceExtensionProperties(phys, NULL, &count, exts) == VK_SUCCESS) {
        for (uint32_t i = 0u; i < count; ++i) {
            if (strcmp(exts[i].extensionName, VK_KHR_SWAPCHAIN_EXTENSION_NAME) == 0) {
                found = true;
                break;
            }
        }
    }
    free(exts);
    return found;
}

static bool find_queue_families(
    VkPhysicalDevice phys,
    VkSurfaceKHR surface,
    uint32_t *out_gfx,
    uint32_t *out_present
) {
    uint32_t count = 0u;
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &count, NULL);
    if (count == 0u) {
        return false;
    }
    VkQueueFamilyProperties *props =
        (VkQueueFamilyProperties *)malloc((size_t)count * sizeof(VkQueueFamilyProperties));
    if (props == NULL) {
        return false;
    }
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &count, props);

    bool has_gfx = false;
    bool has_present = false;
    uint32_t gfx_idx = 0u;
    uint32_t pres_idx = 0u;

    for (uint32_t i = 0u; i < count; ++i) {
        VkBool32 pres = VK_FALSE;
        vkGetPhysicalDeviceSurfaceSupportKHR(phys, i, surface, &pres);
        bool is_gfx = (props[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) != 0u;
        if (is_gfx && pres == VK_TRUE) {
            gfx_idx = i;
            pres_idx = i;
            has_gfx = true;
            has_present = true;
            break;
        }
        if (is_gfx && !has_gfx) {
            gfx_idx = i;
            has_gfx = true;
        }
        if (pres == VK_TRUE && !has_present) {
            pres_idx = i;
            has_present = true;
        }
    }
    free(props);
    if (!has_gfx || !has_present) {
        return false;
    }
    *out_gfx = gfx_idx;
    *out_present = pres_idx;
    return true;
}

static void destroy_swapchain_resources(void) {
    for (uint32_t i = 0u; i < g_vk_swap_count; ++i) {
        if (g_vk_framebuffers[i] != VK_NULL_HANDLE) {
            vkDestroyFramebuffer(g_vk_device, g_vk_framebuffers[i], NULL);
            g_vk_framebuffers[i] = VK_NULL_HANDLE;
        }
        if (g_vk_swap_views[i] != VK_NULL_HANDLE) {
            vkDestroyImageView(g_vk_device, g_vk_swap_views[i], NULL);
            g_vk_swap_views[i] = VK_NULL_HANDLE;
        }
        if (g_vk_render_finished[i] != VK_NULL_HANDLE) {
            vkDestroySemaphore(g_vk_device, g_vk_render_finished[i], NULL);
            g_vk_render_finished[i] = VK_NULL_HANDLE;
        }
        g_vk_swap_images[i] = VK_NULL_HANDLE;
    }
    g_vk_swap_count = 0u;

    if (g_vk_depth_view != VK_NULL_HANDLE) {
        vkDestroyImageView(g_vk_device, g_vk_depth_view, NULL);
        g_vk_depth_view = VK_NULL_HANDLE;
    }
    if (g_vk_depth_image != VK_NULL_HANDLE) {
        vkDestroyImage(g_vk_device, g_vk_depth_image, NULL);
        g_vk_depth_image = VK_NULL_HANDLE;
    }
    if (g_vk_depth_mem != VK_NULL_HANDLE) {
        vkFreeMemory(g_vk_device, g_vk_depth_mem, NULL);
        g_vk_depth_mem = VK_NULL_HANDLE;
    }
    if (g_vk_swapchain != VK_NULL_HANDLE) {
        vkDestroySwapchainKHR(g_vk_device, g_vk_swapchain, NULL);
        g_vk_swapchain = VK_NULL_HANDLE;
    }
}

static bool create_depth_resources(void) {
    VkImageCreateInfo img_info;
    memset(&img_info, 0, sizeof(img_info));
    img_info.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    img_info.imageType = VK_IMAGE_TYPE_2D;
    img_info.extent.width = g_vk_extent.width;
    img_info.extent.height = g_vk_extent.height;
    img_info.extent.depth = 1u;
    img_info.mipLevels = 1u;
    img_info.arrayLayers = 1u;
    img_info.format = g_vk_depth_format;
    img_info.tiling = VK_IMAGE_TILING_OPTIMAL;
    img_info.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    img_info.usage = VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT;
    img_info.samples = VK_SAMPLE_COUNT_1_BIT;
    img_info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;

    VkResult vr = vkCreateImage(g_vk_device, &img_info, NULL, &g_vk_depth_image);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateImage(depth) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    VkMemoryRequirements mem_req;
    vkGetImageMemoryRequirements(g_vk_device, g_vk_depth_image, &mem_req);
    uint32_t mem_idx = find_memory_type(mem_req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if (mem_idx == UINT32_MAX) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): no device-local memory type for depth buffer\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return false;
    }

    VkMemoryAllocateInfo alloc_info;
    memset(&alloc_info, 0, sizeof(alloc_info));
    alloc_info.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    alloc_info.allocationSize = mem_req.size;
    alloc_info.memoryTypeIndex = mem_idx;

    vr = vkAllocateMemory(g_vk_device, &alloc_info, NULL, &g_vk_depth_mem);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkAllocateMemory(depth) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    vr = vkBindImageMemory(g_vk_device, g_vk_depth_image, g_vk_depth_mem, 0u);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkBindImageMemory(depth) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    VkImageViewCreateInfo view_info;
    memset(&view_info, 0, sizeof(view_info));
    view_info.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
    view_info.image = g_vk_depth_image;
    view_info.viewType = VK_IMAGE_VIEW_TYPE_2D;
    view_info.format = g_vk_depth_format;
    view_info.subresourceRange.aspectMask = VK_IMAGE_ASPECT_DEPTH_BIT;
    view_info.subresourceRange.baseMipLevel = 0u;
    view_info.subresourceRange.levelCount = 1u;
    view_info.subresourceRange.baseArrayLayer = 0u;
    view_info.subresourceRange.layerCount = 1u;

    vr = vkCreateImageView(g_vk_device, &view_info, NULL, &g_vk_depth_view);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateImageView(depth) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }
    return true;
}

static bool create_render_pass(void) {
    VkAttachmentDescription attachments[2];
    memset(attachments, 0, sizeof(attachments));

    attachments[0].format = g_vk_swap_format;
    attachments[0].samples = VK_SAMPLE_COUNT_1_BIT;
    attachments[0].loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
    attachments[0].storeOp = VK_ATTACHMENT_STORE_OP_STORE;
    attachments[0].stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
    attachments[0].stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    attachments[0].initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    attachments[0].finalLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR;

    attachments[1].format = g_vk_depth_format;
    attachments[1].samples = VK_SAMPLE_COUNT_1_BIT;
    attachments[1].loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
    attachments[1].storeOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    attachments[1].stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
    attachments[1].stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    attachments[1].initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    attachments[1].finalLayout = VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL;

    VkAttachmentReference color_ref;
    color_ref.attachment = 0u;
    color_ref.layout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;

    VkAttachmentReference depth_ref;
    depth_ref.attachment = 1u;
    depth_ref.layout = VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL;

    VkSubpassDescription subpass;
    memset(&subpass, 0, sizeof(subpass));
    subpass.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS;
    subpass.colorAttachmentCount = 1u;
    subpass.pColorAttachments = &color_ref;
    subpass.pDepthStencilAttachment = &depth_ref;

    VkSubpassDependency dep;
    memset(&dep, 0, sizeof(dep));
    dep.srcSubpass = VK_SUBPASS_EXTERNAL;
    dep.dstSubpass = 0u;
    dep.srcStageMask =
        VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT;
    dep.dstStageMask =
        VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT | VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT;
    dep.srcAccessMask = 0u;
    dep.dstAccessMask =
        VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;

    VkRenderPassCreateInfo rp_info;
    memset(&rp_info, 0, sizeof(rp_info));
    rp_info.sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO;
    rp_info.attachmentCount = 2u;
    rp_info.pAttachments = attachments;
    rp_info.subpassCount = 1u;
    rp_info.pSubpasses = &subpass;
    rp_info.dependencyCount = 1u;
    rp_info.pDependencies = &dep;

    VkResult vr = vkCreateRenderPass(g_vk_device, &rp_info, NULL, &g_vk_render_pass);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateRenderPass failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }
    return true;
}

static bool create_swapchain_and_framebuffers(void) {
    VkSurfaceCapabilitiesKHR caps;
    VkResult vr = vkGetPhysicalDeviceSurfaceCapabilitiesKHR(g_vk_phys, g_vk_surface, &caps);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkGetPhysicalDeviceSurfaceCapabilitiesKHR failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    uint32_t fmt_count = 0u;
    vkGetPhysicalDeviceSurfaceFormatsKHR(g_vk_phys, g_vk_surface, &fmt_count, NULL);
    if (fmt_count == 0u) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): surface reported 0 supported formats\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return false;
    }
    VkSurfaceFormatKHR *fmts =
        (VkSurfaceFormatKHR *)malloc((size_t)fmt_count * sizeof(VkSurfaceFormatKHR));
    if (fmts == NULL) {
        return false;
    }
    vkGetPhysicalDeviceSurfaceFormatsKHR(g_vk_phys, g_vk_surface, &fmt_count, fmts);

    VkSurfaceFormatKHR chosen_fmt = fmts[0];
    for (uint32_t i = 0u; i < fmt_count; ++i) {
        if ((fmts[i].format == VK_FORMAT_B8G8R8A8_UNORM ||
             fmts[i].format == VK_FORMAT_R8G8B8A8_UNORM) &&
            fmts[i].colorSpace == VK_COLOR_SPACE_SRGB_NONLINEAR_KHR) {
            chosen_fmt = fmts[i];
            break;
        }
    }
    free(fmts);
    g_vk_swap_format = chosen_fmt.format;

    VkPresentModeKHR chosen_mode = VK_PRESENT_MODE_FIFO_KHR;
    if (vk_is_uncapped()) {
        uint32_t pm_count = 0u;
        vkGetPhysicalDeviceSurfacePresentModesKHR(g_vk_phys, g_vk_surface, &pm_count, NULL);
        if (pm_count > 0u) {
            VkPresentModeKHR *pms =
                (VkPresentModeKHR *)malloc((size_t)pm_count * sizeof(VkPresentModeKHR));
            if (pms != NULL) {
                vkGetPhysicalDeviceSurfacePresentModesKHR(g_vk_phys, g_vk_surface, &pm_count, pms);
                for (uint32_t i = 0u; i < pm_count; ++i) {
                    if (pms[i] == VK_PRESENT_MODE_IMMEDIATE_KHR) {
                        chosen_mode = VK_PRESENT_MODE_IMMEDIATE_KHR;
                        break;
                    }
                }
                free(pms);
            }
        }
    }

    if (caps.currentExtent.width != UINT32_MAX && caps.currentExtent.height != UINT32_MAX) {
        g_vk_extent = caps.currentExtent;
    } else {
        int pw = g_fb_width;
        int ph = g_fb_height;
        if (g_vk_window != NULL) {
            int win_pw = 0;
            int win_ph = 0;
            if (SDL_GetWindowSizeInPixels(g_vk_window, &win_pw, &win_ph) && win_pw > 0 && win_ph > 0) {
                pw = win_pw;
                ph = win_ph;
            }
        }
        uint32_t w = (pw > 0) ? (uint32_t)pw : 800u;
        uint32_t h = (ph > 0) ? (uint32_t)ph : 600u;
        if (w < caps.minImageExtent.width) {
            w = caps.minImageExtent.width;
        }
        if (w > caps.maxImageExtent.width) {
            w = caps.maxImageExtent.width;
        }
        if (h < caps.minImageExtent.height) {
            h = caps.minImageExtent.height;
        }
        if (h > caps.maxImageExtent.height) {
            h = caps.maxImageExtent.height;
        }
        g_vk_extent.width = w;
        g_vk_extent.height = h;
    }
    if (g_vk_extent.width == 0u) {
        g_vk_extent.width = 1u;
    }
    if (g_vk_extent.height == 0u) {
        g_vk_extent.height = 1u;
    }
    g_fb_width = (int)g_vk_extent.width;
    g_fb_height = (int)g_vk_extent.height;

    uint32_t img_count = caps.minImageCount + 1u;
    if (caps.maxImageCount > 0u && img_count > caps.maxImageCount) {
        img_count = caps.maxImageCount;
    }
    if (img_count > AWARE_VK_MAX_SWAP_IMAGES) {
        img_count = AWARE_VK_MAX_SWAP_IMAGES;
    }

    VkSwapchainCreateInfoKHR sc_info;
    memset(&sc_info, 0, sizeof(sc_info));
    sc_info.sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR;
    sc_info.surface = g_vk_surface;
    sc_info.minImageCount = img_count;
    sc_info.imageFormat = chosen_fmt.format;
    sc_info.imageColorSpace = chosen_fmt.colorSpace;
    sc_info.imageExtent = g_vk_extent;
    sc_info.imageArrayLayers = 1u;
    sc_info.imageUsage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;

    uint32_t qfamilies[2] = { g_vk_gfx_family, g_vk_present_family };
    if (g_vk_gfx_family != g_vk_present_family) {
        sc_info.imageSharingMode = VK_SHARING_MODE_CONCURRENT;
        sc_info.queueFamilyIndexCount = 2u;
        sc_info.pQueueFamilyIndices = qfamilies;
    } else {
        sc_info.imageSharingMode = VK_SHARING_MODE_EXCLUSIVE;
    }

    sc_info.preTransform =
        (caps.currentTransform != 0u) ? caps.currentTransform : VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;
    sc_info.compositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR;
    if ((caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR) == 0u) {
        if ((caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR) != 0u) {
            sc_info.compositeAlpha = VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR;
        }
    }
    sc_info.presentMode = chosen_mode;
    sc_info.clipped = VK_TRUE;
    sc_info.oldSwapchain = VK_NULL_HANDLE;

    vr = vkCreateSwapchainKHR(g_vk_device, &sc_info, NULL, &g_vk_swapchain);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateSwapchainKHR failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    uint32_t actual_count = 0u;
    vkGetSwapchainImagesKHR(g_vk_device, g_vk_swapchain, &actual_count, NULL);
    if (actual_count == 0u || actual_count > AWARE_VK_MAX_SWAP_IMAGES) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): unsupported swapchain image count %u\n",
            __FILE__,
            __LINE__,
            actual_count
        );
        fflush(stderr);
        return false;
    }
    g_vk_swap_count = actual_count;
    vkGetSwapchainImagesKHR(g_vk_device, g_vk_swapchain, &g_vk_swap_count, g_vk_swap_images);

    if (g_vk_render_pass == VK_NULL_HANDLE) {
        if (!create_render_pass()) {
            return false;
        }
    }

    if (!create_depth_resources()) {
        return false;
    }

    VkSemaphoreCreateInfo sem_info;
    memset(&sem_info, 0, sizeof(sem_info));
    sem_info.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO;

    for (uint32_t i = 0u; i < g_vk_swap_count; ++i) {
        VkImageViewCreateInfo iv_info;
        memset(&iv_info, 0, sizeof(iv_info));
        iv_info.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
        iv_info.image = g_vk_swap_images[i];
        iv_info.viewType = VK_IMAGE_VIEW_TYPE_2D;
        iv_info.format = g_vk_swap_format;
        iv_info.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
        iv_info.subresourceRange.baseMipLevel = 0u;
        iv_info.subresourceRange.levelCount = 1u;
        iv_info.subresourceRange.baseArrayLayer = 0u;
        iv_info.subresourceRange.layerCount = 1u;

        vr = vkCreateImageView(g_vk_device, &iv_info, NULL, &g_vk_swap_views[i]);
        if (vr != VK_SUCCESS) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): vkCreateImageView(swap %u) failed (VkResult=%d)\n",
                __FILE__,
                __LINE__,
                i,
                (int)vr
            );
            fflush(stderr);
            return false;
        }

        VkImageView fb_attachments[2] = { g_vk_swap_views[i], g_vk_depth_view };
        VkFramebufferCreateInfo fb_info;
        memset(&fb_info, 0, sizeof(fb_info));
        fb_info.sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO;
        fb_info.renderPass = g_vk_render_pass;
        fb_info.attachmentCount = 2u;
        fb_info.pAttachments = fb_attachments;
        fb_info.width = g_vk_extent.width;
        fb_info.height = g_vk_extent.height;
        fb_info.layers = 1u;

        vr = vkCreateFramebuffer(g_vk_device, &fb_info, NULL, &g_vk_framebuffers[i]);
        if (vr != VK_SUCCESS) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): vkCreateFramebuffer(%u) failed (VkResult=%d)\n",
                __FILE__,
                __LINE__,
                i,
                (int)vr
            );
            fflush(stderr);
            return false;
        }

        vr = vkCreateSemaphore(g_vk_device, &sem_info, NULL, &g_vk_render_finished[i]);
        if (vr != VK_SUCCESS) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): vkCreateSemaphore(render_finished %u) failed (VkResult=%d)\n",
                __FILE__,
                __LINE__,
                i,
                (int)vr
            );
            fflush(stderr);
            return false;
        }
    }

    rebuild_camera_matrices();
    return true;
}

static void destroy_retired_resource(const AwareVkRetiredResource *item) {
    if (g_vk_device == VK_NULL_HANDLE || item == NULL) {
        return;
    }
    if (item->kind == AWARE_VK_RETIRE_MESH) {
        if (item->ibuf != VK_NULL_HANDLE) {
            vkDestroyBuffer(g_vk_device, item->ibuf, NULL);
        }
        if (item->imem != VK_NULL_HANDLE) {
            vkFreeMemory(g_vk_device, item->imem, NULL);
        }
        if (item->vbuf != VK_NULL_HANDLE) {
            vkDestroyBuffer(g_vk_device, item->vbuf, NULL);
        }
        if (item->vmem != VK_NULL_HANDLE) {
            vkFreeMemory(g_vk_device, item->vmem, NULL);
        }
    } else if (item->kind == AWARE_VK_RETIRE_TEXTURE) {
        if (item->desc_set != VK_NULL_HANDLE && g_vk_desc_pool != VK_NULL_HANDLE) {
            VkDescriptorSet ds = item->desc_set;
            vkFreeDescriptorSets(g_vk_device, g_vk_desc_pool, 1u, &ds);
        }
        if (item->view != VK_NULL_HANDLE) {
            vkDestroyImageView(g_vk_device, item->view, NULL);
        }
        if (item->image != VK_NULL_HANDLE) {
            vkDestroyImage(g_vk_device, item->image, NULL);
        }
        if (item->tex_mem != VK_NULL_HANDLE) {
            vkFreeMemory(g_vk_device, item->tex_mem, NULL);
        }
    } else if (item->kind == AWARE_VK_RETIRE_STAGING) {
        if (item->upload_cmd != VK_NULL_HANDLE && g_vk_cmd_pool != VK_NULL_HANDLE) {
            VkCommandBuffer cb = item->upload_cmd;
            vkFreeCommandBuffers(g_vk_device, g_vk_cmd_pool, 1u, &cb);
        }
        if (item->vbuf != VK_NULL_HANDLE) {
            vkDestroyBuffer(g_vk_device, item->vbuf, NULL);
        }
        if (item->vmem != VK_NULL_HANDLE) {
            vkFreeMemory(g_vk_device, item->vmem, NULL);
        }
    }
}

static void flush_vk_retire_queue(bool force_all) {
    if (g_vk_retire_count == 0u) {
        return;
    }
    size_t write_idx = 0u;
    for (size_t i = 0u; i < g_vk_retire_count; ++i) {
        if (force_all || g_vk_retire_items[i].retire_epoch <= g_vk_completed_epoch) {
            destroy_retired_resource(&g_vk_retire_items[i]);
        } else {
            if (write_idx != i) {
                g_vk_retire_items[write_idx] = g_vk_retire_items[i];
            }
            write_idx += 1u;
        }
    }
    g_vk_retire_count = write_idx;
}

static void free_vk_retire_queue(void) {
    flush_vk_retire_queue(true);
    free(g_vk_retire_items);
    g_vk_retire_items = NULL;
    g_vk_retire_count = 0u;
    g_vk_retire_cap = 0u;
    g_vk_frame_epoch = 0u;
    g_vk_completed_epoch = 0u;
    memset(g_vk_submitted_epoch, 0, sizeof(g_vk_submitted_epoch));
}

static void enqueue_vk_retired_resource(const AwareVkRetiredResource *item) {
    if (g_vk_device == VK_NULL_HANDLE || item == NULL) {
        return;
    }
    if (item->retire_epoch <= g_vk_completed_epoch) {
        destroy_retired_resource(item);
        return;
    }
    if (g_vk_retire_count == g_vk_retire_cap) {
        flush_vk_retire_queue(false);
    }
    if (g_vk_retire_count == g_vk_retire_cap) {
        size_t new_cap = (g_vk_retire_cap == 0u) ? 64u : (g_vk_retire_cap * 2u);
        AwareVkRetiredResource *grown = (AwareVkRetiredResource *)realloc(
            g_vk_retire_items,
            new_cap * sizeof(AwareVkRetiredResource)
        );
        if (grown == NULL) {
            /* Safe fallback under extreme OOM: wait on GPU and reclaim immediately so nothing leaks. */
            vkDeviceWaitIdle(g_vk_device);
            g_vk_completed_epoch = g_vk_frame_epoch;
            flush_vk_retire_queue(true);
            destroy_retired_resource(item);
            return;
        }
        g_vk_retire_items = grown;
        g_vk_retire_cap = new_cap;
    }
    g_vk_retire_items[g_vk_retire_count++] = *item;
}

static void record_vk_texture_upload_cmds(
    VkCommandBuffer cmd,
    VkBuffer stage_buf,
    VkImage img,
    uint32_t width,
    uint32_t height
) {
    VkImageMemoryBarrier to_dst;
    memset(&to_dst, 0, sizeof(to_dst));
    to_dst.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER;
    to_dst.oldLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    to_dst.newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
    to_dst.srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    to_dst.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    to_dst.image = img;
    to_dst.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    to_dst.subresourceRange.baseMipLevel = 0u;
    to_dst.subresourceRange.levelCount = 1u;
    to_dst.subresourceRange.baseArrayLayer = 0u;
    to_dst.subresourceRange.layerCount = 1u;
    to_dst.srcAccessMask = 0u;
    to_dst.dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;

    vkCmdPipelineBarrier(
        cmd,
        VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
        VK_PIPELINE_STAGE_TRANSFER_BIT,
        0u,
        0u, NULL,
        0u, NULL,
        1u, &to_dst
    );

    VkBufferImageCopy region;
    memset(&region, 0, sizeof(region));
    region.bufferOffset = 0u;
    region.bufferRowLength = 0u;
    region.bufferImageHeight = 0u;
    region.imageSubresource.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    region.imageSubresource.mipLevel = 0u;
    region.imageSubresource.baseArrayLayer = 0u;
    region.imageSubresource.layerCount = 1u;
    region.imageExtent.width = width;
    region.imageExtent.height = height;
    region.imageExtent.depth = 1u;

    vkCmdCopyBufferToImage(
        cmd,
        stage_buf,
        img,
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        1u,
        &region
    );

    VkImageMemoryBarrier to_shader;
    memset(&to_shader, 0, sizeof(to_shader));
    to_shader.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER;
    to_shader.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
    to_shader.newLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
    to_shader.srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    to_shader.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    to_shader.image = img;
    to_shader.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    to_shader.subresourceRange.baseMipLevel = 0u;
    to_shader.subresourceRange.levelCount = 1u;
    to_shader.subresourceRange.baseArrayLayer = 0u;
    to_shader.subresourceRange.layerCount = 1u;
    to_shader.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
    to_shader.dstAccessMask = VK_ACCESS_SHADER_READ_BIT;

    vkCmdPipelineBarrier(
        cmd,
        VK_PIPELINE_STAGE_TRANSFER_BIT,
        VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
        0u,
        0u, NULL,
        0u, NULL,
        1u, &to_shader
    );
}

static bool submit_vk_async_texture_upload(
    VkBuffer stage_buf,
    VkDeviceMemory stage_mem,
    VkImage img,
    uint32_t width,
    uint32_t height,
    uint64_t retire_epoch
) {
    VkCommandBufferAllocateInfo cb_info;
    memset(&cb_info, 0, sizeof(cb_info));
    cb_info.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO;
    cb_info.commandPool = g_vk_cmd_pool;
    cb_info.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    cb_info.commandBufferCount = 1u;

    VkCommandBuffer cmd = VK_NULL_HANDLE;
    VkResult vr = vkAllocateCommandBuffers(g_vk_device, &cb_info, &cmd);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkAllocateCommandBuffers(texture upload) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    VkCommandBufferBeginInfo beg;
    memset(&beg, 0, sizeof(beg));
    beg.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
    beg.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    vr = vkBeginCommandBuffer(cmd, &beg);
    if (vr != VK_SUCCESS) {
        vkFreeCommandBuffers(g_vk_device, g_vk_cmd_pool, 1u, &cmd);
        return false;
    }

    record_vk_texture_upload_cmds(cmd, stage_buf, img, width, height);

    vr = vkEndCommandBuffer(cmd);
    if (vr != VK_SUCCESS) {
        vkFreeCommandBuffers(g_vk_device, g_vk_cmd_pool, 1u, &cmd);
        return false;
    }

    VkSubmitInfo submit;
    memset(&submit, 0, sizeof(submit));
    submit.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO;
    submit.commandBufferCount = 1u;
    submit.pCommandBuffers = &cmd;

    /* Submit asynchronously on g_vk_gfx_queue (same-queue submission order + transfer->fragment
     * barrier guarantees visibility to subsequent frame draws; frame fence guarantees safe free). */
    vr = vkQueueSubmit(g_vk_gfx_queue, 1u, &submit, VK_NULL_HANDLE);
    if (vr != VK_SUCCESS) {
        vkFreeCommandBuffers(g_vk_device, g_vk_cmd_pool, 1u, &cmd);
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): texture upload queue submit failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    AwareVkRetiredResource retired;
    memset(&retired, 0, sizeof(retired));
    retired.kind = AWARE_VK_RETIRE_STAGING;
    retired.retire_epoch = retire_epoch;
    retired.vbuf = stage_buf;
    retired.vmem = stage_mem;
    retired.upload_cmd = cmd;
    enqueue_vk_retired_resource(&retired);
    return true;
}

static bool enqueue_pending_vk_texture_upload(
    VkBuffer stage_buf,
    VkDeviceMemory stage_mem,
    VkImage img,
    uint32_t width,
    uint32_t height
) {
    if (g_vk_pending_upload_count == g_vk_pending_upload_cap) {
        size_t new_cap = (g_vk_pending_upload_cap == 0u) ? 32u : (g_vk_pending_upload_cap * 2u);
        AwareVkPendingUpload *grown = (AwareVkPendingUpload *)realloc(
            g_vk_pending_uploads,
            new_cap * sizeof(AwareVkPendingUpload)
        );
        if (grown == NULL) {
            /* Safe fallback under OOM: submit async immediately and retire on next frame fence. */
            return submit_vk_async_texture_upload(
                stage_buf,
                stage_mem,
                img,
                width,
                height,
                g_vk_frame_epoch + 1u
            );
        }
        g_vk_pending_uploads = grown;
        g_vk_pending_upload_cap = new_cap;
    }
    AwareVkPendingUpload *u = &g_vk_pending_uploads[g_vk_pending_upload_count++];
    u->stage_buf = stage_buf;
    u->stage_mem = stage_mem;
    u->image = img;
    u->width = width;
    u->height = height;
    return true;
}

static void flush_pending_vk_texture_uploads(VkCommandBuffer cmd, uint64_t retire_epoch) {
    for (size_t i = 0u; i < g_vk_pending_upload_count; ++i) {
        AwareVkPendingUpload *u = &g_vk_pending_uploads[i];
        record_vk_texture_upload_cmds(cmd, u->stage_buf, u->image, u->width, u->height);
        AwareVkRetiredResource retired;
        memset(&retired, 0, sizeof(retired));
        retired.kind = AWARE_VK_RETIRE_STAGING;
        retired.retire_epoch = retire_epoch;
        retired.vbuf = u->stage_buf;
        retired.vmem = u->stage_mem;
        enqueue_vk_retired_resource(&retired);
    }
    g_vk_pending_upload_count = 0u;
}

static bool cancel_pending_vk_texture_upload(VkImage img) {
    for (size_t i = 0u; i < g_vk_pending_upload_count; ++i) {
        if (g_vk_pending_uploads[i].image == img) {
            if (g_vk_device != VK_NULL_HANDLE) {
                if (g_vk_pending_uploads[i].stage_buf != VK_NULL_HANDLE) {
                    vkDestroyBuffer(g_vk_device, g_vk_pending_uploads[i].stage_buf, NULL);
                }
                if (g_vk_pending_uploads[i].stage_mem != VK_NULL_HANDLE) {
                    vkFreeMemory(g_vk_device, g_vk_pending_uploads[i].stage_mem, NULL);
                }
            }
            size_t last = g_vk_pending_upload_count - 1u;
            if (i != last) {
                g_vk_pending_uploads[i] = g_vk_pending_uploads[last];
            }
            g_vk_pending_upload_count = last;
            return true;
        }
    }
    return false;
}

static void free_pending_vk_texture_uploads(void) {
    if (g_vk_device != VK_NULL_HANDLE) {
        for (size_t i = 0u; i < g_vk_pending_upload_count; ++i) {
            if (g_vk_pending_uploads[i].stage_buf != VK_NULL_HANDLE) {
                vkDestroyBuffer(g_vk_device, g_vk_pending_uploads[i].stage_buf, NULL);
            }
            if (g_vk_pending_uploads[i].stage_mem != VK_NULL_HANDLE) {
                vkFreeMemory(g_vk_device, g_vk_pending_uploads[i].stage_mem, NULL);
            }
        }
    }
    free(g_vk_pending_uploads);
    g_vk_pending_uploads = NULL;
    g_vk_pending_upload_count = 0u;
    g_vk_pending_upload_cap = 0u;
}

static bool recreate_swapchain(void) {
    if (g_vk_device == VK_NULL_HANDLE) {
        return false;
    }
    vkDeviceWaitIdle(g_vk_device);
    g_vk_completed_epoch = g_vk_frame_epoch;
    flush_vk_retire_queue(false);
    destroy_swapchain_resources();
    g_vk_need_resize = false;
    return create_swapchain_and_framebuffers();
}

static void upload_vk_lights_for_frame(uint32_t frame_idx) {
    if (frame_idx >= AWARE_VK_MAX_FRAMES_IN_FLIGHT || g_vk_light_ubo_mapped[frame_idx] == NULL) {
        return;
    }
    AwareVkLightUbo ubo;
    memset(&ubo, 0, sizeof(ubo));
    ubo.dir_dir[0] = g_light_dir[0];
    ubo.dir_dir[1] = g_light_dir[1];
    ubo.dir_dir[2] = g_light_dir[2];
    ubo.dir_dir[3] = 0.0f;
    ubo.dir_color[0] = g_light_color[0];
    ubo.dir_color[1] = g_light_color[1];
    ubo.dir_color[2] = g_light_color[2];
    ubo.dir_color[3] = 0.0f;
    ubo.ambient_color[0] = g_ambient_color[0];
    ubo.ambient_color[1] = g_ambient_color[1];
    ubo.ambient_color[2] = g_ambient_color[2];
    ubo.ambient_color[3] = 0.0f;
    memcpy(ubo.pt_pos_radius, g_pt_pos_radius, sizeof(ubo.pt_pos_radius));
    memcpy(ubo.pt_color_intensity, g_pt_color_intensity, sizeof(ubo.pt_color_intensity));
    memcpy(ubo.light_vp, g_light_vp_mat, sizeof(ubo.light_vp));
    ubo.shadow_params[0] = g_shadows_enabled ? 1.0f : 0.0f;
    ubo.shadow_params[1] = g_shadow_bias;
    ubo.shadow_params[2] = 1.0f / (float)AWARE_GFX3D_SHADOW_MAP_SIZE;
    ubo.shadow_params[3] = 0.0f;
    memcpy(g_vk_light_ubo_mapped[frame_idx], &ubo, sizeof(ubo));
}

static VkFormat choose_shadow_depth_format(VkPhysicalDevice phys) {
    const VkFormat candidates[3] = {
        VK_FORMAT_D32_SFLOAT,
        VK_FORMAT_D32_SFLOAT_S8_UINT,
        VK_FORMAT_D24_UNORM_S8_UINT
    };
    const VkFormatFeatureFlags req =
        VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT;
    for (int i = 0; i < 3; ++i) {
        VkFormatProperties props;
        vkGetPhysicalDeviceFormatProperties(phys, candidates[i], &props);
        if ((props.optimalTilingFeatures & req) == req) {
            return candidates[i];
        }
    }
    return g_vk_depth_format;
}

static bool create_shadow_resources(void) {
    g_vk_shadow_format = choose_shadow_depth_format(g_vk_phys);

    VkImageCreateInfo img_info;
    memset(&img_info, 0, sizeof(img_info));
    img_info.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    img_info.imageType = VK_IMAGE_TYPE_2D;
    img_info.extent.width = (uint32_t)AWARE_GFX3D_SHADOW_MAP_SIZE;
    img_info.extent.height = (uint32_t)AWARE_GFX3D_SHADOW_MAP_SIZE;
    img_info.extent.depth = 1u;
    img_info.mipLevels = 1u;
    img_info.arrayLayers = 1u;
    img_info.format = g_vk_shadow_format;
    img_info.tiling = VK_IMAGE_TILING_OPTIMAL;
    img_info.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    img_info.usage = VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT;
    img_info.samples = VK_SAMPLE_COUNT_1_BIT;
    img_info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;

    VkResult vr = vkCreateImage(g_vk_device, &img_info, NULL, &g_vk_shadow_image);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateImage(shadow) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    VkMemoryRequirements req;
    vkGetImageMemoryRequirements(g_vk_device, g_vk_shadow_image, &req);
    uint32_t m_idx = find_memory_type(req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if (m_idx == UINT32_MAX) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): no device-local memory for shadow map\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return false;
    }

    VkMemoryAllocateInfo alloc_info;
    memset(&alloc_info, 0, sizeof(alloc_info));
    alloc_info.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    alloc_info.allocationSize = req.size;
    alloc_info.memoryTypeIndex = m_idx;

    vr = vkAllocateMemory(g_vk_device, &alloc_info, NULL, &g_vk_shadow_mem);
    if (vr != VK_SUCCESS) {
        return false;
    }
    vr = vkBindImageMemory(g_vk_device, g_vk_shadow_image, g_vk_shadow_mem, 0u);
    if (vr != VK_SUCCESS) {
        return false;
    }

    VkImageViewCreateInfo iv_info;
    memset(&iv_info, 0, sizeof(iv_info));
    iv_info.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
    iv_info.image = g_vk_shadow_image;
    iv_info.viewType = VK_IMAGE_VIEW_TYPE_2D;
    iv_info.format = g_vk_shadow_format;
    iv_info.subresourceRange.aspectMask = VK_IMAGE_ASPECT_DEPTH_BIT;
    iv_info.subresourceRange.baseMipLevel = 0u;
    iv_info.subresourceRange.levelCount = 1u;
    iv_info.subresourceRange.baseArrayLayer = 0u;
    iv_info.subresourceRange.layerCount = 1u;

    vr = vkCreateImageView(g_vk_device, &iv_info, NULL, &g_vk_shadow_view);
    if (vr != VK_SUCCESS) {
        return false;
    }

    VkSamplerCreateInfo samp_info;
    memset(&samp_info, 0, sizeof(samp_info));
    samp_info.sType = VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO;
    samp_info.magFilter = VK_FILTER_NEAREST;
    samp_info.minFilter = VK_FILTER_NEAREST;
    samp_info.mipmapMode = VK_SAMPLER_MIPMAP_MODE_NEAREST;
    samp_info.addressModeU = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER;
    samp_info.addressModeV = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER;
    samp_info.addressModeW = VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER;
    samp_info.minLod = 0.0f;
    samp_info.maxLod = 0.0f;
    samp_info.borderColor = VK_BORDER_COLOR_FLOAT_OPAQUE_WHITE;
    samp_info.unnormalizedCoordinates = VK_FALSE;

    vr = vkCreateSampler(g_vk_device, &samp_info, NULL, &g_vk_shadow_sampler);
    if (vr != VK_SUCCESS) {
        return false;
    }

    VkAttachmentDescription depth_att;
    memset(&depth_att, 0, sizeof(depth_att));
    depth_att.format = g_vk_shadow_format;
    depth_att.samples = VK_SAMPLE_COUNT_1_BIT;
    depth_att.loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR;
    depth_att.storeOp = VK_ATTACHMENT_STORE_OP_STORE;
    depth_att.stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE;
    depth_att.stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE;
    depth_att.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    depth_att.finalLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;

    VkAttachmentReference depth_ref;
    depth_ref.attachment = 0u;
    depth_ref.layout = VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL;

    VkSubpassDescription subpass;
    memset(&subpass, 0, sizeof(subpass));
    subpass.pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS;
    subpass.colorAttachmentCount = 0u;
    subpass.pDepthStencilAttachment = &depth_ref;

    VkSubpassDependency deps[2];
    memset(deps, 0, sizeof(deps));
    deps[0].srcSubpass = VK_SUBPASS_EXTERNAL;
    deps[0].dstSubpass = 0u;
    deps[0].srcStageMask = VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT;
    deps[0].dstStageMask = VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT;
    deps[0].srcAccessMask = VK_ACCESS_SHADER_READ_BIT;
    deps[0].dstAccessMask = VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
    deps[0].dependencyFlags = VK_DEPENDENCY_BY_REGION_BIT;

    deps[1].srcSubpass = 0u;
    deps[1].dstSubpass = VK_SUBPASS_EXTERNAL;
    deps[1].srcStageMask = VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT;
    deps[1].dstStageMask = VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT;
    deps[1].srcAccessMask = VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
    deps[1].dstAccessMask = VK_ACCESS_SHADER_READ_BIT;
    deps[1].dependencyFlags = VK_DEPENDENCY_BY_REGION_BIT;

    VkRenderPassCreateInfo rp_info;
    memset(&rp_info, 0, sizeof(rp_info));
    rp_info.sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO;
    rp_info.attachmentCount = 1u;
    rp_info.pAttachments = &depth_att;
    rp_info.subpassCount = 1u;
    rp_info.pSubpasses = &subpass;
    rp_info.dependencyCount = 2u;
    rp_info.pDependencies = deps;

    vr = vkCreateRenderPass(g_vk_device, &rp_info, NULL, &g_vk_shadow_render_pass);
    if (vr != VK_SUCCESS) {
        return false;
    }

    VkFramebufferCreateInfo fb_info;
    memset(&fb_info, 0, sizeof(fb_info));
    fb_info.sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO;
    fb_info.renderPass = g_vk_shadow_render_pass;
    fb_info.attachmentCount = 1u;
    fb_info.pAttachments = &g_vk_shadow_view;
    fb_info.width = (uint32_t)AWARE_GFX3D_SHADOW_MAP_SIZE;
    fb_info.height = (uint32_t)AWARE_GFX3D_SHADOW_MAP_SIZE;
    fb_info.layers = 1u;

    vr = vkCreateFramebuffer(g_vk_device, &fb_info, NULL, &g_vk_shadow_framebuffer);
    if (vr != VK_SUCCESS) {
        return false;
    }

    VkShaderModuleCreateInfo svs_info;
    memset(&svs_info, 0, sizeof(svs_info));
    svs_info.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO;
    svs_info.codeSize = sizeof(k_aware_vk_shadow_vert_spv);
    svs_info.pCode = k_aware_vk_shadow_vert_spv;

    VkShaderModule svs_mod = VK_NULL_HANDLE;
    vr = vkCreateShaderModule(g_vk_device, &svs_info, NULL, &svs_mod);
    if (vr != VK_SUCCESS) {
        return false;
    }

    VkPipelineShaderStageCreateInfo stage;
    memset(&stage, 0, sizeof(stage));
    stage.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
    stage.stage = VK_SHADER_STAGE_VERTEX_BIT;
    stage.module = svs_mod;
    stage.pName = "main";

    VkVertexInputBindingDescription binding;
    binding.binding = 0u;
    binding.stride = (uint32_t)(AWARE_GFX3D_VERTEX_STRIDE * sizeof(float));
    binding.inputRate = VK_VERTEX_INPUT_RATE_VERTEX;

    VkVertexInputAttributeDescription pos_attr;
    pos_attr.location = 0u;
    pos_attr.binding = 0u;
    pos_attr.format = VK_FORMAT_R32G32B32_SFLOAT;
    pos_attr.offset = 0u;

    VkPipelineVertexInputStateCreateInfo vi_info;
    memset(&vi_info, 0, sizeof(vi_info));
    vi_info.sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO;
    vi_info.vertexBindingDescriptionCount = 1u;
    vi_info.pVertexBindingDescriptions = &binding;
    vi_info.vertexAttributeDescriptionCount = 1u;
    vi_info.pVertexAttributeDescriptions = &pos_attr;

    VkPipelineInputAssemblyStateCreateInfo ia_info;
    memset(&ia_info, 0, sizeof(ia_info));
    ia_info.sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO;
    ia_info.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
    ia_info.primitiveRestartEnable = VK_FALSE;

    VkPipelineViewportStateCreateInfo vp_info;
    memset(&vp_info, 0, sizeof(vp_info));
    vp_info.sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO;
    vp_info.viewportCount = 1u;
    vp_info.scissorCount = 1u;

    VkPipelineRasterizationStateCreateInfo rs_info;
    memset(&rs_info, 0, sizeof(rs_info));
    rs_info.sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO;
    rs_info.depthClampEnable = VK_FALSE;
    rs_info.rasterizerDiscardEnable = VK_FALSE;
    rs_info.polygonMode = VK_POLYGON_MODE_FILL;
    rs_info.lineWidth = 1.0f;
    rs_info.cullMode = VK_CULL_MODE_BACK_BIT;
    /* Positive viewport height in shadow pass flips screen Y, so CLOCKWISE matches Y-up CCW. */
    rs_info.frontFace = VK_FRONT_FACE_CLOCKWISE;
    rs_info.depthBiasEnable = VK_FALSE;

    VkPipelineMultisampleStateCreateInfo ms_info;
    memset(&ms_info, 0, sizeof(ms_info));
    ms_info.sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO;
    ms_info.rasterizationSamples = VK_SAMPLE_COUNT_1_BIT;
    ms_info.sampleShadingEnable = VK_FALSE;

    VkPipelineDepthStencilStateCreateInfo ds_info;
    memset(&ds_info, 0, sizeof(ds_info));
    ds_info.sType = VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO;
    ds_info.depthTestEnable = VK_TRUE;
    ds_info.depthWriteEnable = VK_TRUE;
    ds_info.depthCompareOp = VK_COMPARE_OP_LESS;
    ds_info.depthBoundsTestEnable = VK_FALSE;
    ds_info.stencilTestEnable = VK_FALSE;

    VkPipelineColorBlendStateCreateInfo cb_info;
    memset(&cb_info, 0, sizeof(cb_info));
    cb_info.sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO;
    cb_info.attachmentCount = 0u;

    VkDynamicState dyn_states[2] = { VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR };
    VkPipelineDynamicStateCreateInfo dyn_info;
    memset(&dyn_info, 0, sizeof(dyn_info));
    dyn_info.sType = VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO;
    dyn_info.dynamicStateCount = 2u;
    dyn_info.pDynamicStates = dyn_states;

    VkPushConstantRange pc_range;
    pc_range.stageFlags = VK_SHADER_STAGE_VERTEX_BIT;
    pc_range.offset = 0u;
    pc_range.size = (uint32_t)(16u * sizeof(float));

    VkPipelineLayoutCreateInfo pl_info;
    memset(&pl_info, 0, sizeof(pl_info));
    pl_info.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO;
    pl_info.setLayoutCount = 0u;
    pl_info.pushConstantRangeCount = 1u;
    pl_info.pPushConstantRanges = &pc_range;

    vr = vkCreatePipelineLayout(g_vk_device, &pl_info, NULL, &g_vk_shadow_pipeline_layout);
    if (vr != VK_SUCCESS) {
        vkDestroyShaderModule(g_vk_device, svs_mod, NULL);
        return false;
    }

    VkGraphicsPipelineCreateInfo gp_info;
    memset(&gp_info, 0, sizeof(gp_info));
    gp_info.sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO;
    gp_info.stageCount = 1u;
    gp_info.pStages = &stage;
    gp_info.pVertexInputState = &vi_info;
    gp_info.pInputAssemblyState = &ia_info;
    gp_info.pViewportState = &vp_info;
    gp_info.pRasterizationState = &rs_info;
    gp_info.pMultisampleState = &ms_info;
    gp_info.pDepthStencilState = &ds_info;
    gp_info.pColorBlendState = &cb_info;
    gp_info.pDynamicState = &dyn_info;
    gp_info.layout = g_vk_shadow_pipeline_layout;
    gp_info.renderPass = g_vk_shadow_render_pass;
    gp_info.subpass = 0u;

    vr = vkCreateGraphicsPipelines(g_vk_device, VK_NULL_HANDLE, 1u, &gp_info, NULL, &g_vk_shadow_pipeline);
    vkDestroyShaderModule(g_vk_device, svs_mod, NULL);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateGraphicsPipelines(shadow) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }
    g_vk_shadow_layout_ready = false;
    return true;
}

static bool create_texture_descriptor_infra(void) {
    VkDescriptorSetLayoutBinding sampler_binding;
    memset(&sampler_binding, 0, sizeof(sampler_binding));
    sampler_binding.binding = 0u;
    sampler_binding.descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
    sampler_binding.descriptorCount = 1u;
    sampler_binding.stageFlags = VK_SHADER_STAGE_FRAGMENT_BIT;

    VkDescriptorSetLayoutCreateInfo dsl_info;
    memset(&dsl_info, 0, sizeof(dsl_info));
    dsl_info.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO;
    dsl_info.bindingCount = 1u;
    dsl_info.pBindings = &sampler_binding;

    VkResult vr = vkCreateDescriptorSetLayout(g_vk_device, &dsl_info, NULL, &g_vk_desc_layout);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateDescriptorSetLayout(texture) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    VkDescriptorSetLayoutBinding light_bindings[2];
    memset(light_bindings, 0, sizeof(light_bindings));
    light_bindings[0].binding = 0u;
    light_bindings[0].descriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER;
    light_bindings[0].descriptorCount = 1u;
    light_bindings[0].stageFlags = VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT;
    light_bindings[1].binding = 1u;
    light_bindings[1].descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
    light_bindings[1].descriptorCount = 1u;
    light_bindings[1].stageFlags = VK_SHADER_STAGE_FRAGMENT_BIT;

    VkDescriptorSetLayoutCreateInfo ldsl_info;
    memset(&ldsl_info, 0, sizeof(ldsl_info));
    ldsl_info.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO;
    ldsl_info.bindingCount = 2u;
    ldsl_info.pBindings = light_bindings;

    vr = vkCreateDescriptorSetLayout(g_vk_device, &ldsl_info, NULL, &g_vk_light_desc_layout);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateDescriptorSetLayout(lights) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    /* Extra headroom so deferred texture descriptor frees never starve same-frame create/destroy churn. */
    uint32_t tex_pool_cap = (uint32_t)(AWARE_GFX3D_MAX_TEXTURES + 1) * (uint32_t)(AWARE_VK_MAX_FRAMES_IN_FLIGHT + 2);
    VkDescriptorPoolSize pool_sizes[2];
    pool_sizes[0].type = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
    pool_sizes[0].descriptorCount = tex_pool_cap + (uint32_t)AWARE_VK_MAX_FRAMES_IN_FLIGHT;
    pool_sizes[1].type = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER;
    pool_sizes[1].descriptorCount = (uint32_t)AWARE_VK_MAX_FRAMES_IN_FLIGHT;

    VkDescriptorPoolCreateInfo dp_info;
    memset(&dp_info, 0, sizeof(dp_info));
    dp_info.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO;
    dp_info.flags = VK_DESCRIPTOR_POOL_CREATE_FREE_DESCRIPTOR_SET_BIT;
    dp_info.maxSets = tex_pool_cap + (uint32_t)AWARE_VK_MAX_FRAMES_IN_FLIGHT;
    dp_info.poolSizeCount = 2u;
    dp_info.pPoolSizes = pool_sizes;

    vr = vkCreateDescriptorPool(g_vk_device, &dp_info, NULL, &g_vk_desc_pool);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateDescriptorPool failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    for (uint32_t i = 0u; i < AWARE_VK_MAX_FRAMES_IN_FLIGHT; ++i) {
        VkBufferCreateInfo b_info;
        memset(&b_info, 0, sizeof(b_info));
        b_info.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO;
        b_info.size = (VkDeviceSize)sizeof(AwareVkLightUbo);
        b_info.usage = VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT;
        b_info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;

        vr = vkCreateBuffer(g_vk_device, &b_info, NULL, &g_vk_light_ubos[i]);
        if (vr != VK_SUCCESS) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): vkCreateBuffer(light UBO %u) failed (VkResult=%d)\n",
                __FILE__,
                __LINE__,
                i,
                (int)vr
            );
            fflush(stderr);
            return false;
        }

        VkMemoryRequirements req;
        vkGetBufferMemoryRequirements(g_vk_device, g_vk_light_ubos[i], &req);
        uint32_t m_idx = find_memory_type(
            req.memoryTypeBits,
            VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT
        );
        if (m_idx == UINT32_MAX) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): no host-visible coherent memory for light UBO\n",
                __FILE__,
                __LINE__
            );
            fflush(stderr);
            return false;
        }

        VkMemoryAllocateInfo a_info;
        memset(&a_info, 0, sizeof(a_info));
        a_info.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
        a_info.allocationSize = req.size;
        a_info.memoryTypeIndex = m_idx;

        vr = vkAllocateMemory(g_vk_device, &a_info, NULL, &g_vk_light_ubo_mems[i]);
        if (vr != VK_SUCCESS) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): vkAllocateMemory(light UBO %u) failed (VkResult=%d)\n",
                __FILE__,
                __LINE__,
                i,
                (int)vr
            );
            fflush(stderr);
            return false;
        }

        vr = vkBindBufferMemory(g_vk_device, g_vk_light_ubos[i], g_vk_light_ubo_mems[i], 0u);
        if (vr != VK_SUCCESS) {
            return false;
        }

        vr = vkMapMemory(
            g_vk_device,
            g_vk_light_ubo_mems[i],
            0u,
            (VkDeviceSize)sizeof(AwareVkLightUbo),
            0u,
            &g_vk_light_ubo_mapped[i]
        );
        if (vr != VK_SUCCESS || g_vk_light_ubo_mapped[i] == NULL) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): vkMapMemory(light UBO %u) failed (VkResult=%d)\n",
                __FILE__,
                __LINE__,
                i,
                (int)vr
            );
            fflush(stderr);
            return false;
        }

        VkDescriptorSetAllocateInfo ds_alloc;
        memset(&ds_alloc, 0, sizeof(ds_alloc));
        ds_alloc.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO;
        ds_alloc.descriptorPool = g_vk_desc_pool;
        ds_alloc.descriptorSetCount = 1u;
        ds_alloc.pSetLayouts = &g_vk_light_desc_layout;

        vr = vkAllocateDescriptorSets(g_vk_device, &ds_alloc, &g_vk_light_desc_sets[i]);
        if (vr != VK_SUCCESS) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): vkAllocateDescriptorSets(light UBO %u) failed (VkResult=%d)\n",
                __FILE__,
                __LINE__,
                i,
                (int)vr
            );
            fflush(stderr);
            return false;
        }

        VkDescriptorBufferInfo buf_desc;
        buf_desc.buffer = g_vk_light_ubos[i];
        buf_desc.offset = 0u;
        buf_desc.range = (VkDeviceSize)sizeof(AwareVkLightUbo);

        VkDescriptorImageInfo shadow_desc;
        shadow_desc.sampler = g_vk_shadow_sampler;
        shadow_desc.imageView = g_vk_shadow_view;
        shadow_desc.imageLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;

        VkWriteDescriptorSet writes[2];
        memset(writes, 0, sizeof(writes));
        writes[0].sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET;
        writes[0].dstSet = g_vk_light_desc_sets[i];
        writes[0].dstBinding = 0u;
        writes[0].dstArrayElement = 0u;
        writes[0].descriptorCount = 1u;
        writes[0].descriptorType = VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER;
        writes[0].pBufferInfo = &buf_desc;

        writes[1].sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET;
        writes[1].dstSet = g_vk_light_desc_sets[i];
        writes[1].dstBinding = 1u;
        writes[1].dstArrayElement = 0u;
        writes[1].descriptorCount = 1u;
        writes[1].descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
        writes[1].pImageInfo = &shadow_desc;
        vkUpdateDescriptorSets(g_vk_device, 2u, writes, 0u, NULL);
    }

    VkSamplerCreateInfo samp_info;
    memset(&samp_info, 0, sizeof(samp_info));
    samp_info.sType = VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO;
    samp_info.magFilter = VK_FILTER_LINEAR;
    samp_info.minFilter = VK_FILTER_LINEAR;
    samp_info.mipmapMode = VK_SAMPLER_MIPMAP_MODE_LINEAR;
    samp_info.addressModeU = VK_SAMPLER_ADDRESS_MODE_REPEAT;
    samp_info.addressModeV = VK_SAMPLER_ADDRESS_MODE_REPEAT;
    samp_info.addressModeW = VK_SAMPLER_ADDRESS_MODE_REPEAT;
    samp_info.minLod = 0.0f;
    samp_info.maxLod = 0.0f;
    samp_info.borderColor = VK_BORDER_COLOR_INT_OPAQUE_WHITE;
    samp_info.unnormalizedCoordinates = VK_FALSE;

    vr = vkCreateSampler(g_vk_device, &samp_info, NULL, &g_vk_sampler);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateSampler failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }
    return true;
}

static bool create_graphics_pipeline(void) {
    VkShaderModuleCreateInfo vs_info;
    memset(&vs_info, 0, sizeof(vs_info));
    vs_info.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO;
    vs_info.codeSize = sizeof(k_aware_vk_vert_spv);
    vs_info.pCode = k_aware_vk_vert_spv;

    VkShaderModule vs_mod = VK_NULL_HANDLE;
    VkResult vr = vkCreateShaderModule(g_vk_device, &vs_info, NULL, &vs_mod);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateShaderModule(vertex) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    VkShaderModuleCreateInfo fs_info;
    memset(&fs_info, 0, sizeof(fs_info));
    fs_info.sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO;
    fs_info.codeSize = sizeof(k_aware_vk_frag_spv);
    fs_info.pCode = k_aware_vk_frag_spv;

    VkShaderModule fs_mod = VK_NULL_HANDLE;
    vr = vkCreateShaderModule(g_vk_device, &fs_info, NULL, &fs_mod);
    if (vr != VK_SUCCESS) {
        vkDestroyShaderModule(g_vk_device, vs_mod, NULL);
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateShaderModule(fragment) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    VkPipelineShaderStageCreateInfo stages[2];
    memset(stages, 0, sizeof(stages));
    stages[0].sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
    stages[0].stage = VK_SHADER_STAGE_VERTEX_BIT;
    stages[0].module = vs_mod;
    stages[0].pName = "main";

    stages[1].sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
    stages[1].stage = VK_SHADER_STAGE_FRAGMENT_BIT;
    stages[1].module = fs_mod;
    stages[1].pName = "main";

    VkVertexInputBindingDescription binding;
    binding.binding = 0u;
    binding.stride = (uint32_t)(AWARE_GFX3D_VERTEX_STRIDE * sizeof(float));
    binding.inputRate = VK_VERTEX_INPUT_RATE_VERTEX;

    VkVertexInputAttributeDescription attrs[4];
    attrs[0].location = 0u;
    attrs[0].binding = 0u;
    attrs[0].format = VK_FORMAT_R32G32B32_SFLOAT;
    attrs[0].offset = 0u;

    attrs[1].location = 1u;
    attrs[1].binding = 0u;
    attrs[1].format = VK_FORMAT_R32G32B32_SFLOAT;
    attrs[1].offset = (uint32_t)(3u * sizeof(float));

    attrs[2].location = 2u;
    attrs[2].binding = 0u;
    attrs[2].format = VK_FORMAT_R32G32B32_SFLOAT;
    attrs[2].offset = (uint32_t)(6u * sizeof(float));

    attrs[3].location = 3u;
    attrs[3].binding = 0u;
    attrs[3].format = VK_FORMAT_R32G32_SFLOAT;
    attrs[3].offset = (uint32_t)(9u * sizeof(float));

    VkPipelineVertexInputStateCreateInfo vi_info;
    memset(&vi_info, 0, sizeof(vi_info));
    vi_info.sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO;
    vi_info.vertexBindingDescriptionCount = 1u;
    vi_info.pVertexBindingDescriptions = &binding;
    vi_info.vertexAttributeDescriptionCount = 4u;
    vi_info.pVertexAttributeDescriptions = attrs;

    VkPipelineInputAssemblyStateCreateInfo ia_info;
    memset(&ia_info, 0, sizeof(ia_info));
    ia_info.sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO;
    ia_info.topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST;
    ia_info.primitiveRestartEnable = VK_FALSE;

    VkPipelineViewportStateCreateInfo vp_info;
    memset(&vp_info, 0, sizeof(vp_info));
    vp_info.sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO;
    vp_info.viewportCount = 1u;
    vp_info.scissorCount = 1u;

    VkPipelineRasterizationStateCreateInfo rs_info;
    memset(&rs_info, 0, sizeof(rs_info));
    rs_info.sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO;
    rs_info.depthClampEnable = VK_FALSE;
    rs_info.rasterizerDiscardEnable = VK_FALSE;
    rs_info.polygonMode = VK_POLYGON_MODE_FILL;
    rs_info.lineWidth = 1.0f;
    rs_info.cullMode = VK_CULL_MODE_BACK_BIT;
    rs_info.frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE;
    rs_info.depthBiasEnable = VK_FALSE;

    VkPipelineMultisampleStateCreateInfo ms_info;
    memset(&ms_info, 0, sizeof(ms_info));
    ms_info.sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO;
    ms_info.rasterizationSamples = VK_SAMPLE_COUNT_1_BIT;
    ms_info.sampleShadingEnable = VK_FALSE;

    VkPipelineDepthStencilStateCreateInfo ds_info;
    memset(&ds_info, 0, sizeof(ds_info));
    ds_info.sType = VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO;
    ds_info.depthTestEnable = VK_TRUE;
    ds_info.depthWriteEnable = VK_TRUE;
    ds_info.depthCompareOp = VK_COMPARE_OP_LESS;
    ds_info.depthBoundsTestEnable = VK_FALSE;
    ds_info.stencilTestEnable = VK_FALSE;

    VkPipelineColorBlendAttachmentState cb_att;
    memset(&cb_att, 0, sizeof(cb_att));
    cb_att.colorWriteMask =
        VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT |
        VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT;
    cb_att.blendEnable = VK_FALSE;

    VkPipelineColorBlendStateCreateInfo cb_info;
    memset(&cb_info, 0, sizeof(cb_info));
    cb_info.sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO;
    cb_info.logicOpEnable = VK_FALSE;
    cb_info.attachmentCount = 1u;
    cb_info.pAttachments = &cb_att;

    VkDynamicState dyn_states[2] = { VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR };
    VkPipelineDynamicStateCreateInfo dyn_info;
    memset(&dyn_info, 0, sizeof(dyn_info));
    dyn_info.sType = VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO;
    dyn_info.dynamicStateCount = 2u;
    dyn_info.pDynamicStates = dyn_states;

    VkPushConstantRange pc_range;
    pc_range.stageFlags = VK_SHADER_STAGE_VERTEX_BIT;
    pc_range.offset = 0u;
    pc_range.size = (uint32_t)sizeof(AwareVkPushConstants);

    VkDescriptorSetLayout set_layouts[2] = { g_vk_desc_layout, g_vk_light_desc_layout };
    VkPipelineLayoutCreateInfo pl_info;
    memset(&pl_info, 0, sizeof(pl_info));
    pl_info.sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO;
    pl_info.setLayoutCount = 2u;
    pl_info.pSetLayouts = set_layouts;
    pl_info.pushConstantRangeCount = 1u;
    pl_info.pPushConstantRanges = &pc_range;

    vr = vkCreatePipelineLayout(g_vk_device, &pl_info, NULL, &g_vk_pipeline_layout);
    if (vr != VK_SUCCESS) {
        vkDestroyShaderModule(g_vk_device, vs_mod, NULL);
        vkDestroyShaderModule(g_vk_device, fs_mod, NULL);
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreatePipelineLayout failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    VkGraphicsPipelineCreateInfo gp_info;
    memset(&gp_info, 0, sizeof(gp_info));
    gp_info.sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO;
    gp_info.stageCount = 2u;
    gp_info.pStages = stages;
    gp_info.pVertexInputState = &vi_info;
    gp_info.pInputAssemblyState = &ia_info;
    gp_info.pViewportState = &vp_info;
    gp_info.pRasterizationState = &rs_info;
    gp_info.pMultisampleState = &ms_info;
    gp_info.pDepthStencilState = &ds_info;
    gp_info.pColorBlendState = &cb_info;
    gp_info.pDynamicState = &dyn_info;
    gp_info.layout = g_vk_pipeline_layout;
    gp_info.renderPass = g_vk_render_pass;
    gp_info.subpass = 0u;

    vr = vkCreateGraphicsPipelines(g_vk_device, VK_NULL_HANDLE, 1u, &gp_info, NULL, &g_vk_pipeline);
    vkDestroyShaderModule(g_vk_device, vs_mod, NULL);
    vkDestroyShaderModule(g_vk_device, fs_mod, NULL);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateGraphicsPipelines failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }
    return true;
}

static bool create_buffer_and_upload(
    VkDeviceSize size,
    VkBufferUsageFlags usage,
    const void *src_data,
    VkBuffer *out_buf,
    VkDeviceMemory *out_mem
) {
    VkBufferCreateInfo buf_info;
    memset(&buf_info, 0, sizeof(buf_info));
    buf_info.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO;
    buf_info.size = size;
    buf_info.usage = usage;
    buf_info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;

    VkResult vr = vkCreateBuffer(g_vk_device, &buf_info, NULL, out_buf);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateBuffer failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    VkMemoryRequirements mem_req;
    vkGetBufferMemoryRequirements(g_vk_device, *out_buf, &mem_req);
    uint32_t mem_idx = find_memory_type(
        mem_req.memoryTypeBits,
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT
    );
    if (mem_idx == UINT32_MAX) {
        vkDestroyBuffer(g_vk_device, *out_buf, NULL);
        *out_buf = VK_NULL_HANDLE;
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): no host-visible coherent memory type for buffer\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return false;
    }

    VkMemoryAllocateInfo alloc_info;
    memset(&alloc_info, 0, sizeof(alloc_info));
    alloc_info.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    alloc_info.allocationSize = mem_req.size;
    alloc_info.memoryTypeIndex = mem_idx;

    vr = vkAllocateMemory(g_vk_device, &alloc_info, NULL, out_mem);
    if (vr != VK_SUCCESS) {
        vkDestroyBuffer(g_vk_device, *out_buf, NULL);
        *out_buf = VK_NULL_HANDLE;
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkAllocateMemory failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    vr = vkBindBufferMemory(g_vk_device, *out_buf, *out_mem, 0u);
    if (vr != VK_SUCCESS) {
        vkFreeMemory(g_vk_device, *out_mem, NULL);
        vkDestroyBuffer(g_vk_device, *out_buf, NULL);
        *out_mem = VK_NULL_HANDLE;
        *out_buf = VK_NULL_HANDLE;
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkBindBufferMemory failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }

    void *mapped = NULL;
    vr = vkMapMemory(g_vk_device, *out_mem, 0u, size, 0u, &mapped);
    if (vr != VK_SUCCESS || mapped == NULL) {
        vkFreeMemory(g_vk_device, *out_mem, NULL);
        vkDestroyBuffer(g_vk_device, *out_buf, NULL);
        *out_mem = VK_NULL_HANDLE;
        *out_buf = VK_NULL_HANDLE;
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkMapMemory failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return false;
    }
    memcpy(mapped, src_data, (size_t)size);
    vkUnmapMemory(g_vk_device, *out_mem);
    return true;
}

static void destroy_all_meshes(void) {
    for (int i = 0; i < AWARE_GFX3D_MAX_MESHES; ++i) {
        if (g_vk_meshes[i].active) {
            if (g_vk_device != VK_NULL_HANDLE) {
                if (g_vk_meshes[i].ibuf != VK_NULL_HANDLE) {
                    vkDestroyBuffer(g_vk_device, g_vk_meshes[i].ibuf, NULL);
                }
                if (g_vk_meshes[i].imem != VK_NULL_HANDLE) {
                    vkFreeMemory(g_vk_device, g_vk_meshes[i].imem, NULL);
                }
                if (g_vk_meshes[i].vbuf != VK_NULL_HANDLE) {
                    vkDestroyBuffer(g_vk_device, g_vk_meshes[i].vbuf, NULL);
                }
                if (g_vk_meshes[i].vmem != VK_NULL_HANDLE) {
                    vkFreeMemory(g_vk_device, g_vk_meshes[i].vmem, NULL);
                }
            }
            memset(&g_vk_meshes[i], 0, sizeof(g_vk_meshes[i]));
        }
    }
}

static void destroy_vk_texture_slot(AwareVkTextureSlot *slot) {
    if (g_vk_device != VK_NULL_HANDLE) {
        if (slot->desc_set != VK_NULL_HANDLE && g_vk_desc_pool != VK_NULL_HANDLE) {
            vkFreeDescriptorSets(g_vk_device, g_vk_desc_pool, 1u, &slot->desc_set);
        }
        if (slot->view != VK_NULL_HANDLE) {
            vkDestroyImageView(g_vk_device, slot->view, NULL);
        }
        if (slot->image != VK_NULL_HANDLE) {
            vkDestroyImage(g_vk_device, slot->image, NULL);
        }
        if (slot->memory != VK_NULL_HANDLE) {
            vkFreeMemory(g_vk_device, slot->memory, NULL);
        }
    }
    memset(slot, 0, sizeof(*slot));
}

static void destroy_all_textures(void) {
    for (int i = 0; i <= AWARE_GFX3D_MAX_TEXTURES; ++i) {
        if (g_vk_textures[i].active) {
            destroy_vk_texture_slot(&g_vk_textures[i]);
        }
    }
    g_vk_bound_texture = 0;
}

static bool create_vk_texture_from_rgba(
    const uint8_t *pixels,
    uint32_t width,
    uint32_t height,
    AwareVkTextureSlot *out_slot
) {
    VkDeviceSize byte_size = (VkDeviceSize)width * (VkDeviceSize)height * 4u;
    VkBuffer stage_buf = VK_NULL_HANDLE;
    VkDeviceMemory stage_mem = VK_NULL_HANDLE;
    if (!create_buffer_and_upload(
            byte_size,
            VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
            pixels,
            &stage_buf,
            &stage_mem
        )) {
        return false;
    }

    VkImage img = VK_NULL_HANDLE;
    VkDeviceMemory img_mem = VK_NULL_HANDLE;
    VkImageView img_view = VK_NULL_HANDLE;
    VkDescriptorSet desc_set = VK_NULL_HANDLE;

    VkImageCreateInfo img_info;
    memset(&img_info, 0, sizeof(img_info));
    img_info.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    img_info.imageType = VK_IMAGE_TYPE_2D;
    img_info.extent.width = width;
    img_info.extent.height = height;
    img_info.extent.depth = 1u;
    img_info.mipLevels = 1u;
    img_info.arrayLayers = 1u;
    img_info.format = VK_FORMAT_R8G8B8A8_UNORM;
    img_info.tiling = VK_IMAGE_TILING_OPTIMAL;
    img_info.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    img_info.usage = VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_SAMPLED_BIT;
    img_info.samples = VK_SAMPLE_COUNT_1_BIT;
    img_info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;

    VkResult vr = vkCreateImage(g_vk_device, &img_info, NULL, &img);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateImage(texture) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        goto fail;
    }

    VkMemoryRequirements mem_req;
    vkGetImageMemoryRequirements(g_vk_device, img, &mem_req);
    uint32_t mem_idx = find_memory_type(mem_req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if (mem_idx == UINT32_MAX) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): no device-local memory type for texture\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        goto fail;
    }

    VkMemoryAllocateInfo alloc_info;
    memset(&alloc_info, 0, sizeof(alloc_info));
    alloc_info.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    alloc_info.allocationSize = mem_req.size;
    alloc_info.memoryTypeIndex = mem_idx;

    vr = vkAllocateMemory(g_vk_device, &alloc_info, NULL, &img_mem);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkAllocateMemory(texture) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        goto fail;
    }

    vr = vkBindImageMemory(g_vk_device, img, img_mem, 0u);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkBindImageMemory(texture) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        goto fail;
    }

    VkImageViewCreateInfo iv_info;
    memset(&iv_info, 0, sizeof(iv_info));
    iv_info.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
    iv_info.image = img;
    iv_info.viewType = VK_IMAGE_VIEW_TYPE_2D;
    iv_info.format = VK_FORMAT_R8G8B8A8_UNORM;
    iv_info.subresourceRange.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
    iv_info.subresourceRange.baseMipLevel = 0u;
    iv_info.subresourceRange.levelCount = 1u;
    iv_info.subresourceRange.baseArrayLayer = 0u;
    iv_info.subresourceRange.layerCount = 1u;

    vr = vkCreateImageView(g_vk_device, &iv_info, NULL, &img_view);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateImageView(texture) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        goto fail;
    }

    VkDescriptorSetAllocateInfo ds_alloc;
    memset(&ds_alloc, 0, sizeof(ds_alloc));
    ds_alloc.sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO;
    ds_alloc.descriptorPool = g_vk_desc_pool;
    ds_alloc.descriptorSetCount = 1u;
    ds_alloc.pSetLayouts = &g_vk_desc_layout;

    vr = vkAllocateDescriptorSets(g_vk_device, &ds_alloc, &desc_set);
    if (vr == VK_ERROR_OUT_OF_POOL_MEMORY || vr == VK_ERROR_FRAGMENTED_POOL) {
        flush_vk_retire_queue(false);
        vr = vkAllocateDescriptorSets(g_vk_device, &ds_alloc, &desc_set);
        if ((vr == VK_ERROR_OUT_OF_POOL_MEMORY || vr == VK_ERROR_FRAGMENTED_POOL) &&
            !g_vk_in_frame && g_vk_retire_count > 0u) {
            vkDeviceWaitIdle(g_vk_device);
            g_vk_completed_epoch = g_vk_frame_epoch;
            flush_vk_retire_queue(true);
            vr = vkAllocateDescriptorSets(g_vk_device, &ds_alloc, &desc_set);
        }
    }
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkAllocateDescriptorSets(texture) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        goto fail;
    }

    VkDescriptorImageInfo dimg;
    dimg.sampler = g_vk_sampler;
    dimg.imageView = img_view;
    dimg.imageLayout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;

    VkWriteDescriptorSet wds;
    memset(&wds, 0, sizeof(wds));
    wds.sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET;
    wds.dstSet = desc_set;
    wds.dstBinding = 0u;
    wds.dstArrayElement = 0u;
    wds.descriptorCount = 1u;
    wds.descriptorType = VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER;
    wds.pImageInfo = &dimg;
    vkUpdateDescriptorSets(g_vk_device, 1u, &wds, 0u, NULL);

    /* Schedule async staging upload with zero vkQueueWaitIdle stalls:
     * - Out-of-frame: batched into the next begin_frame() command buffer before vkCmdBeginRenderPass.
     * - Mid-frame (render pass active): submitted async on g_vk_gfx_queue before end_frame() submits
     *   the frame command buffer; staging buffer & upload cmd retire after this frame's fence completes. */
    if (!g_vk_in_frame) {
        if (!enqueue_pending_vk_texture_upload(stage_buf, stage_mem, img, width, height)) {
            goto fail;
        }
    } else {
        if (!submit_vk_async_texture_upload(
                stage_buf,
                stage_mem,
                img,
                width,
                height,
                g_vk_frame_epoch + 1u
            )) {
            goto fail;
        }
    }
    stage_buf = VK_NULL_HANDLE;
    stage_mem = VK_NULL_HANDLE;

    out_slot->active = true;
    out_slot->image = img;
    out_slot->memory = img_mem;
    out_slot->view = img_view;
    out_slot->desc_set = desc_set;
    out_slot->width = width;
    out_slot->height = height;
    return true;

fail:
    if (desc_set != VK_NULL_HANDLE && g_vk_desc_pool != VK_NULL_HANDLE) {
        vkFreeDescriptorSets(g_vk_device, g_vk_desc_pool, 1u, &desc_set);
    }
    if (img_view != VK_NULL_HANDLE) {
        vkDestroyImageView(g_vk_device, img_view, NULL);
    }
    if (img != VK_NULL_HANDLE) {
        vkDestroyImage(g_vk_device, img, NULL);
    }
    if (img_mem != VK_NULL_HANDLE) {
        vkFreeMemory(g_vk_device, img_mem, NULL);
    }
    if (stage_buf != VK_NULL_HANDLE) {
        vkDestroyBuffer(g_vk_device, stage_buf, NULL);
    }
    if (stage_mem != VK_NULL_HANDLE) {
        vkFreeMemory(g_vk_device, stage_mem, NULL);
    }
    return false;
}

/* === Public Zone 1 C-FFI Functions === */

int64_t aware_gfx3d_open(AwareString title, int64_t width, int64_t height) {
    if (g_vk_initialized || g_vk_instance != VK_NULL_HANDLE || g_vk_window != NULL) {
        aware_gfx3d_close();
    }

    if (!SDL_WasInit(SDL_INIT_VIDEO)) {
        if (!SDL_Init(SDL_INIT_VIDEO)) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): SDL_Init(VIDEO) failed: %s\n",
                __FILE__,
                __LINE__,
                SDL_GetError()
            );
            fflush(stderr);
            return 0;
        }
    }

    uint32_t loader_ver = VK_API_VERSION_1_0;
    if (vkEnumerateInstanceVersion(&loader_ver) == VK_SUCCESS) {
        if (loader_ver < VK_API_VERSION_1_4) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): Vulkan loader version is %u.%u.%u (requires Vulkan 1.4)\n",
                __FILE__,
                __LINE__,
                VK_API_VERSION_MAJOR(loader_ver),
                VK_API_VERSION_MINOR(loader_ver),
                VK_API_VERSION_PATCH(loader_ver)
            );
            fflush(stderr);
            return 0;
        }
    }

    int w = (width > 0 && width <= 16384) ? (int)width : 800;
    int h = (height > 0 && height <= 16384) ? (int)height : 600;
    g_fb_width = w;
    g_fb_height = h;
    char title_buf[256];
    const char *win_title =
        (title.len > 0u) ? vk_cstr_view(title, title_buf, sizeof(title_buf)) : "Aware 3D (Vulkan 1.4)";

    g_vk_headless = false;
    g_vk_window = SDL_CreateWindow(
        win_title,
        w,
        h,
        SDL_WINDOW_VULKAN | SDL_WINDOW_RESIZABLE
    );

    Uint32 sdl_ext_count = 0u;
    const char *const *sdl_exts = NULL;
    if (g_vk_window != NULL) {
        sdl_exts = SDL_Vulkan_GetInstanceExtensions(&sdl_ext_count);
    }

    const char *inst_exts[16];
    uint32_t inst_ext_count = 0u;

    if (g_vk_window != NULL && sdl_exts != NULL && sdl_ext_count > 0u) {
        for (Uint32 i = 0u; i < sdl_ext_count && inst_ext_count < 16u; ++i) {
            inst_exts[inst_ext_count++] = sdl_exts[i];
        }
    } else if (
        has_instance_extension(VK_KHR_SURFACE_EXTENSION_NAME) &&
        has_instance_extension("VK_EXT_headless_surface")
    ) {
        g_vk_headless = true;
        inst_exts[inst_ext_count++] = VK_KHR_SURFACE_EXTENSION_NAME;
        inst_exts[inst_ext_count++] = "VK_EXT_headless_surface";
    } else {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): SDL_CreateWindow(VULKAN)/SDL_Vulkan_GetInstanceExtensions failed (%s) and VK_EXT_headless_surface is unavailable\n",
            __FILE__,
            __LINE__,
            SDL_GetError()
        );
        fflush(stderr);
        aware_gfx3d_close();
        return 0;
    }

    VkApplicationInfo app_info;
    memset(&app_info, 0, sizeof(app_info));
    app_info.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
    app_info.pApplicationName = win_title;
    app_info.applicationVersion = VK_MAKE_VERSION(1, 0, 0);
    app_info.pEngineName = "Aware gfx3d Vulkan 1.4";
    app_info.engineVersion = VK_MAKE_VERSION(0, 24, 0);
    app_info.apiVersion = VK_API_VERSION_1_4;

    VkInstanceCreateInfo ic_info;
    memset(&ic_info, 0, sizeof(ic_info));
    ic_info.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
    ic_info.pApplicationInfo = &app_info;
    ic_info.enabledExtensionCount = inst_ext_count;
    ic_info.ppEnabledExtensionNames = inst_exts;

    VkResult vr = vkCreateInstance(&ic_info, NULL, &g_vk_instance);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateInstance(VK_API_VERSION_1_4) failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        aware_gfx3d_close();
        return 0;
    }

    if (g_vk_headless) {
        PFN_vkCreateHeadlessSurfaceEXT pfn_headless =
            (PFN_vkCreateHeadlessSurfaceEXT)vkGetInstanceProcAddr(
                g_vk_instance,
                "vkCreateHeadlessSurfaceEXT"
            );
        if (pfn_headless == NULL) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): failed to resolve vkCreateHeadlessSurfaceEXT\n",
                __FILE__,
                __LINE__
            );
            fflush(stderr);
            aware_gfx3d_close();
            return 0;
        }
        VkHeadlessSurfaceCreateInfoEXT hs_info;
        memset(&hs_info, 0, sizeof(hs_info));
        hs_info.sType = VK_STRUCTURE_TYPE_HEADLESS_SURFACE_CREATE_INFO_EXT;
        vr = pfn_headless(g_vk_instance, &hs_info, NULL, &g_vk_surface);
        if (vr != VK_SUCCESS) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): vkCreateHeadlessSurfaceEXT failed (VkResult=%d)\n",
                __FILE__,
                __LINE__,
                (int)vr
            );
            fflush(stderr);
            aware_gfx3d_close();
            return 0;
        }
    } else {
        if (!SDL_Vulkan_CreateSurface(g_vk_window, g_vk_instance, NULL, &g_vk_surface)) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): SDL_Vulkan_CreateSurface failed: %s\n",
                __FILE__,
                __LINE__,
                SDL_GetError()
            );
            fflush(stderr);
            aware_gfx3d_close();
            return 0;
        }
    }

    /* Select physical device supporting Vulkan 1.4, swapchain, graphics+present, and depth. */
    uint32_t dev_count = 0u;
    vr = vkEnumeratePhysicalDevices(g_vk_instance, &dev_count, NULL);
    if (vr != VK_SUCCESS || dev_count == 0u) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): no Vulkan physical devices found (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        aware_gfx3d_close();
        return 0;
    }

    VkPhysicalDevice *devs = (VkPhysicalDevice *)malloc((size_t)dev_count * sizeof(VkPhysicalDevice));
    if (devs == NULL) {
        aware_gfx3d_close();
        return 0;
    }
    vkEnumeratePhysicalDevices(g_vk_instance, &dev_count, devs);

    VkPhysicalDevice chosen = VK_NULL_HANDLE;
    VkPhysicalDeviceProperties chosen_props;
    memset(&chosen_props, 0, sizeof(chosen_props));
    uint32_t chosen_gfx = 0u;
    uint32_t chosen_pres = 0u;
    VkFormat chosen_depth = VK_FORMAT_UNDEFINED;
    int best_score = -1;
    uint32_t max_seen_api = 0u;

    for (uint32_t i = 0u; i < dev_count; ++i) {
        VkPhysicalDeviceProperties props;
        vkGetPhysicalDeviceProperties(devs[i], &props);
        if (props.apiVersion > max_seen_api) {
            max_seen_api = props.apiVersion;
        }
        if (props.apiVersion < VK_API_VERSION_1_4) {
            continue;
        }
        if (!device_supports_swapchain(devs[i])) {
            continue;
        }
        uint32_t gf = 0u;
        uint32_t pf = 0u;
        if (!find_queue_families(devs[i], g_vk_surface, &gf, &pf)) {
            continue;
        }
        VkFormat df = choose_depth_format(devs[i]);
        if (df == VK_FORMAT_UNDEFINED) {
            continue;
        }
        int score = 10;
        if (props.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU) {
            score = 100;
        } else if (props.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU) {
            score = 50;
        } else if (props.deviceType == VK_PHYSICAL_DEVICE_TYPE_CPU) {
            score = 20;
        }
        if (score > best_score) {
            best_score = score;
            chosen = devs[i];
            chosen_props = props;
            chosen_gfx = gf;
            chosen_pres = pf;
            chosen_depth = df;
        }
    }
    free(devs);

    if (chosen == VK_NULL_HANDLE) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): no suitable Vulkan 1.4 physical device found (highest detected API version: %u.%u.%u)\n",
            __FILE__,
            __LINE__,
            VK_API_VERSION_MAJOR(max_seen_api),
            VK_API_VERSION_MINOR(max_seen_api),
            VK_API_VERSION_PATCH(max_seen_api)
        );
        fflush(stderr);
        aware_gfx3d_close();
        return 0;
    }

    g_vk_phys = chosen;
    g_vk_gfx_family = chosen_gfx;
    g_vk_present_family = chosen_pres;
    g_vk_depth_format = chosen_depth;

    float q_prio = 1.0f;
    VkDeviceQueueCreateInfo q_infos[2];
    memset(q_infos, 0, sizeof(q_infos));
    uint32_t q_info_count = 1u;
    q_infos[0].sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO;
    q_infos[0].queueFamilyIndex = g_vk_gfx_family;
    q_infos[0].queueCount = 1u;
    q_infos[0].pQueuePriorities = &q_prio;
    if (g_vk_present_family != g_vk_gfx_family) {
        q_infos[1].sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO;
        q_infos[1].queueFamilyIndex = g_vk_present_family;
        q_infos[1].queueCount = 1u;
        q_infos[1].pQueuePriorities = &q_prio;
        q_info_count = 2u;
    }

    const char *dev_exts[1] = { VK_KHR_SWAPCHAIN_EXTENSION_NAME };
    VkPhysicalDeviceFeatures features;
    memset(&features, 0, sizeof(features));

    VkDeviceCreateInfo dc_info;
    memset(&dc_info, 0, sizeof(dc_info));
    dc_info.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO;
    dc_info.queueCreateInfoCount = q_info_count;
    dc_info.pQueueCreateInfos = q_infos;
    dc_info.enabledExtensionCount = 1u;
    dc_info.ppEnabledExtensionNames = dev_exts;
    dc_info.pEnabledFeatures = &features;

    vr = vkCreateDevice(g_vk_phys, &dc_info, NULL, &g_vk_device);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateDevice failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        aware_gfx3d_close();
        return 0;
    }

    vkGetDeviceQueue(g_vk_device, g_vk_gfx_family, 0u, &g_vk_gfx_queue);
    vkGetDeviceQueue(g_vk_device, g_vk_present_family, 0u, &g_vk_present_queue);

    if (!create_swapchain_and_framebuffers()) {
        aware_gfx3d_close();
        return 0;
    }

    if (!create_shadow_resources()) {
        aware_gfx3d_close();
        return 0;
    }

    if (!create_texture_descriptor_infra()) {
        aware_gfx3d_close();
        return 0;
    }

    if (!create_graphics_pipeline()) {
        aware_gfx3d_close();
        return 0;
    }

    VkCommandPoolCreateInfo cp_info;
    memset(&cp_info, 0, sizeof(cp_info));
    cp_info.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO;
    cp_info.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
    cp_info.queueFamilyIndex = g_vk_gfx_family;

    vr = vkCreateCommandPool(g_vk_device, &cp_info, NULL, &g_vk_cmd_pool);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkCreateCommandPool failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        aware_gfx3d_close();
        return 0;
    }

    VkCommandBufferAllocateInfo cb_alloc;
    memset(&cb_alloc, 0, sizeof(cb_alloc));
    cb_alloc.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO;
    cb_alloc.commandPool = g_vk_cmd_pool;
    cb_alloc.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    cb_alloc.commandBufferCount = AWARE_VK_MAX_FRAMES_IN_FLIGHT;

    vr = vkAllocateCommandBuffers(g_vk_device, &cb_alloc, g_vk_cmd_bufs);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkAllocateCommandBuffers failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        aware_gfx3d_close();
        return 0;
    }

    static const uint8_t k_white_pixel[4] = { 255u, 255u, 255u, 255u };
    if (!create_vk_texture_from_rgba(k_white_pixel, 1u, 1u, &g_vk_textures[0])) {
        aware_gfx3d_close();
        return 0;
    }
    g_vk_bound_texture = 0;

    VkSemaphoreCreateInfo sem_info;
    memset(&sem_info, 0, sizeof(sem_info));
    sem_info.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO;

    VkFenceCreateInfo fence_info;
    memset(&fence_info, 0, sizeof(fence_info));
    fence_info.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO;
    fence_info.flags = VK_FENCE_CREATE_SIGNALED_BIT;

    for (int i = 0; i < AWARE_VK_MAX_FRAMES_IN_FLIGHT; ++i) {
        if (vkCreateSemaphore(g_vk_device, &sem_info, NULL, &g_vk_image_available[i]) != VK_SUCCESS ||
            vkCreateFence(g_vk_device, &fence_info, NULL, &g_vk_in_flight[i]) != VK_SUCCESS) {
            fprintf(
                stderr,
                "aware gfx3d_vk (%s:%d): failed to create frame synchronization primitives\n",
                __FILE__,
                __LINE__
            );
            fflush(stderr);
            aware_gfx3d_close();
            return 0;
        }
    }

    snprintf(
        g_version_buf,
        sizeof(g_version_buf),
        "Vulkan %u.%u.%u | %s",
        VK_API_VERSION_MAJOR(chosen_props.apiVersion),
        VK_API_VERSION_MINOR(chosen_props.apiVersion),
        VK_API_VERSION_PATCH(chosen_props.apiVersion),
        chosen_props.deviceName
    );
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
    g_shadow_half_extent = 15.0f;
    g_shadow_near = 0.5f;
    g_shadow_far = 60.0f;
    g_shadow_bias = 0.002f;
    rebuild_light_vp_matrix();
    g_vk_recording_shadow_frame = false;
    g_vk_draw_cmd_count = 0u;
    g_vk_frame_epoch = 0u;
    g_vk_completed_epoch = 0u;
    memset(g_vk_submitted_epoch, 0, sizeof(g_vk_submitted_epoch));
    for (uint32_t i = 0u; i < AWARE_VK_MAX_FRAMES_IN_FLIGHT; ++i) {
        upload_vk_lights_for_frame(i);
    }

    g_vk_cur_frame = 0u;
    g_vk_in_frame = false;
    g_vk_need_resize = false;
    g_quit_requested = false;
    g_last_delta_ns = SDL_GetTicksNS();
    g_has_delta_stamp = false;
    g_vk_initialized = true;
    return 1;
}

void aware_gfx3d_close(void) {
    if (g_vk_device != VK_NULL_HANDLE) {
        vkDeviceWaitIdle(g_vk_device);
    }
    free_pending_vk_texture_uploads();
    free_vk_retire_queue();
    free(g_vk_draw_cmds);
    g_vk_draw_cmds = NULL;
    g_vk_draw_cmd_count = 0u;
    g_vk_draw_cmd_cap = 0u;
    g_vk_recording_shadow_frame = false;
    destroy_all_meshes();
    destroy_all_textures();

    for (int i = 0; i < AWARE_VK_MAX_FRAMES_IN_FLIGHT; ++i) {
        if (g_vk_device != VK_NULL_HANDLE) {
            if (g_vk_in_flight[i] != VK_NULL_HANDLE) {
                vkDestroyFence(g_vk_device, g_vk_in_flight[i], NULL);
            }
            if (g_vk_image_available[i] != VK_NULL_HANDLE) {
                vkDestroySemaphore(g_vk_device, g_vk_image_available[i], NULL);
            }
        }
        g_vk_in_flight[i] = VK_NULL_HANDLE;
        g_vk_image_available[i] = VK_NULL_HANDLE;
        g_vk_cmd_bufs[i] = VK_NULL_HANDLE;
    }

    if (g_vk_device != VK_NULL_HANDLE) {
        if (g_vk_cmd_pool != VK_NULL_HANDLE) {
            vkDestroyCommandPool(g_vk_device, g_vk_cmd_pool, NULL);
            g_vk_cmd_pool = VK_NULL_HANDLE;
        }
        if (g_vk_pipeline != VK_NULL_HANDLE) {
            vkDestroyPipeline(g_vk_device, g_vk_pipeline, NULL);
            g_vk_pipeline = VK_NULL_HANDLE;
        }
        if (g_vk_pipeline_layout != VK_NULL_HANDLE) {
            vkDestroyPipelineLayout(g_vk_device, g_vk_pipeline_layout, NULL);
            g_vk_pipeline_layout = VK_NULL_HANDLE;
        }
        if (g_vk_shadow_pipeline != VK_NULL_HANDLE) {
            vkDestroyPipeline(g_vk_device, g_vk_shadow_pipeline, NULL);
            g_vk_shadow_pipeline = VK_NULL_HANDLE;
        }
        if (g_vk_shadow_pipeline_layout != VK_NULL_HANDLE) {
            vkDestroyPipelineLayout(g_vk_device, g_vk_shadow_pipeline_layout, NULL);
            g_vk_shadow_pipeline_layout = VK_NULL_HANDLE;
        }
        if (g_vk_shadow_framebuffer != VK_NULL_HANDLE) {
            vkDestroyFramebuffer(g_vk_device, g_vk_shadow_framebuffer, NULL);
            g_vk_shadow_framebuffer = VK_NULL_HANDLE;
        }
        if (g_vk_shadow_render_pass != VK_NULL_HANDLE) {
            vkDestroyRenderPass(g_vk_device, g_vk_shadow_render_pass, NULL);
            g_vk_shadow_render_pass = VK_NULL_HANDLE;
        }
        if (g_vk_shadow_sampler != VK_NULL_HANDLE) {
            vkDestroySampler(g_vk_device, g_vk_shadow_sampler, NULL);
            g_vk_shadow_sampler = VK_NULL_HANDLE;
        }
        if (g_vk_shadow_view != VK_NULL_HANDLE) {
            vkDestroyImageView(g_vk_device, g_vk_shadow_view, NULL);
            g_vk_shadow_view = VK_NULL_HANDLE;
        }
        if (g_vk_shadow_image != VK_NULL_HANDLE) {
            vkDestroyImage(g_vk_device, g_vk_shadow_image, NULL);
            g_vk_shadow_image = VK_NULL_HANDLE;
        }
        if (g_vk_shadow_mem != VK_NULL_HANDLE) {
            vkFreeMemory(g_vk_device, g_vk_shadow_mem, NULL);
            g_vk_shadow_mem = VK_NULL_HANDLE;
        }
        g_vk_shadow_layout_ready = false;
        for (uint32_t i = 0u; i < AWARE_VK_MAX_FRAMES_IN_FLIGHT; ++i) {
            if (g_vk_light_ubo_mapped[i] != NULL && g_vk_light_ubo_mems[i] != VK_NULL_HANDLE) {
                vkUnmapMemory(g_vk_device, g_vk_light_ubo_mems[i]);
                g_vk_light_ubo_mapped[i] = NULL;
            }
            if (g_vk_light_ubos[i] != VK_NULL_HANDLE) {
                vkDestroyBuffer(g_vk_device, g_vk_light_ubos[i], NULL);
                g_vk_light_ubos[i] = VK_NULL_HANDLE;
            }
            if (g_vk_light_ubo_mems[i] != VK_NULL_HANDLE) {
                vkFreeMemory(g_vk_device, g_vk_light_ubo_mems[i], NULL);
                g_vk_light_ubo_mems[i] = VK_NULL_HANDLE;
            }
            g_vk_light_desc_sets[i] = VK_NULL_HANDLE;
        }
        if (g_vk_desc_pool != VK_NULL_HANDLE) {
            vkDestroyDescriptorPool(g_vk_device, g_vk_desc_pool, NULL);
            g_vk_desc_pool = VK_NULL_HANDLE;
        }
        if (g_vk_light_desc_layout != VK_NULL_HANDLE) {
            vkDestroyDescriptorSetLayout(g_vk_device, g_vk_light_desc_layout, NULL);
            g_vk_light_desc_layout = VK_NULL_HANDLE;
        }
        if (g_vk_desc_layout != VK_NULL_HANDLE) {
            vkDestroyDescriptorSetLayout(g_vk_device, g_vk_desc_layout, NULL);
            g_vk_desc_layout = VK_NULL_HANDLE;
        }
        if (g_vk_sampler != VK_NULL_HANDLE) {
            vkDestroySampler(g_vk_device, g_vk_sampler, NULL);
            g_vk_sampler = VK_NULL_HANDLE;
        }
        destroy_swapchain_resources();
        if (g_vk_render_pass != VK_NULL_HANDLE) {
            vkDestroyRenderPass(g_vk_device, g_vk_render_pass, NULL);
            g_vk_render_pass = VK_NULL_HANDLE;
        }
        vkDestroyDevice(g_vk_device, NULL);
        g_vk_device = VK_NULL_HANDLE;
    }

    if (g_vk_instance != VK_NULL_HANDLE) {
        if (g_vk_surface != VK_NULL_HANDLE) {
            vkDestroySurfaceKHR(g_vk_instance, g_vk_surface, NULL);
            g_vk_surface = VK_NULL_HANDLE;
        }
        vkDestroyInstance(g_vk_instance, NULL);
        g_vk_instance = VK_NULL_HANDLE;
    }

    if (g_vk_window != NULL) {
        SDL_DestroyWindow(g_vk_window);
        g_vk_window = NULL;
    }

    g_ambient_color[0] = 0.18f;
    g_ambient_color[1] = 0.20f;
    g_ambient_color[2] = 0.24f;
    memset(g_pt_pos_radius, 0, sizeof(g_pt_pos_radius));
    memset(g_pt_color_intensity, 0, sizeof(g_pt_color_intensity));
    g_shadows_enabled = false;
    g_shadow_cast_enabled = true;
    g_shadow_half_extent = 15.0f;
    g_shadow_near = 0.5f;
    g_shadow_far = 60.0f;
    g_shadow_bias = 0.002f;
    g_vk_phys = VK_NULL_HANDLE;
    g_vk_gfx_queue = VK_NULL_HANDLE;
    g_vk_present_queue = VK_NULL_HANDLE;
    g_vk_initialized = false;
    g_vk_headless = false;
    g_vk_in_frame = false;
    g_vk_need_resize = false;
    g_quit_requested = false;
    g_last_delta_ns = 0u;
    g_has_delta_stamp = false;
    snprintf(g_version_buf, sizeof(g_version_buf), "uninitialized");
    g_version_len = strlen(g_version_buf);
    SDL_Quit();
}

void aware_gfx3d_begin_frame(double r, double g, double b) {
    if (!g_vk_initialized || g_vk_device == VK_NULL_HANDLE) {
        return;
    }
    if (g_vk_need_resize) {
        if (!recreate_swapchain()) {
            return;
        }
    }

    VkFence fence = g_vk_in_flight[g_vk_cur_frame];
    vkWaitForFences(g_vk_device, 1u, &fence, VK_TRUE, UINT64_MAX);
    if (g_vk_submitted_epoch[g_vk_cur_frame] > g_vk_completed_epoch) {
        g_vk_completed_epoch = g_vk_submitted_epoch[g_vk_cur_frame];
    }
    flush_vk_retire_queue(false);

    VkResult vr = vkAcquireNextImageKHR(
        g_vk_device,
        g_vk_swapchain,
        UINT64_MAX,
        g_vk_image_available[g_vk_cur_frame],
        VK_NULL_HANDLE,
        &g_vk_cur_image_idx
    );
    if (vr == VK_ERROR_OUT_OF_DATE_KHR) {
        if (!recreate_swapchain()) {
            return;
        }
        vr = vkAcquireNextImageKHR(
            g_vk_device,
            g_vk_swapchain,
            UINT64_MAX,
            g_vk_image_available[g_vk_cur_frame],
            VK_NULL_HANDLE,
            &g_vk_cur_image_idx
        );
    }
    if (vr != VK_SUCCESS && vr != VK_SUBOPTIMAL_KHR) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkAcquireNextImageKHR failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return;
    }

    vkResetFences(g_vk_device, 1u, &fence);
    VkCommandBuffer cmd = g_vk_cmd_bufs[g_vk_cur_frame];
    vkResetCommandBuffer(cmd, 0u);

    VkCommandBufferBeginInfo beg_info;
    memset(&beg_info, 0, sizeof(beg_info));
    beg_info.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
    beg_info.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    if (vkBeginCommandBuffer(cmd, &beg_info) != VK_SUCCESS) {
        return;
    }

    /* Record any queued out-of-frame texture staging copies before opening any render pass. */
    flush_pending_vk_texture_uploads(cmd, g_vk_frame_epoch + 1u);

    if (g_shadows_enabled) {
        g_vk_clear_color[0] = (float)r;
        g_vk_clear_color[1] = (float)g;
        g_vk_clear_color[2] = (float)b;
        g_vk_draw_cmd_count = 0u;
        g_vk_recording_shadow_frame = true;
        g_vk_in_frame = true;
        return;
    }

    /* Ensure shadow image is in SHADER_READ_ONLY_OPTIMAL before binding set=1 when shadows are off. */
    if (!g_vk_shadow_layout_ready && g_vk_shadow_render_pass != VK_NULL_HANDLE &&
        g_vk_shadow_framebuffer != VK_NULL_HANDLE) {
        VkClearValue sh_clear;
        memset(&sh_clear, 0, sizeof(sh_clear));
        sh_clear.depthStencil.depth = 1.0f;
        sh_clear.depthStencil.stencil = 0u;
        VkRenderPassBeginInfo sh_beg;
        memset(&sh_beg, 0, sizeof(sh_beg));
        sh_beg.sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO;
        sh_beg.renderPass = g_vk_shadow_render_pass;
        sh_beg.framebuffer = g_vk_shadow_framebuffer;
        sh_beg.renderArea.offset.x = 0;
        sh_beg.renderArea.offset.y = 0;
        sh_beg.renderArea.extent.width = (uint32_t)AWARE_GFX3D_SHADOW_MAP_SIZE;
        sh_beg.renderArea.extent.height = (uint32_t)AWARE_GFX3D_SHADOW_MAP_SIZE;
        sh_beg.clearValueCount = 1u;
        sh_beg.pClearValues = &sh_clear;
        vkCmdBeginRenderPass(cmd, &sh_beg, VK_SUBPASS_CONTENTS_INLINE);
        vkCmdEndRenderPass(cmd);
        g_vk_shadow_layout_ready = true;
    }

    g_vk_recording_shadow_frame = false;
    VkClearValue clears[2];
    memset(clears, 0, sizeof(clears));
    clears[0].color.float32[0] = (float)r;
    clears[0].color.float32[1] = (float)g;
    clears[0].color.float32[2] = (float)b;
    clears[0].color.float32[3] = 1.0f;
    clears[1].depthStencil.depth = 1.0f;
    clears[1].depthStencil.stencil = 0u;

    VkRenderPassBeginInfo rp_beg;
    memset(&rp_beg, 0, sizeof(rp_beg));
    rp_beg.sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO;
    rp_beg.renderPass = g_vk_render_pass;
    rp_beg.framebuffer = g_vk_framebuffers[g_vk_cur_image_idx];
    rp_beg.renderArea.offset.x = 0;
    rp_beg.renderArea.offset.y = 0;
    rp_beg.renderArea.extent = g_vk_extent;
    rp_beg.clearValueCount = 2u;
    rp_beg.pClearValues = clears;

    vkCmdBeginRenderPass(cmd, &rp_beg, VK_SUBPASS_CONTENTS_INLINE);
    vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, g_vk_pipeline);

    upload_vk_lights_for_frame(g_vk_cur_frame);
    if (g_vk_light_desc_sets[g_vk_cur_frame] != VK_NULL_HANDLE) {
        vkCmdBindDescriptorSets(
            cmd,
            VK_PIPELINE_BIND_POINT_GRAPHICS,
            g_vk_pipeline_layout,
            1u,
            1u,
            &g_vk_light_desc_sets[g_vk_cur_frame],
            0u,
            NULL
        );
    }

    /* Negative viewport height flips Y to match OpenGL's Y-up clip space with CCW winding. */
    VkViewport vp;
    vp.x = 0.0f;
    vp.y = (float)g_vk_extent.height;
    vp.width = (float)g_vk_extent.width;
    vp.height = -(float)g_vk_extent.height;
    vp.minDepth = 0.0f;
    vp.maxDepth = 1.0f;
    vkCmdSetViewport(cmd, 0u, 1u, &vp);

    VkRect2D scissor;
    scissor.offset.x = 0;
    scissor.offset.y = 0;
    scissor.extent = g_vk_extent;
    vkCmdSetScissor(cmd, 0u, 1u, &scissor);

    g_vk_in_frame = true;
}

void aware_gfx3d_end_frame(void) {
    if (!g_vk_initialized || !g_vk_in_frame) {
        return;
    }
    VkCommandBuffer cmd = g_vk_cmd_bufs[g_vk_cur_frame];
    if (g_vk_recording_shadow_frame) {
        rebuild_light_vp_matrix();
        upload_vk_lights_for_frame(g_vk_cur_frame);

        /* Pass 1: 2048x2048 directional shadow depth map */
        VkClearValue sh_clear;
        memset(&sh_clear, 0, sizeof(sh_clear));
        sh_clear.depthStencil.depth = 1.0f;
        sh_clear.depthStencil.stencil = 0u;

        VkRenderPassBeginInfo sh_beg;
        memset(&sh_beg, 0, sizeof(sh_beg));
        sh_beg.sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO;
        sh_beg.renderPass = g_vk_shadow_render_pass;
        sh_beg.framebuffer = g_vk_shadow_framebuffer;
        sh_beg.renderArea.offset.x = 0;
        sh_beg.renderArea.offset.y = 0;
        sh_beg.renderArea.extent.width = (uint32_t)AWARE_GFX3D_SHADOW_MAP_SIZE;
        sh_beg.renderArea.extent.height = (uint32_t)AWARE_GFX3D_SHADOW_MAP_SIZE;
        sh_beg.clearValueCount = 1u;
        sh_beg.pClearValues = &sh_clear;

        vkCmdBeginRenderPass(cmd, &sh_beg, VK_SUBPASS_CONTENTS_INLINE);
        vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, g_vk_shadow_pipeline);

        VkViewport sh_vp;
        sh_vp.x = 0.0f;
        sh_vp.y = 0.0f;
        sh_vp.width = (float)AWARE_GFX3D_SHADOW_MAP_SIZE;
        sh_vp.height = (float)AWARE_GFX3D_SHADOW_MAP_SIZE;
        sh_vp.minDepth = 0.0f;
        sh_vp.maxDepth = 1.0f;
        vkCmdSetViewport(cmd, 0u, 1u, &sh_vp);

        VkRect2D sh_sc;
        sh_sc.offset.x = 0;
        sh_sc.offset.y = 0;
        sh_sc.extent.width = (uint32_t)AWARE_GFX3D_SHADOW_MAP_SIZE;
        sh_sc.extent.height = (uint32_t)AWARE_GFX3D_SHADOW_MAP_SIZE;
        vkCmdSetScissor(cmd, 0u, 1u, &sh_sc);

        for (size_t i = 0u; i < g_vk_draw_cmd_count; ++i) {
            const AwareVkDrawCmd *dc = &g_vk_draw_cmds[i];
            if (!dc->cast_shadow) {
                continue;
            }
            float light_mvp[16];
            mat4_mul(g_light_vp_mat, dc->model, light_mvp);
            vkCmdPushConstants(
                cmd,
                g_vk_shadow_pipeline_layout,
                VK_SHADER_STAGE_VERTEX_BIT,
                0u,
                (uint32_t)sizeof(light_mvp),
                light_mvp
            );
            VkDeviceSize voff = 0u;
            vkCmdBindVertexBuffers(cmd, 0u, 1u, &dc->vbuf, &voff);
            vkCmdBindIndexBuffer(cmd, dc->ibuf, 0u, VK_INDEX_TYPE_UINT32);
            vkCmdDrawIndexed(cmd, dc->index_count, 1u, 0u, 0, 0u);
        }
        vkCmdEndRenderPass(cmd);
        g_vk_shadow_layout_ready = true;

        /* Pass 2: Main color + depth pass */
        VkClearValue clears[2];
        memset(clears, 0, sizeof(clears));
        clears[0].color.float32[0] = g_vk_clear_color[0];
        clears[0].color.float32[1] = g_vk_clear_color[1];
        clears[0].color.float32[2] = g_vk_clear_color[2];
        clears[0].color.float32[3] = 1.0f;
        clears[1].depthStencil.depth = 1.0f;
        clears[1].depthStencil.stencil = 0u;

        VkRenderPassBeginInfo rp_beg;
        memset(&rp_beg, 0, sizeof(rp_beg));
        rp_beg.sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO;
        rp_beg.renderPass = g_vk_render_pass;
        rp_beg.framebuffer = g_vk_framebuffers[g_vk_cur_image_idx];
        rp_beg.renderArea.offset.x = 0;
        rp_beg.renderArea.offset.y = 0;
        rp_beg.renderArea.extent = g_vk_extent;
        rp_beg.clearValueCount = 2u;
        rp_beg.pClearValues = clears;

        vkCmdBeginRenderPass(cmd, &rp_beg, VK_SUBPASS_CONTENTS_INLINE);
        vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, g_vk_pipeline);
        if (g_vk_light_desc_sets[g_vk_cur_frame] != VK_NULL_HANDLE) {
            vkCmdBindDescriptorSets(
                cmd,
                VK_PIPELINE_BIND_POINT_GRAPHICS,
                g_vk_pipeline_layout,
                1u,
                1u,
                &g_vk_light_desc_sets[g_vk_cur_frame],
                0u,
                NULL
            );
        }

        VkViewport vp;
        vp.x = 0.0f;
        vp.y = (float)g_vk_extent.height;
        vp.width = (float)g_vk_extent.width;
        vp.height = -(float)g_vk_extent.height;
        vp.minDepth = 0.0f;
        vp.maxDepth = 1.0f;
        vkCmdSetViewport(cmd, 0u, 1u, &vp);

        VkRect2D scissor;
        scissor.offset.x = 0;
        scissor.offset.y = 0;
        scissor.extent = g_vk_extent;
        vkCmdSetScissor(cmd, 0u, 1u, &scissor);

        for (size_t i = 0u; i < g_vk_draw_cmd_count; ++i) {
            const AwareVkDrawCmd *dc = &g_vk_draw_cmds[i];
            if (dc->tex_desc_set != VK_NULL_HANDLE) {
                vkCmdBindDescriptorSets(
                    cmd,
                    VK_PIPELINE_BIND_POINT_GRAPHICS,
                    g_vk_pipeline_layout,
                    0u,
                    1u,
                    &dc->tex_desc_set,
                    0u,
                    NULL
                );
            }
            AwareVkPushConstants pc;
            memcpy(pc.mvp, dc->mvp, sizeof(pc.mvp));
            memcpy(pc.model, dc->model, sizeof(pc.model));
            vkCmdPushConstants(
                cmd,
                g_vk_pipeline_layout,
                VK_SHADER_STAGE_VERTEX_BIT,
                0u,
                (uint32_t)sizeof(AwareVkPushConstants),
                &pc
            );
            VkDeviceSize voff = 0u;
            vkCmdBindVertexBuffers(cmd, 0u, 1u, &dc->vbuf, &voff);
            vkCmdBindIndexBuffer(cmd, dc->ibuf, 0u, VK_INDEX_TYPE_UINT32);
            vkCmdDrawIndexed(cmd, dc->index_count, 1u, 0u, 0, 0u);
        }
        vkCmdEndRenderPass(cmd);
        g_vk_draw_cmd_count = 0u;
        g_vk_recording_shadow_frame = false;
    } else {
        vkCmdEndRenderPass(cmd);
    }
    VkResult vr = vkEndCommandBuffer(cmd);
    g_vk_in_frame = false;
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkEndCommandBuffer failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return;
    }

    VkSemaphore wait_sems[1] = { g_vk_image_available[g_vk_cur_frame] };
    VkPipelineStageFlags wait_stages[1] = { VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT };
    VkSemaphore sig_sems[1] = { g_vk_render_finished[g_vk_cur_image_idx] };

    VkSubmitInfo submit;
    memset(&submit, 0, sizeof(submit));
    submit.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO;
    submit.waitSemaphoreCount = 1u;
    submit.pWaitSemaphores = wait_sems;
    submit.pWaitDstStageMask = wait_stages;
    submit.commandBufferCount = 1u;
    submit.pCommandBuffers = &cmd;
    submit.signalSemaphoreCount = 1u;
    submit.pSignalSemaphores = sig_sems;

    vr = vkQueueSubmit(g_vk_gfx_queue, 1u, &submit, g_vk_in_flight[g_vk_cur_frame]);
    if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkQueueSubmit failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
        return;
    }
    g_vk_frame_epoch += 1u;
    g_vk_submitted_epoch[g_vk_cur_frame] = g_vk_frame_epoch;

    VkPresentInfoKHR present;
    memset(&present, 0, sizeof(present));
    present.sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR;
    present.waitSemaphoreCount = 1u;
    present.pWaitSemaphores = sig_sems;
    present.swapchainCount = 1u;
    present.pSwapchains = &g_vk_swapchain;
    present.pImageIndices = &g_vk_cur_image_idx;

    vr = vkQueuePresentKHR(g_vk_present_queue, &present);
    if (vr == VK_ERROR_OUT_OF_DATE_KHR || vr == VK_SUBOPTIMAL_KHR) {
        g_vk_need_resize = true;
    } else if (vr != VK_SUCCESS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): vkQueuePresentKHR failed (VkResult=%d)\n",
            __FILE__,
            __LINE__,
            (int)vr
        );
        fflush(stderr);
    }

    g_vk_cur_frame = (g_vk_cur_frame + 1u) % AWARE_VK_MAX_FRAMES_IN_FLIGHT;
    if (!g_has_delta_stamp) {
        g_last_delta_ns = SDL_GetTicksNS();
    }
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
    if (g_vk_in_frame && !g_vk_recording_shadow_frame) {
        upload_vk_lights_for_frame(g_vk_cur_frame);
    }
}

void aware_gfx3d_set_ambient(double r, double g, double b) {
    g_ambient_color[0] = (r > 0.0) ? (float)r : 0.0f;
    g_ambient_color[1] = (g > 0.0) ? (float)g : 0.0f;
    g_ambient_color[2] = (b > 0.0) ? (float)b : 0.0f;
    if (g_vk_in_frame) {
        upload_vk_lights_for_frame(g_vk_cur_frame);
    }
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
            "aware gfx3d_vk (%s:%d): gfx3d_point_light_set invalid light index %lld (valid: 0..%d)\n",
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

    g_pt_pos_radius[index][0] = (float)x;
    g_pt_pos_radius[index][1] = (float)y;
    g_pt_pos_radius[index][2] = (float)z;
    g_pt_pos_radius[index][3] = rad;

    g_pt_color_intensity[index][0] = cr;
    g_pt_color_intensity[index][1] = cg;
    g_pt_color_intensity[index][2] = cb;
    g_pt_color_intensity[index][3] = inten;
    if (g_vk_in_frame) {
        upload_vk_lights_for_frame(g_vk_cur_frame);
    }
}

void aware_gfx3d_point_light_disable(int64_t index) {
    if (index < 0 || index >= AWARE_GFX3D_MAX_POINT_LIGHTS) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): gfx3d_point_light_disable invalid light index %lld (valid: 0..%d)\n",
            __FILE__,
            __LINE__,
            (long long)index,
            AWARE_GFX3D_MAX_POINT_LIGHTS - 1
        );
        fflush(stderr);
        return;
    }
    memset(g_pt_pos_radius[index], 0, sizeof(g_pt_pos_radius[index]));
    memset(g_pt_color_intensity[index], 0, sizeof(g_pt_color_intensity[index]));
    if (g_vk_in_frame) {
        upload_vk_lights_for_frame(g_vk_cur_frame);
    }
}

void aware_gfx3d_point_lights_clear(void) {
    memset(g_pt_pos_radius, 0, sizeof(g_pt_pos_radius));
    memset(g_pt_color_intensity, 0, sizeof(g_pt_color_intensity));
    if (g_vk_in_frame && !g_vk_recording_shadow_frame) {
        upload_vk_lights_for_frame(g_vk_cur_frame);
    }
}

void aware_gfx3d_shadows_set_enabled(int64_t enabled) {
    g_shadows_enabled = (enabled != 0);
    if (g_vk_in_frame && !g_vk_recording_shadow_frame) {
        upload_vk_lights_for_frame(g_vk_cur_frame);
    }
}

void aware_gfx3d_shadows_set_bounds(double half_extent, double near_plane, double far_plane) {
    if (half_extent <= 0.0 || near_plane <= 0.0 || far_plane <= near_plane) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): gfx3d_shadows_set_bounds invalid bounds (half_extent=%.4f, near=%.4f, far=%.4f); clamping to safe defaults\n",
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
    if (g_vk_in_frame && !g_vk_recording_shadow_frame) {
        upload_vk_lights_for_frame(g_vk_cur_frame);
    }
}

void aware_gfx3d_shadows_set_bias(double bias) {
    if (bias < 0.0 || bias > 0.1) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): gfx3d_shadows_set_bias out-of-range bias %.6f (clamping to 0.0..0.1)\n",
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
    if (g_vk_in_frame && !g_vk_recording_shadow_frame) {
        upload_vk_lights_for_frame(g_vk_cur_frame);
    }
}

void aware_gfx3d_shadows_set_cast(int64_t enabled) {
    g_shadow_cast_enabled = (enabled != 0);
}

int64_t aware_gfx3d_mesh_create(AwareConstSlice_Float verts, AwareConstSlice_Int indices) {
    if (!g_vk_initialized || g_vk_device == VK_NULL_HANDLE) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): gfx3d_mesh_create called before gfx3d_open\n",
            __FILE__,
            __LINE__
        );
        fflush(stderr);
        return -1;
    }
    if (verts.ptr == NULL || verts.len <= 0 || (verts.len % AWARE_GFX3D_VERTEX_STRIDE) != 0) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): invalid vertex slice length %lld (must be positive multiple of %d: px,py,pz,nx,ny,nz,r,g,b,u,v)\n",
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
            "aware gfx3d_vk (%s:%d): invalid index slice length %lld (must be positive multiple of 3)\n",
            __FILE__,
            __LINE__,
            (long long)indices.len
        );
        fflush(stderr);
        return -1;
    }

    int slot = -1;
    for (int i = 0; i < AWARE_GFX3D_MAX_MESHES; ++i) {
        if (!g_vk_meshes[i].active) {
            slot = i;
            break;
        }
    }
    if (slot < 0) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): mesh table full (max %d)\n",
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
                "aware gfx3d_vk (%s:%d): mesh index[%lld]=%lld out of bounds (vertex_count=%lld)\n",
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

    size_t vbytes = (size_t)verts.len * sizeof(float);
    size_t ibytes = (size_t)indices.len * sizeof(uint32_t);
    float *vdata = (float *)malloc(vbytes);
    uint32_t *idata = (uint32_t *)malloc(ibytes);
    if (vdata == NULL || idata == NULL) {
        free(vdata);
        free(idata);
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): out of memory staging mesh buffers\n",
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

    VkBuffer vbuf = VK_NULL_HANDLE;
    VkDeviceMemory vmem = VK_NULL_HANDLE;
    VkBuffer ibuf = VK_NULL_HANDLE;
    VkDeviceMemory imem = VK_NULL_HANDLE;

    bool ok = create_buffer_and_upload(
        (VkDeviceSize)vbytes,
        VK_BUFFER_USAGE_VERTEX_BUFFER_BIT,
        vdata,
        &vbuf,
        &vmem
    );
    if (ok) {
        ok = create_buffer_and_upload(
            (VkDeviceSize)ibytes,
            VK_BUFFER_USAGE_INDEX_BUFFER_BIT,
            idata,
            &ibuf,
            &imem
        );
    }
    free(vdata);
    free(idata);

    if (!ok) {
        if (ibuf != VK_NULL_HANDLE) {
            vkDestroyBuffer(g_vk_device, ibuf, NULL);
        }
        if (imem != VK_NULL_HANDLE) {
            vkFreeMemory(g_vk_device, imem, NULL);
        }
        if (vbuf != VK_NULL_HANDLE) {
            vkDestroyBuffer(g_vk_device, vbuf, NULL);
        }
        if (vmem != VK_NULL_HANDLE) {
            vkFreeMemory(g_vk_device, vmem, NULL);
        }
        return -1;
    }

    g_vk_meshes[slot].active = true;
    g_vk_meshes[slot].vbuf = vbuf;
    g_vk_meshes[slot].vmem = vmem;
    g_vk_meshes[slot].ibuf = ibuf;
    g_vk_meshes[slot].imem = imem;
    g_vk_meshes[slot].index_count = (uint32_t)indices.len;
    return (int64_t)slot;
}

void aware_gfx3d_mesh_destroy(int64_t handle) {
    if (handle < 0 || handle >= AWARE_GFX3D_MAX_MESHES) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): gfx3d_mesh_destroy invalid mesh handle %lld\n",
            __FILE__,
            __LINE__,
            (long long)handle
        );
        fflush(stderr);
        return;
    }
    AwareVkMeshSlot *slot = &g_vk_meshes[handle];
    if (!slot->active) {
        return;
    }
    AwareVkRetiredResource retired;
    memset(&retired, 0, sizeof(retired));
    retired.kind = AWARE_VK_RETIRE_MESH;
    retired.retire_epoch = g_vk_in_frame ? (g_vk_frame_epoch + 1u) : g_vk_frame_epoch;
    retired.vbuf = slot->vbuf;
    retired.vmem = slot->vmem;
    retired.ibuf = slot->ibuf;
    retired.imem = slot->imem;
    memset(slot, 0, sizeof(*slot));
    enqueue_vk_retired_resource(&retired);
}

int64_t aware_gfx3d_texture_create(AwareConstSlice_Int rgba, int64_t width, int64_t height) {
    if (!g_vk_initialized || g_vk_device == VK_NULL_HANDLE) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): gfx3d_texture_create called before gfx3d_open\n",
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
            "aware gfx3d_vk (%s:%d): invalid texture dimensions %lldx%lld (must be 1..=%d)\n",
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
            "aware gfx3d_vk (%s:%d): invalid texture RGBA slice length %lld (expected %lld for %lldx%lld RGBA)\n",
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
        if (!g_vk_textures[i].active) {
            slot = i;
            break;
        }
    }
    if (slot < 0) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): texture table full (max %d)\n",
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
            "aware gfx3d_vk (%s:%d): out of memory staging %lldx%lld texture\n",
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

    bool ok = create_vk_texture_from_rgba(
        pixels,
        (uint32_t)width,
        (uint32_t)height,
        &g_vk_textures[slot]
    );
    free(pixels);
    if (!ok) {
        return -1;
    }
    return (int64_t)slot;
}

void aware_gfx3d_texture_destroy(int64_t handle) {
    if (handle == 0) {
        return; /* Built-in 1x1 white fallback texture: silent no-op */
    }
    if (handle < 0 || handle > AWARE_GFX3D_MAX_TEXTURES) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): gfx3d_texture_destroy invalid texture handle %lld\n",
            __FILE__,
            __LINE__,
            (long long)handle
        );
        fflush(stderr);
        return;
    }
    AwareVkTextureSlot *slot = &g_vk_textures[handle];
    if (!slot->active) {
        return;
    }
    bool was_unsubmitted = cancel_pending_vk_texture_upload(slot->image);
    AwareVkRetiredResource retired;
    memset(&retired, 0, sizeof(retired));
    retired.kind = AWARE_VK_RETIRE_TEXTURE;
    retired.retire_epoch = g_vk_in_frame ? (g_vk_frame_epoch + 1u) : g_vk_frame_epoch;
    retired.image = slot->image;
    retired.tex_mem = slot->memory;
    retired.view = slot->view;
    retired.desc_set = slot->desc_set;
    memset(slot, 0, sizeof(*slot));
    if (g_vk_bound_texture == handle) {
        g_vk_bound_texture = 0;
    }
    if (was_unsubmitted) {
        /* Never referenced by any submitted command buffer: reclaim immediately with zero GPU wait. */
        destroy_retired_resource(&retired);
    } else {
        enqueue_vk_retired_resource(&retired);
    }
}

void aware_gfx3d_bind_texture(int64_t handle) {
    if (!g_vk_initialized || g_vk_device == VK_NULL_HANDLE) {
        return;
    }
    if (handle == 0 || handle == -1) {
        g_vk_bound_texture = 0;
        return;
    }
    if (handle < 1 || handle > AWARE_GFX3D_MAX_TEXTURES || !g_vk_textures[handle].active) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): invalid texture handle %lld\n",
            __FILE__,
            __LINE__,
            (long long)handle
        );
        fflush(stderr);
        g_vk_bound_texture = 0;
        return;
    }
    g_vk_bound_texture = handle;
}

static void draw_mesh_with_mat4(int64_t handle, const float model[16]) {
    if (!g_vk_initialized || !g_vk_in_frame) {
        return;
    }
    if (handle < 0 || handle >= AWARE_GFX3D_MAX_MESHES || !g_vk_meshes[handle].active) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): invalid mesh handle %lld\n",
            __FILE__,
            __LINE__,
            (long long)handle
        );
        fflush(stderr);
        return;
    }

    AwareVkPushConstants pc;
    mat4_mul(g_view_proj_mat, model, pc.mvp);
    memcpy(pc.model, model, sizeof(pc.model));

    int64_t tex_idx = (g_vk_bound_texture >= 0 && g_vk_bound_texture <= AWARE_GFX3D_MAX_TEXTURES &&
                       g_vk_textures[g_vk_bound_texture].active)
        ? g_vk_bound_texture
        : 0;
    VkDescriptorSet tex_ds = g_vk_textures[tex_idx].active ? g_vk_textures[tex_idx].desc_set : VK_NULL_HANDLE;

    if (g_vk_recording_shadow_frame) {
        if (g_vk_draw_cmd_count == g_vk_draw_cmd_cap) {
            size_t new_cap = (g_vk_draw_cmd_cap == 0u) ? 64u : (g_vk_draw_cmd_cap * 2u);
            AwareVkDrawCmd *grown = (AwareVkDrawCmd *)realloc(
                g_vk_draw_cmds,
                new_cap * sizeof(AwareVkDrawCmd)
            );
            if (grown == NULL) {
                return;
            }
            g_vk_draw_cmds = grown;
            g_vk_draw_cmd_cap = new_cap;
        }
        AwareVkDrawCmd *dc = &g_vk_draw_cmds[g_vk_draw_cmd_count++];
        dc->vbuf = g_vk_meshes[handle].vbuf;
        dc->ibuf = g_vk_meshes[handle].ibuf;
        dc->index_count = g_vk_meshes[handle].index_count;
        dc->tex_desc_set = tex_ds;
        dc->cast_shadow = g_shadow_cast_enabled;
        memcpy(dc->model, model, sizeof(dc->model));
        memcpy(dc->mvp, pc.mvp, sizeof(dc->mvp));
        return;
    }

    VkCommandBuffer cmd = g_vk_cmd_bufs[g_vk_cur_frame];
    if (tex_ds != VK_NULL_HANDLE) {
        vkCmdBindDescriptorSets(
            cmd,
            VK_PIPELINE_BIND_POINT_GRAPHICS,
            g_vk_pipeline_layout,
            0u,
            1u,
            &tex_ds,
            0u,
            NULL
        );
    }
    vkCmdPushConstants(
        cmd,
        g_vk_pipeline_layout,
        VK_SHADER_STAGE_VERTEX_BIT,
        0u,
        (uint32_t)sizeof(AwareVkPushConstants),
        &pc
    );
    VkDeviceSize offset = 0u;
    vkCmdBindVertexBuffers(cmd, 0u, 1u, &g_vk_meshes[handle].vbuf, &offset);
    vkCmdBindIndexBuffer(cmd, g_vk_meshes[handle].ibuf, 0u, VK_INDEX_TYPE_UINT32);
    vkCmdDrawIndexed(cmd, g_vk_meshes[handle].index_count, 1u, 0u, 0, 0u);
}

void aware_gfx3d_draw_mesh(int64_t handle, AwareConstSlice_Float model_mat) {
    if (model_mat.ptr == NULL || model_mat.len != 16) {
        fprintf(
            stderr,
            "aware gfx3d_vk (%s:%d): gfx3d_draw_mesh expects 16-element 4x4 matrix slice, got %lld\n",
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
    draw_mesh_with_mat4(handle, model);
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
    float cx = cosf((float)rx);
    float srx = sinf((float)rx);
    float cy = cosf((float)ry);
    float sry = sinf((float)ry);
    float cz = cosf((float)rz);
    float srz = sinf((float)rz);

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

    draw_mesh_with_mat4(handle, m);
}

AwareString aware_gfx3d_backend_name(void) {
    static const char k_name[] = "Vulkan 1.4";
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

/* === Input & Timing === */

int64_t aware_gfx3d_poll_event(void) {
    SDL_Event ev;
    while (SDL_PollEvent(&ev)) {
        if (ev.type == SDL_EVENT_QUIT || ev.type == SDL_EVENT_WINDOW_CLOSE_REQUESTED) {
            g_quit_requested = true;
        } else if (
            ev.type == SDL_EVENT_WINDOW_RESIZED ||
            ev.type == SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED
        ) {
            g_vk_need_resize = true;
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
