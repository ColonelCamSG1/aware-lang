mod audit;
mod codegen;
mod diag;
mod doctor;
mod lexer;
mod lsp;
mod parser;
mod symbols;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use audit::{audit_project_file_with_options, find_project_root_for, generate_bridge_lock};
use codegen::{
    collect_imported_extensions, compile_c_to_binary_with_options, configure_windows_sdl3_options,
    default_output_path, generate_c_with_options, program_uses_audio, program_uses_gfx3d,
    program_uses_net, program_uses_sdl3, BuildOptions, Gfx3dBackend, TargetPlatform,
};
use lexer::Lexer;
use parser::{Item, Parser};

const EMBED_IO_AWARE: &str = include_str!("../os_bridge/io.aware");
const EMBED_FS_AWARE: &str = include_str!("../os_bridge/fs.aware");
const EMBED_PROC_AWARE: &str = include_str!("../os_bridge/proc.aware");
const EMBED_SDL3_AWARE: &str = include_str!("../os_bridge/sdl3.aware");
const EMBED_SDL3_BRIDGE_H: &str = include_str!("../os_bridge/sdl3_bridge.h");
const EMBED_SDL3_BRIDGE_C: &str = include_str!("../os_bridge/sdl3_bridge.c");
const EMBED_GFX3D_AWARE: &str = include_str!("../os_bridge/gfx3d.aware");
const EMBED_GFX3D_GL_BRIDGE_H: &str = include_str!("../os_bridge/gfx3d_gl_bridge.h");
const EMBED_GFX3D_GL_BRIDGE_C: &str = include_str!("../os_bridge/gfx3d_gl_bridge.c");
const EMBED_GFX3D_VK_BRIDGE_H: &str = include_str!("../os_bridge/gfx3d_vk_bridge.h");
const EMBED_GFX3D_VK_BRIDGE_C: &str = include_str!("../os_bridge/gfx3d_vk_bridge.c");
const EMBED_GFX3D_HUD2D_H: &str = include_str!("../os_bridge/gfx3d_hud2d.h");
const EMBED_GFX3D_GLB_LOADER_H: &str = include_str!("../os_bridge/gfx3d_glb_loader.h");
const EMBED_GFX3D_GLB_LOADER_C: &str = include_str!("../os_bridge/gfx3d_glb_loader.c");
const EMBED_AUDIO_AWARE: &str = include_str!("../os_bridge/audio.aware");
const EMBED_AUDIO_BRIDGE_H: &str = include_str!("../os_bridge/audio_bridge.h");
const EMBED_AUDIO_BRIDGE_C: &str = include_str!("../os_bridge/audio_bridge.c");
const EMBED_NET_AWARE: &str = include_str!("../os_bridge/net.aware");
const EMBED_NET_BRIDGE_H: &str = include_str!("../os_bridge/net_bridge.h");
const EMBED_NET_BRIDGE_C: &str = include_str!("../os_bridge/net_bridge.c");
const EMBED_CGLTF_H: &str = include_str!("../os_bridge/cgltf.h");
const EMBED_STB_IMAGE_H: &str = include_str!("../os_bridge/stb_image.h");
const EMBED_STD_STR_AWARE: &str = include_str!("../std/str.aware");
const EMBED_STD_VEC_AWARE: &str = include_str!("../std/vec.aware");
const EMBED_STD_FS_AWARE: &str = include_str!("../std/fs.aware");
const EMBED_STD_RNG_AWARE: &str = include_str!("../std/rng.aware");
const EMBED_LIB_POOL_AWARE: &str = include_str!("../lib/pool/pool.aware");
const EMBED_LIB_ARENA_AWARE: &str = include_str!("../lib/arena/arena.aware");
const EMBED_LIB_REDUCE_AWARE: &str = include_str!("../lib/reduce/reduce.aware");
const EMBED_BRIDGE_LOCK: &str = include_str!("../bridge.lock");

const EMBEDDED_LIB_MODULES: &[(&str, &str)] = &[
    ("pool", EMBED_LIB_POOL_AWARE),
    ("arena", EMBED_LIB_ARENA_AWARE),
    ("reduce", EMBED_LIB_REDUCE_AWARE),
];

include!(concat!(env!("OUT_DIR"), "/win32_assets.rs"));

const TEMPLATE_GEMINI_CHEATSHEET: &str = r#"# Aware AI Cheat Sheet

> Compact project quick-reference for the **Aware Programming Language Specification** (`awarec`).

## Essential Commands

```bash
awarec doctor                      # Verify C compiler, pkg-config, SDL3, OpenGL/Vulkan, os_bridge/, bridge.lock
awarec api [path...] [--json]      # Dump compact one-line signatures (r/w effects, comps, structs, enums, consts)
awarec check --json [file.aware]   # Fast Stages 1-3 audit (no gcc) with JSON diagnostics + actionable fix hints
awarec run [file.aware]            # Compile & run (default: ./main.aware; use --gfx3d=vulkan for Vulkan 1.4)
awarec test [file.aware]           # Run *_test.aware (enables mock (...) and forall (...) property tests)
awarec add pool|arena|reduce|all   # Scaffold embedded pure-Aware lib/<name>/<name>.aware packs (--force to overwrite)
awarec lock                        # Recompute bridge.lock SHA-256 hashes & exports after editing os_bridge/ or ext/
```

## Syntax Basics

- **Types:** `Int` (`i64`), `Float` (`f64`), `Bool`, `String` (view), `Str<N>` (fixed zero-heap string), `[T; N]`, `List<T>`, `Void`.
- **Bindings & Casts:** `let x = 10;` / `let mut y = 2.0;` (inferred); explicit numeric casts only (`x as Float`, `y as Int`, `to_float(x)`, `to_int(y)`).
- **Data Layout:**
  - `comp Name { field: Type, }` — packed SoA table (`Name[i].field`).
  - `lease comp Name { field: Type, }` — timing-wheel pool with expiring handles.
  - `struct Name { field: Type, }` — stack value type (`r [] w []`).
  - `enum Name { A, B(Int), }` + exhaustive `match val { Name::A => { ... }, Name::B(n) => { ... }, }`.
  - `const LIMIT: Int = 64;` — top-level compile-time constant (readable with `r []`).
- **Functions & Contracts:** Every core `fn` MUST declare `r [...] w [...]`:
  ```aware
  fn step(dt: Float, in cfg: Config, inout buf: [Float]) -> Void r [Pos, Vel] w [Pos] { ... }
  ```
- **Loops & Fault Policies:** `while (cond) { ... }`, `for i in 0..n { ... }` (`for _ in 0..n` when unused), `parallel_for i in 0..n { ... }` (pure `r [] w []`, writes at `[i]` only), `try <rollback|clamp|skip|halt> (CompA, ...) { ... }` (omit `catch` by default; avoid `try rollback` in loops).
- **Imports:** `import "mod.aware" r [...] w [...];` namespaces symbols as `mod::fn_name(...)`. Built-ins: `std/str.aware` (`str::`), `std/vec.aware` (`vec::`), `std/rng.aware` (`rng::`), `std/fs.aware` (`fs::`), and locked bridges in `os_bridge/` (`io`, `fs`, `proc`, `sdl3`, `gfx3d`, `audio`, `net`).

## The 6 AI-Audit Rules (Hard Compile Errors)

| Code | Rule | Requirement |
| :--- | :--- | :--- |
| `E0301` | 1. Orphan Functions | Every `fn` must be statically reachable from `main()`. |
| `E0302` | 2. Unread / Dead-End Writes | Every param, local, struct/comp field, and write must be read (prefix intentionally unused locals/params with `__`). |
| `E0303` | 3. Explicit `r`/`w` Contracts | Core functions must declare exact `r [...] w [...]` capabilities; imported modules obey caller ceilings. |
| `E0304` | 4. Two-Zone OS Bridge | `extern fn` only in `os_bridge/` or `ext/<name>/<name>.aware`; symbols & SHA-256 hashes pinned in `bridge.lock`; inward-only calls; callers must declare required bridge `r`/`w` effects. |
| `E0305` | 5. Component-Scoped `try` | `try <policy> (CompA, ...)` may only touch listed components (no outer mutations); every listed component must be used and permitted. |
| `E0306` | 6. Mandatory `alive()` Guard | Every `lease comp` handle read/write must live inside `if alive(x) { ... } else { ... }`. |

## Scoped Memory & Liveness (`brief` / `loan` / `alive`)

- **`brief { ... }`** — O(1) bump scratch arena for temporary strings (`+`, `int_to_str`, `float_to_str_fixed`, `.slice`). **Mandatory inside loops**; cannot escape (copy to `Str<N>` to persist).
- **`loan { ... }`** — Deterministic auto-freed heap scope for runtime-sized buffers (`file_read(path)` requires `r [OsFs]` and an enclosing `loan { ... }`). Cannot escape (copy to `Str<N>` or parse).
- **`if alive(h) { ... } else { ... }`** — Mandatory liveness guard with `else` branch for `lease comp` handles.

## Module & Extension Layout (`std/`, `os_bridge/`, `lib/<name>/`, `ext/<name>/`)

| Folder | Purpose | `extern fn`? | `bridge.lock`? | AI-Audit & Tooling |
| :--- | :--- | :---: | :---: | :--- |
| `std/` | Built-in standard library (`str`, `vec`, `rng`, `fs`) | No | No | Audited (unused helpers tree-shaken); `api`/`lsp` |
| `os_bridge/` | Built-in Zone 1 OS/C bridges (`sdl3`, `gfx3d`, `audio`, `net`, `io`, `fs`, `proc`) | Yes | Yes | Inward-only Zone 1; `api`/`lsp` |
| `lib/<name>/` | Pure Aware drop-in modules (`lib/<name>/<name>.aware` + helper `.aware` files) | **No** (Rule 4) | **No** | Fully audited (all 6 rules), no build note; `api`/`lsp`/`rename` |
| `ext/<name>/` | Native C/C++/Zig/Rust FFI mods (`<name>.aware`, `*.c`/`*.h`, `lib*.a`, `flags.txt`) | Yes (`<name>.aware` only) | Yes (`awarec lock`) | Unaudited native build note; `api`/`lsp` (never touched by `rename`) |

Import `"lib/<name>/<name>.aware"` (pure Aware, zero `bridge.lock` entry, namespaced `<name>::...`) or `"ext/<name>/<name>.aware"` (native FFI, run `awarec lock` to pin SHA-256 + `r`/`w` exports in `bridge.lock`).

Baseline pure-Aware packs in `lib/`:
- `lib/math/math.aware`: scalar `min`/`max`/`clamp`/`lerp`/`smoothstep`, `Vec2`/`Vec3` ops, and AABB/circle/sphere overlaps (`r [] w []`).
- `lib/config/config.aware`: `key=value` config `parse`, `get_*` (with fallback), `set*`, and `loan`/`brief`-safe `load`/`save`.
- `lib/ui/ui.aware`: immediate-mode 2D UI (`panel`, `label`, clickable/keyboard `button`, `checkbox`, `0.0..1.0` `slider`) on `os_bridge/sdl3.aware`.
- `lib/log/log.aware`: leveled console + optional file-append logger (`info`, `warn`, `error`, `set_level`) inside `loan`/`brief`.
- `lib/time/time.aware`: `clamp_dt`, fixed-timestep accumulator (`FixedStep`), `Cooldown`, and `Stopwatch` timers (`r [] w []`).
- `lib/str/str.aware`: `trim`, `split`, `replace`, `starts_with`, `ends_with`, `parse_int_or`, `parse_float_or` (`r [] w []`).
- `lib/path/path.aware`: cross-platform `/` and `\` path `join`, `parent`, `filename`, and `extension` (`r [] w []`).
- `lib/json/json.aware`: fixed-capacity JSON `parse`/`stringify` (nested objects/arrays/primitives), fallback `get_*`/`as_*`, and `new_*`/`add_*`/`set_*` builders (`r [] w []`).
- `lib/pool/pool.aware`: sparse-set generational handle pool up to `1024` slots (`new`, `spawn`, `kill` -> `(dst_idx, src_idx)`, `is_alive`, `get_dense_idx`, `handle_at`) (`r [] w []`).
- `lib/arena/arena.aware`: checkpoint scratch allocators (`RangeArena` zero-storage `alloc_range` + `Arena` `Int` scratch up to `1024` via `save`/`restore`/`clear`/`push`/`get`/`set`) (`r [] w []`).
- `lib/reduce/reduce.aware`: cache-line-strided (`REDUCE_STRIDE = 8`) deterministic `ReduceInt`/`ReduceFloat` worker-local reductions (`new*`, `reset*`, `set*`, `add*`, `get*`, `sum*`, `min_val*`, `max_val*`) (`r [] w []`).
"#;

const TEMPLATE_MAIN_AWARE: &str = r#"// Starter Aware project generated by `awarec init`.

comp Health {
    hp: Int,
}

fn main() -> Int r [Health] w [Health, OsConsole] {
    Health[0].hp = 100;

    try clamp (Health) {
        Health[0].hp -= 25;
    }

    os_log("aware_ready_hp", Health[0].hp);
    return 0;
}
"#;

const TEMPLATE_CLI_MAIN_AWARE: &str = r#"// Minimal pure Aware CLI starter generated by `awarec init --template cli`.
import "std/rng.aware";

fn roll_sum(seed: Int, count: Int, sides: Int) -> Int r [] w [] {
    let mut state = rng::rng_new(seed);
    let mut total = 0;
    for _ in 0..count {
        let draw = rng::rng_range(state, 1, sides + 1);
        state = draw.rng;
        total += draw.value;
    }
    return total;
}

fn main() -> Int r [] w [OsConsole] {
    let sum = roll_sum(42, 3, 20);
    os_log("3d20_total", sum);
    return 0;
}
"#;

const TEMPLATE_CLI_TEST_AWARE: &str = r#"// Deterministic unit test for `std/rng.aware` generated by `awarec init --template cli`.
// Run with: awarec test
import "std/rng.aware";

fn check_determinism(seed: Int) -> Bool r [] w [] {
    let a = rng::rng_next_int(rng::rng_new(seed));
    let b = rng::rng_next_int(rng::rng_new(seed));
    return a.value == b.value && a.rng.state == b.rng.state;
}

fn check_range_bounds(seed: Int) -> Bool r [] w [] {
    let mut state = rng::rng_new(seed);
    for _ in 0..32 {
        let draw = rng::rng_range(state, 1, 7);
        state = draw.rng;
        if (draw.value < 1 || draw.value >= 7) {
            return false;
        }
    }
    let f = rng::rng_float(state);
    return f.value >= 0.0 && f.value < 1.0 && f.rng.state != 0;
}

fn main() -> Int r [] w [OsConsole] {
    if (!check_determinism(0) || !check_determinism(1337)) {
        os_println("FAIL: rng determinism");
        return 1;
    }
    if (!check_range_bounds(42)) {
        os_println("FAIL: rng range/float bounds");
        return 1;
    }
    os_println("PASS: std/rng unit tests");
    return 0;
}
"#;

const TEMPLATE_APP2D_MAIN_AWARE: &str = r#"// Minimal 2D window + HUD + input + audio starter generated by `awarec init --template app2d`.
import "os_bridge/sdl3.aware";
import "os_bridge/audio.aware";

const WIN_W: Int = 800;
const WIN_H: Int = 600;
const PLAYER_SIZE: Int = 36;
const MOVE_SPEED: Float = 260.0;

comp AppState {
    x: Float,
    y: Float,
    score: Int,
    beep_cooldown: Float,
}

fn update_app(dt: Float) -> Void r [AppState, Input] w [AppState, Audio] {
    let mut dx = 0.0;
    let mut dy = 0.0;
    if (input_key_down(KEY_A) != 0 || input_key_down(KEY_LEFT) != 0) {
        dx -= 1.0;
    }
    if (input_key_down(KEY_D) != 0 || input_key_down(KEY_RIGHT) != 0) {
        dx += 1.0;
    }
    if (input_key_down(KEY_W) != 0 || input_key_down(KEY_UP) != 0) {
        dy -= 1.0;
    }
    if (input_key_down(KEY_S) != 0 || input_key_down(KEY_DOWN) != 0) {
        dy += 1.0;
    }

    let max_x = (WIN_W - PLAYER_SIZE) as Float;
    let max_y = (WIN_H - PLAYER_SIZE) as Float;
    AppState[0].x = clamp(AppState[0].x + dx * MOVE_SPEED * dt, 0.0, max_x);
    AppState[0].y = clamp(AppState[0].y + dy * MOVE_SPEED * dt, 0.0, max_y);

    if (AppState[0].beep_cooldown > 0.0) {
        AppState[0].beep_cooldown = max(0.0, AppState[0].beep_cooldown - dt);
    }
    if (input_key_down(KEY_SPACE) != 0 && AppState[0].beep_cooldown <= 0.0) {
        if (audio_beep(520, 75) >= 0) {
            AppState[0].score += 1;
        }
        AppState[0].beep_cooldown = 0.2;
    }
}

fn render_app() -> Void r [AppState] w [Display] {
    display_clear(18, 22, 32);

    // 2D player square
    let px = AppState[0].x as Int;
    let py = AppState[0].y as Int;
    display_draw_rect(px, py, PLAYER_SIZE, PLAYER_SIZE, 90, 210, 255);

    // 2D HUD bar and text
    display_draw_rect(0, 0, WIN_W, 34, 12, 15, 22);
    brief {
        let hud = "WASD/Arrows: Move | SPACE: Beep | ESC: Quit | Score: "
            + int_to_str(AppState[0].score);
        display_draw_text(hud, 12, 12, 235, 240, 248);
    }
    display_present();
}

fn main() -> Int r [AppState, Input, Time] w [AppState, Display, Audio] {
    if (display_open("Aware 2D App", WIN_W, WIN_H) == 0) {
        return 1;
    }
    if (audio_init()) {
        audio_set_master_volume(0.8);
    }

    AppState[0].x = 380.0;
    AppState[0].y = 280.0;
    AppState[0].score = 0;
    AppState[0].beep_cooldown = 0.0;

    let mut running = true;
    while (running) {
        if (input_poll() == 1 || input_key_down(KEY_ESC) != 0) {
            running = false;
            continue;
        }
        let dt = clamp(time_delta(), 0.0, 0.1);
        update_app(dt);
        render_app();
    }

    audio_shutdown();
    display_close();
    return 0;
}
"#;

const TEMPLATE_GAME3D_MAIN_AWARE: &str = r#"// Minimal 3D gfx3d + audio + fixed-timestep loop starter generated by `awarec init --template game3d`.
// Run with OpenGL (default): awarec run
// Run with Vulkan 1.4:       awarec run --gfx3d=vulkan
import "os_bridge/gfx3d.aware";
import "os_bridge/audio.aware";

const WIN_W: Int = 1280;
const WIN_H: Int = 720;
const FIXED_DT: Float = 0.016666667;

comp SimState {
    angle: Float,
    cam_yaw: Float,
    ticks: Int,
    beep_cooldown: Float,
}

fn build_pyramid_mesh() -> Int r [] w [Display] {
    // 11 floats per vertex: px, py, pz, nx, ny, nz, r, g, b, u, v
    let verts: [Float; 44] = [
        // Apex
         0.0,  0.9,  0.0,   0.0,  1.0,  0.0,   1.0, 0.85, 0.30,  0.5, 0.0,
        // Base front-left
        -0.8, -0.5,  0.8,  -0.6,  0.3,  0.6,   0.25, 0.75, 1.0,  0.0, 1.0,
        // Base front-right
         0.8, -0.5,  0.8,   0.6,  0.3,  0.6,   0.35, 0.95, 0.55, 1.0, 1.0,
        // Base back
         0.0, -0.5, -0.9,   0.0,  0.3, -0.9,   0.95, 0.40, 0.55, 0.5, 1.0
    ];
    let indices: [Int; 12] = [
        0, 1, 2,
        0, 2, 3,
        0, 3, 1,
        1, 3, 2
    ];
    return gfx3d_mesh_create(verts, indices);
}

fn step_fixed(dt: Float) -> Void r [SimState, Input] w [SimState, Audio] {
    SimState[0].angle += 1.2 * dt;
    SimState[0].ticks += 1;

    if (gfx3d_key_down(KEY_A) != 0 || gfx3d_key_down(KEY_LEFT) != 0) {
        SimState[0].cam_yaw -= 1.8 * dt;
    }
    if (gfx3d_key_down(KEY_D) != 0 || gfx3d_key_down(KEY_RIGHT) != 0) {
        SimState[0].cam_yaw += 1.8 * dt;
    }

    if (SimState[0].beep_cooldown > 0.0) {
        SimState[0].beep_cooldown = max(0.0, SimState[0].beep_cooldown - dt);
    }
    if (gfx3d_key_down(KEY_SPACE) != 0 && SimState[0].beep_cooldown <= 0.0) {
        gfx3d_audio_beep(440.0, 65);
        SimState[0].beep_cooldown = 0.25;
    }
}

fn render_frame(mesh: Int) -> Void r [SimState, Display] w [Display] {
    let eye_x = sin(SimState[0].cam_yaw) * 3.6;
    let eye_z = cos(SimState[0].cam_yaw) * 3.6;

    gfx3d_begin_frame(0.07, 0.09, 0.14);
    gfx3d_set_camera(eye_x, 1.4, eye_z, 0.0, 0.0, 0.0, 60.0, 0.1, 100.0);
    gfx3d_set_ambient(0.24, 0.26, 0.32);
    gfx3d_set_light(0.5, 0.85, 0.6, 1.0, 0.98, 0.92);

    gfx3d_bind_texture(0);
    gfx3d_draw_mesh_trs(mesh, 0.0, 0.0, 0.0, 0.0, SimState[0].angle, 0.0, 1.0, 1.0, 1.0);

    gfx3d_draw_rect(12.0, 12.0, 460.0, 32.0, 0.04, 0.05, 0.09, 0.75);
    brief {
        let hud = gfx3d_backend_name()
            + " | Ticks: "
            + int_to_str(SimState[0].ticks)
            + " | A/D: Orbit | SPACE: Beep";
        gfx3d_draw_text(hud, 20.0, 22.0, 2.0, 0.92, 0.95, 1.0, 1.0);
    }
    gfx3d_end_frame();
}

fn main() -> Int r [SimState, Display, Input, Time] w [SimState, Display, Audio] {
    if (gfx3d_open("Aware 3D Game", WIN_W, WIN_H) == 0) {
        return 1;
    }
    if (audio_init()) {
        audio_set_master_volume(0.8);
    }

    let mesh = build_pyramid_mesh();
    if (mesh < 0) {
        audio_shutdown();
        gfx3d_close();
        return 1;
    }

    SimState[0].angle = 0.0;
    SimState[0].cam_yaw = 0.0;
    SimState[0].ticks = 0;
    SimState[0].beep_cooldown = 0.0;

    let mut accum = 0.0;
    let mut running = true;
    while (running) {
        if (gfx3d_poll_event() == 1 || gfx3d_key_down(KEY_ESC) != 0) {
            running = false;
            continue;
        }
        let dt = clamp(gfx3d_time_delta(), 0.0, 0.1);
        accum += dt;
        while (accum >= FIXED_DT) {
            step_fixed(FIXED_DT);
            accum -= FIXED_DT;
        }
        render_frame(mesh);
    }

    gfx3d_mesh_destroy(mesh);
    audio_shutdown();
    gfx3d_close();
    return 0;
}
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InitTemplate {
    Default,
    Cli,
    App2d,
    Game3d,
}

impl InitTemplate {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw.to_ascii_lowercase().as_str() {
            "cli" => Ok(InitTemplate::Cli),
            "app2d" => Ok(InitTemplate::App2d),
            "game3d" => Ok(InitTemplate::Game3d),
            other => Err(format!(
                "unknown template '{other}' (expected 'cli', 'app2d', or 'game3d')"
            )),
        }
    }
}

const TEMPLATE_GITIGNORE: &str = r#"# Compiled binaries & object files
main
*.exe
*.out
*.o
*.obj

# Temporary C codegen outputs (keep Zone 1 C bridge sources tracked)
*.c
!os_bridge/*.c

# Build & runtime artifacts
target/
*.dat
"#;

fn version_string() -> &'static str {
    concat!("awarec ", env!("CARGO_PKG_VERSION"))
}

fn flags_before_separator(args: &[String]) -> &[String] {
    match args.iter().position(|arg| arg == "--") {
        Some(pos) => &args[..pos],
        None => args,
    }
}

fn has_version_flag(args: &[String]) -> bool {
    flags_before_separator(args)
        .iter()
        .any(|arg| arg == "--version" || arg == "-V")
}

fn has_help_flag(args: &[String]) -> bool {
    flags_before_separator(args)
        .iter()
        .any(|arg| arg == "--help" || arg == "-h")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompileMode {
    Direct,
    Build,
    Run,
    Test,
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        process::exit(1);
    }

    if has_version_flag(&args) {
        println!("{}", version_string());
        return;
    }

    if has_help_flag(&args) {
        println!("{}", usage_text());
        return;
    }

    match args[0].as_str() {
        "run" => {
            compile_command(&args[1..], CompileMode::Run);
            return;
        }
        "build" => {
            compile_command(&args[1..], CompileMode::Build);
            return;
        }
        "test" => {
            compile_command(&args[1..], CompileMode::Test);
            return;
        }
        "check" => {
            check_command(&args[1..]);
            return;
        }
        "api" => {
            api_command(&args[1..]);
            return;
        }
        "rename" => {
            rename_command(&args[1..]);
            return;
        }
        "lsp" => {
            if !args[1..].is_empty() {
                eprintln!("awarec lsp: unexpected argument '{}'", args[1]);
                print_usage();
                process::exit(1);
            }
            let code = lsp::run_stdio_lsp();
            if code != 0 {
                process::exit(code);
            }
            return;
        }
        "doctor" => {
            if !args[1..].is_empty() {
                eprintln!("awarec doctor: unexpected argument '{}'", args[1]);
                print_usage();
                process::exit(1);
            }
            let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let report = doctor::run_doctor(&cwd);
            print!("{}", report.format());
            if report.has_required_failures() {
                process::exit(1);
            }
            return;
        }
        "init" => {
            let mut target_dir: Option<PathBuf> = None;
            let mut force = false;
            let mut template = InitTemplate::Default;
            let mut idx = 1;
            while idx < args.len() {
                let arg = &args[idx];
                if arg == "--force" || arg == "-f" {
                    force = true;
                } else if arg == "--template" || arg == "-t" {
                    idx += 1;
                    if idx >= args.len() {
                        eprintln!("awarec init: '--template' requires a value ('cli', 'app2d', or 'game3d')");
                        print_usage();
                        process::exit(1);
                    }
                    template = match InitTemplate::parse(&args[idx]) {
                        Ok(t) => t,
                        Err(err) => {
                            eprintln!("awarec init: {err}");
                            process::exit(1);
                        }
                    };
                } else if let Some(val) = arg.strip_prefix("--template=") {
                    template = match InitTemplate::parse(val) {
                        Ok(t) => t,
                        Err(err) => {
                            eprintln!("awarec init: {err}");
                            process::exit(1);
                        }
                    };
                } else if arg.starts_with('-') {
                    eprintln!("awarec init: unknown option '{arg}'");
                    print_usage();
                    process::exit(1);
                } else if target_dir.is_none() {
                    target_dir = Some(PathBuf::from(arg));
                } else {
                    eprintln!("awarec init: unexpected extra argument '{arg}'");
                    print_usage();
                    process::exit(1);
                }
                idx += 1;
            }
            let dir = target_dir.unwrap_or_else(|| PathBuf::from("."));
            match scaffold_project_with_template(&dir, force, template) {
                Ok(report) => {
                    println!("awarec: initialized project in '{}'", dir.display());
                    for rel in &report.written {
                        println!("  created: {}/{rel}", dir.display());
                    }
                    if report.win32_written > 0 {
                        println!(
                            "  created: {}/os_bridge/win32/ ({} SDL3 MinGW SDK file(s))",
                            dir.display(),
                            report.win32_written
                        );
                    }
                    for rel in &report.skipped {
                        println!(
                            "  skipped: {}/{rel} (already exists; pass --force to overwrite)",
                            dir.display()
                        );
                    }
                    if report.win32_skipped > 0 {
                        println!(
                            "  skipped: {}/os_bridge/win32/ ({} existing file(s); pass --force to overwrite)",
                            dir.display(),
                            report.win32_skipped
                        );
                    }
                    println!(
                        "  tip: add optional pure-Aware lib/ packs anytime with `awarec add pool|arena|reduce|all`"
                    );
                }
                Err(err) => {
                    eprintln!("awarec init: {err}");
                    process::exit(1);
                }
            }
            return;
        }
        "add" => {
            add_command(&args[1..]);
            return;
        }
        "lock" => {
            if args.len() > 2 {
                eprintln!("awarec: 'lock' accepts at most one directory argument");
                print_usage();
                process::exit(1);
            }
            let dir = if args.len() == 2 {
                Path::new(&args[1])
            } else {
                Path::new(".")
            };
            match generate_bridge_lock(dir) {
                Ok(lock) => {
                    println!(
                        "awarec: updated '{}' ({} locked file(s), {} export(s))",
                        dir.join("bridge.lock").display(),
                        lock.files.len(),
                        lock.exports.len()
                    );
                    for f in &lock.files {
                        println!("  file   {}  sha256={}", f.path, f.sha256);
                    }
                    let mut exports: Vec<_> = lock.exports.values().collect();
                    exports.sort_by(|a, b| a.name.cmp(&b.name));
                    for e in exports {
                        println!(
                            "  export {} from {} r=[{}] w=[{}]",
                            e.name,
                            e.source_file,
                            e.reads.join(", "),
                            e.writes.join(", ")
                        );
                    }
                }
                Err(err) => {
                    eprintln!("awarec lock: {err}");
                    process::exit(1);
                }
            }
            return;
        }
        _ => {}
    }

    compile_command(&args, CompileMode::Direct);
}

struct ScaffoldReport {
    written: Vec<&'static str>,
    skipped: Vec<&'static str>,
    win32_written: usize,
    win32_skipped: usize,
}

#[cfg(test)]
fn scaffold_project(dir: &Path, force: bool) -> Result<ScaffoldReport, String> {
    scaffold_project_with_template(dir, force, InitTemplate::Default)
}

fn scaffold_project_with_template(
    dir: &Path,
    force: bool,
    template: InitTemplate,
) -> Result<ScaffoldReport, String> {
    let bridge_dir = dir.join("os_bridge");
    fs::create_dir_all(&bridge_dir).map_err(|err| {
        format!(
            "failed to create directory '{}': {err}",
            bridge_dir.display()
        )
    })?;
    let std_dir = dir.join("std");
    fs::create_dir_all(&std_dir).map_err(|err| {
        format!(
            "failed to create directory '{}': {err}",
            std_dir.display()
        )
    })?;

    let main_template = match template {
        InitTemplate::Default => TEMPLATE_MAIN_AWARE,
        InitTemplate::Cli => TEMPLATE_CLI_MAIN_AWARE,
        InitTemplate::App2d => TEMPLATE_APP2D_MAIN_AWARE,
        InitTemplate::Game3d => TEMPLATE_GAME3D_MAIN_AWARE,
    };

    let mut files: Vec<(&'static str, &'static str)> = vec![
        ("os_bridge/io.aware", EMBED_IO_AWARE),
        ("os_bridge/fs.aware", EMBED_FS_AWARE),
        ("os_bridge/proc.aware", EMBED_PROC_AWARE),
        ("os_bridge/sdl3.aware", EMBED_SDL3_AWARE),
        ("os_bridge/sdl3_bridge.h", EMBED_SDL3_BRIDGE_H),
        ("os_bridge/sdl3_bridge.c", EMBED_SDL3_BRIDGE_C),
        ("os_bridge/gfx3d.aware", EMBED_GFX3D_AWARE),
        ("os_bridge/gfx3d_gl_bridge.h", EMBED_GFX3D_GL_BRIDGE_H),
        ("os_bridge/gfx3d_gl_bridge.c", EMBED_GFX3D_GL_BRIDGE_C),
        ("os_bridge/gfx3d_vk_bridge.h", EMBED_GFX3D_VK_BRIDGE_H),
        ("os_bridge/gfx3d_vk_bridge.c", EMBED_GFX3D_VK_BRIDGE_C),
        ("os_bridge/gfx3d_hud2d.h", EMBED_GFX3D_HUD2D_H),
        ("os_bridge/gfx3d_glb_loader.h", EMBED_GFX3D_GLB_LOADER_H),
        ("os_bridge/gfx3d_glb_loader.c", EMBED_GFX3D_GLB_LOADER_C),
        ("os_bridge/audio.aware", EMBED_AUDIO_AWARE),
        ("os_bridge/audio_bridge.h", EMBED_AUDIO_BRIDGE_H),
        ("os_bridge/audio_bridge.c", EMBED_AUDIO_BRIDGE_C),
        ("os_bridge/net.aware", EMBED_NET_AWARE),
        ("os_bridge/net_bridge.h", EMBED_NET_BRIDGE_H),
        ("os_bridge/net_bridge.c", EMBED_NET_BRIDGE_C),
        ("os_bridge/cgltf.h", EMBED_CGLTF_H),
        ("os_bridge/stb_image.h", EMBED_STB_IMAGE_H),
        ("std/str.aware", EMBED_STD_STR_AWARE),
        ("std/vec.aware", EMBED_STD_VEC_AWARE),
        ("std/fs.aware", EMBED_STD_FS_AWARE),
        ("std/rng.aware", EMBED_STD_RNG_AWARE),
        ("bridge.lock", EMBED_BRIDGE_LOCK),
        ("GEMINI.md", TEMPLATE_GEMINI_CHEATSHEET),
        ("main.aware", main_template),
        (".gitignore", TEMPLATE_GITIGNORE),
    ];
    if template == InitTemplate::Cli {
        files.push(("main_test.aware", TEMPLATE_CLI_TEST_AWARE));
    }

    let mut report = ScaffoldReport {
        written: Vec::new(),
        skipped: Vec::new(),
        win32_written: 0,
        win32_skipped: 0,
    };

    for (rel, content) in files {
        let dest = dir.join(rel);
        if !force && dest.exists() {
            report.skipped.push(rel);
            continue;
        }
        fs::write(&dest, content).map_err(|err| format!("failed to write {rel}: {err}"))?;
        report.written.push(rel);
    }

    for &(rel, bytes) in EMBED_WIN32_ASSETS {
        let dest = dir.join(rel);
        if !force && dest.exists() {
            report.win32_skipped += 1;
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                format!("failed to create directory '{}': {err}", parent.display())
            })?;
        }
        fs::write(&dest, bytes).map_err(|err| format!("failed to write {rel}: {err}"))?;
        report.win32_written += 1;
    }

    Ok(report)
}

fn add_command(args: &[String]) {
    let mut force = false;
    let mut requested: Vec<&str> = Vec::new();

    for arg in args {
        if arg == "--force" || arg == "-f" {
            force = true;
        } else if arg.starts_with('-') {
            eprintln!("awarec add: unknown option '{arg}'");
            print_usage();
            process::exit(1);
        } else if arg == "all" {
            for &(name, _) in EMBEDDED_LIB_MODULES {
                if !requested.contains(&name) {
                    requested.push(name);
                }
            }
        } else if let Some(&(name, _)) = EMBEDDED_LIB_MODULES.iter().find(|&&(n, _)| n == arg.as_str()) {
            if !requested.contains(&name) {
                requested.push(name);
            }
        } else {
            eprintln!(
                "awarec add: unknown module '{arg}' (available: pool, arena, reduce, all)"
            );
            process::exit(1);
        }
    }

    if requested.is_empty() {
        eprintln!(
            "awarec add: expected at least one module name (available: pool, arena, reduce, all)"
        );
        print_usage();
        process::exit(1);
    }

    let mut written = 0usize;
    let mut skipped = 0usize;

    for name in requested {
        let Some(&(_, content)) = EMBEDDED_LIB_MODULES.iter().find(|&&(n, _)| n == name) else {
            continue;
        };
        let rel = format!("lib/{name}/{name}.aware");
        let dest = Path::new(&rel);
        let existed = dest.exists();
        if existed && !force {
            println!("  skipped: {rel} (already exists; pass --force to overwrite)");
            skipped += 1;
            continue;
        }
        if let Some(parent) = dest.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                eprintln!(
                    "awarec add: failed to create directory '{}': {err}",
                    parent.display()
                );
                process::exit(1);
            }
        }
        if let Err(err) = fs::write(dest, content) {
            eprintln!("awarec add: failed to write '{rel}': {err}");
            process::exit(1);
        }
        if existed {
            println!("  overwrote: {rel}");
        } else {
            println!("  created: {rel}");
        }
        written += 1;
    }

    println!("awarec add: {written} written, {skipped} skipped");
}

struct CompileConfig {
    show_tokens: bool,
    show_ast: bool,
    emit_c: bool,
    test_mode: bool,
    prop_seed: Option<u64>,
    target: TargetPlatform,
    gfx3d_backend: Gfx3dBackend,
    gfx3d_explicit: bool,
    output_path: Option<PathBuf>,
    extra_link_flags: Vec<String>,
    extra_include_dirs: Vec<PathBuf>,
    extra_c_sources: Vec<PathBuf>,
    program_args: Vec<String>,
}

fn discover_test_files_in_dir(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.ends_with("_test.aware") {
                    found.push(name.to_string());
                }
            }
        }
    }
    found.sort();
    found
}

fn check_command(args: &[String]) {
    let mut json_output = false;
    let mut test_mode = false;
    let mut file_path: Option<String> = None;

    for arg in args {
        match arg.as_str() {
            "--json" => json_output = true,
            "--test" => test_mode = true,
            _ if arg.starts_with('-') => {
                eprintln!("awarec check: unknown option '{arg}'");
                print_usage();
                process::exit(1);
            }
            _ => {
                if file_path.is_some() {
                    eprintln!("awarec check: multiple input files are not supported");
                    print_usage();
                    process::exit(1);
                }
                file_path = Some(arg.clone());
            }
        }
    }

    let defaulted_to_main = file_path.is_none();
    let path = file_path.unwrap_or_else(|| "main.aware".to_string());
    if defaulted_to_main && !Path::new(&path).is_file() {
        let msg = "could not find './main.aware' in the current directory".to_string();
        if json_output {
            let err_diag = diag::StructuredDiagnostic {
                file: path,
                line: 1,
                column: 1,
                end_line: 1,
                end_column: 1,
                severity: "error",
                code: "E0001".to_string(),
                message: msg,
                help: None,
            };
            print!("{}", diag::format_diagnostics_json(&[err_diag]));
        } else {
            eprintln!("awarec check: {msg}.");
            eprintln!(
                "  Pass a file path (`awarec check path/to/app.aware`) or create a starter project with `awarec init`."
            );
        }
        process::exit(1);
    }

    let source = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(err) => {
            let msg = format!("failed to read '{path}': {err}");
            if json_output {
                let err_diag = diag::StructuredDiagnostic {
                    file: path,
                    line: 1,
                    column: 1,
                    end_line: 1,
                    end_column: 1,
                    severity: "error",
                    code: "E0001".to_string(),
                    message: msg,
                    help: None,
                };
                print!("{}", diag::format_diagnostics_json(&[err_diag]));
            } else {
                eprintln!("awarec check: {msg}");
            }
            process::exit(1);
        }
    };

    let result = diag::check_source_in_memory(Path::new(&path), &path, &source, test_mode);
    if json_output {
        print!("{}", diag::format_diagnostics_json(&result.diagnostics));
        if result.has_errors {
            process::exit(1);
        }
        return;
    }

    if result.has_errors {
        let proj_root = find_project_root_for(Path::new(&path));
        for d in &result.diagnostics {
            let err_src =
                diag::load_source_for_file(&d.file, &path, &source, proj_root.as_deref());
            let span = if d.line > 0 && d.column > 0 {
                let width = if d.end_line == d.line && d.end_column > d.column {
                    d.end_column - d.column
                } else {
                    1
                };
                Some(lexer::Span::new(0, width, d.line, d.column))
            } else {
                None
            };
            let formatted = diag::format_diagnostic(
                &diag::Diagnostic {
                    code: &d.code,
                    message: &d.message,
                    file: &d.file,
                    span,
                    help: d.help.as_deref(),
                },
                err_src.as_deref(),
            );
            eprint!("{formatted}");
        }
        let err_count = result
            .diagnostics
            .iter()
            .filter(|d| d.severity == "error")
            .count();
        eprintln!("awarec: check aborted due to {err_count} error(s)");
        process::exit(1);
    }

    for d in &result.diagnostics {
        eprintln!("warning: {}:{}:{}: {}", d.file, d.line, d.column, d.message);
    }
    println!(
        "awarec: '{path}' passed Stages 1-3 cleanly ({} tokens, {} top-level items)",
        result.token_count, result.item_count
    );
}

fn api_command(args: &[String]) {
    let mut json_output = false;
    let mut raw_paths: Vec<String> = Vec::new();

    for arg in args {
        match arg.as_str() {
            "--json" => json_output = true,
            _ if arg.starts_with('-') => {
                eprintln!("awarec api: unknown option '{arg}'");
                print_usage();
                process::exit(1);
            }
            _ => raw_paths.push(arg.clone()),
        }
    }

    let paths = match symbols::collect_aware_files_with_options(&raw_paths, false, true) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("awarec api: {err}");
            process::exit(1);
        }
    };

    if paths.is_empty() {
        eprintln!("awarec api: no '.aware' source files found");
        process::exit(1);
    }

    let ws = match symbols::WorkspaceIndex::build(&paths, false) {
        Ok(idx) => idx,
        Err(err) => {
            eprintln!("awarec api: {err}");
            process::exit(1);
        }
    };

    if json_output {
        print!("{}", ws.format_api_json());
    } else {
        print!("{}", ws.format_api_text());
    }
}

fn rename_command(args: &[String]) {
    let mut dry_run = false;
    let mut json_output = false;
    let mut positionals: Vec<String> = Vec::new();

    for arg in args {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--json" => json_output = true,
            _ if arg.starts_with('-') => {
                eprintln!("awarec rename: unknown option '{arg}'");
                print_usage();
                process::exit(1);
            }
            _ => positionals.push(arg.clone()),
        }
    }

    if positionals.len() < 2 {
        eprintln!("awarec rename: expected `<old> <new> [path...]`");
        print_usage();
        process::exit(1);
    }

    let old_name = &positionals[0];
    let new_name = &positionals[1];
    let raw_paths = &positionals[2..];

    let raw_collected = match symbols::collect_aware_files_with_options(raw_paths, false, false) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("awarec rename: {err}");
            process::exit(1);
        }
    };

    // Never touch or rename files living inside `ext/`.
    let mut paths: Vec<PathBuf> = Vec::new();
    for p in raw_collected {
        let abs = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        let root = find_project_root_for(&abs);
        if symbols::is_ext_path(&abs, root.as_deref()) {
            continue;
        }
        paths.push(p);
    }

    if paths.is_empty() {
        eprintln!("awarec rename: no '.aware' source files found");
        process::exit(1);
    }

    let ws = match symbols::WorkspaceIndex::build(&paths, true) {
        Ok(idx) => idx,
        Err(err) => {
            eprintln!("awarec rename: {err}");
            process::exit(1);
        }
    };

    let edits = match ws.plan_rename(old_name, new_name) {
        Ok(e) => e,
        Err(err) => {
            eprintln!("awarec rename: {err}");
            process::exit(1);
        }
    };

    let mut unique_files: Vec<&str> = edits.iter().map(|e| e.file.as_str()).collect();
    unique_files.sort();
    unique_files.dedup();
    let file_count = unique_files.len();

    if dry_run {
        if json_output {
            print!("{}", symbols::format_rename_edits_json(&edits));
        } else {
            for e in &edits {
                println!("{}:{}:{}: {} -> {}", e.file, e.line, e.col, e.old, e.new);
            }
            println!(
                "awarec rename (dry-run): {} edit(s) across {} file(s)",
                edits.len(),
                file_count
            );
        }
        return;
    }

    let modified = match symbols::apply_rename_edits(&edits) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("awarec rename: {err}");
            process::exit(1);
        }
    };

    // Verify renamed files: run full Stage 1-3 check on indexed entry files containing `fn main`,
    // or verify modified files still lex and parse cleanly if no entry file is present.
    let entry_files: Vec<(&str, &Path)> = ws
        .files
        .iter()
        .filter(|f| f.functions.iter().any(|func| func.name == "main"))
        .map(|f| (f.file.as_str(), f.abs_path.as_path()))
        .collect();

    let mut post_check_errors: Vec<String> = Vec::new();
    if !entry_files.is_empty() {
        for (display, abs_path) in entry_files {
            match fs::read_to_string(abs_path) {
                Ok(updated_src) => {
                    let res = diag::check_source_in_memory(abs_path, display, &updated_src, false);
                    if res.has_errors {
                        for d in res.diagnostics.into_iter().filter(|d| d.severity == "error") {
                            post_check_errors.push(format!(
                                "{}:{}:{}: [{}] {}",
                                d.file, d.line, d.column, d.code, d.message
                            ));
                        }
                    }
                }
                Err(err) => {
                    post_check_errors.push(format!("failed to re-read '{display}': {err}"));
                }
            }
        }
    } else {
        for (display, abs_path) in &modified {
            match fs::read_to_string(abs_path) {
                Ok(updated_src) => {
                    if let Err(err) =
                        symbols::FileIndex::from_source(display, abs_path.clone(), &updated_src)
                    {
                        post_check_errors.push(err);
                    }
                }
                Err(err) => {
                    post_check_errors.push(format!("failed to re-read '{display}': {err}"));
                }
            }
        }
    }

    if json_output {
        print!("{}", symbols::format_rename_edits_json(&edits));
        if !post_check_errors.is_empty() {
            for err in &post_check_errors {
                eprintln!("awarec rename: post-check error: {err}");
            }
            process::exit(1);
        }
        return;
    }

    for e in &edits {
        println!("{}:{}:{}: {} -> {}", e.file, e.line, e.col, e.old, e.new);
    }
    if !post_check_errors.is_empty() {
        for err in &post_check_errors {
            eprintln!("awarec rename: post-check error: {err}");
        }
        eprintln!(
            "awarec rename: applied {} edit(s) across {} file(s), but post-rename check reported {} error(s)",
            edits.len(),
            modified.len(),
            post_check_errors.len()
        );
        process::exit(1);
    }

    println!(
        "awarec rename: applied {} edit(s) across {} file(s); check passed",
        edits.len(),
        modified.len()
    );
}

fn compile_command(args: &[String], mode: CompileMode) {
    let mut show_tokens = false;
    let mut show_ast = false;
    let mut emit_c = false;
    let mut test_mode = mode == CompileMode::Test;
    let mut prop_seed: Option<u64> = None;
    let mut target = TargetPlatform::LinuxX86_64;
    let mut gfx3d_backend = Gfx3dBackend::OpenGl;
    let mut gfx3d_explicit = false;
    let mut output_path: Option<PathBuf> = None;
    let mut file_path: Option<String> = None;
    let mut extra_link_flags: Vec<String> = Vec::new();
    let mut extra_include_dirs: Vec<PathBuf> = Vec::new();
    let mut extra_c_sources: Vec<PathBuf> = Vec::new();
    let mut program_args: Vec<String> = Vec::new();

    let (compiler_args, forwarded_args) = match args.iter().position(|a| a == "--") {
        Some(pos) => (&args[..pos], &args[pos + 1..]),
        None => (args, &[][..]),
    };
    if !forwarded_args.is_empty() {
        if !matches!(mode, CompileMode::Run | CompileMode::Test) {
            eprintln!("awarec: '-- <args>' program argument forwarding is only supported with `awarec run` or `awarec test`");
            print_usage();
            process::exit(1);
        }
        program_args.extend(forwarded_args.iter().cloned());
    }

    let mut idx = 0;
    while idx < compiler_args.len() {
        let arg = &compiler_args[idx];
        match arg.as_str() {
            "--tokens" => show_tokens = true,
            "--ast" => show_ast = true,
            "--emit-c" => emit_c = true,
            "--test" => test_mode = true,
            "--seed" => {
                idx += 1;
                if idx >= compiler_args.len() {
                    eprintln!("awarec: '--seed' requires an unsigned 64-bit integer value");
                    print_usage();
                    process::exit(1);
                }
                match compiler_args[idx].parse::<u64>() {
                    Ok(s) => prop_seed = Some(s),
                    Err(_) => {
                        eprintln!(
                            "awarec: invalid '--seed' value '{}' (expected unsigned 64-bit integer)",
                            compiler_args[idx]
                        );
                        process::exit(1);
                    }
                }
            }
            _ if arg.starts_with("--seed=") => {
                let val = &arg["--seed=".len()..];
                match val.parse::<u64>() {
                    Ok(s) => prop_seed = Some(s),
                    Err(_) => {
                        eprintln!(
                            "awarec: invalid '--seed' value '{val}' (expected unsigned 64-bit integer)"
                        );
                        process::exit(1);
                    }
                }
            }
            "--link-arg" | "--link" => {
                idx += 1;
                if idx >= compiler_args.len() {
                    eprintln!("awarec: '{arg}' requires a linker flag argument");
                    print_usage();
                    process::exit(1);
                }
                extra_link_flags.push(compiler_args[idx].clone());
            }
            "--c-src" => {
                idx += 1;
                if idx >= compiler_args.len() {
                    eprintln!("awarec: '--c-src' requires a C source file path");
                    print_usage();
                    process::exit(1);
                }
                extra_c_sources.push(PathBuf::from(&compiler_args[idx]));
            }
            "--target" => {
                idx += 1;
                if idx >= compiler_args.len() {
                    eprintln!("awarec: '--target' requires a target platform ('linux' or 'windows')");
                    print_usage();
                    process::exit(1);
                }
                target = match TargetPlatform::parse(&compiler_args[idx]) {
                    Ok(t) => t,
                    Err(err) => {
                        eprintln!("awarec: {err}");
                        process::exit(1);
                    }
                };
            }
            _ if arg.starts_with("--target=") => {
                let val = &arg["--target=".len()..];
                target = match TargetPlatform::parse(val) {
                    Ok(t) => t,
                    Err(err) => {
                        eprintln!("awarec: {err}");
                        process::exit(1);
                    }
                };
            }
            "--gfx3d" => {
                idx += 1;
                if idx >= compiler_args.len() {
                    eprintln!("awarec: '--gfx3d' requires a backend ('opengl' or 'vulkan')");
                    print_usage();
                    process::exit(1);
                }
                gfx3d_backend = match Gfx3dBackend::parse(&compiler_args[idx]) {
                    Ok(b) => b,
                    Err(err) => {
                        eprintln!("awarec: {err}");
                        process::exit(1);
                    }
                };
                gfx3d_explicit = true;
            }
            _ if arg.starts_with("--gfx3d=") => {
                let val = &arg["--gfx3d=".len()..];
                gfx3d_backend = match Gfx3dBackend::parse(val) {
                    Ok(b) => b,
                    Err(err) => {
                        eprintln!("awarec: {err}");
                        process::exit(1);
                    }
                };
                gfx3d_explicit = true;
            }
            "-o" => {
                idx += 1;
                if idx >= compiler_args.len() {
                    eprintln!("awarec: '-o' requires an output path");
                    print_usage();
                    process::exit(1);
                }
                output_path = Some(PathBuf::from(&compiler_args[idx]));
            }
            "-I" => {
                idx += 1;
                if idx >= compiler_args.len() {
                    eprintln!("awarec: '-I' requires an include directory");
                    print_usage();
                    process::exit(1);
                }
                extra_include_dirs.push(PathBuf::from(&compiler_args[idx]));
            }
            _ if arg.starts_with("-I") && arg.len() > 2 => {
                extra_include_dirs.push(PathBuf::from(&arg[2..]));
            }
            _ if (arg.starts_with("-l") || arg.starts_with("-L")) && arg.len() > 2 => {
                extra_link_flags.push(arg.clone());
            }
            _ if arg.starts_with("--") || arg.starts_with('-') => {
                eprintln!("awarec: unknown option '{arg}'");
                print_usage();
                process::exit(1);
            }
            _ => {
                if file_path.is_some() {
                    eprintln!("awarec: multiple input files are not yet supported");
                    print_usage();
                    process::exit(1);
                }
                file_path = Some(arg.clone());
            }
        }
        idx += 1;
    }

    if matches!(mode, CompileMode::Run | CompileMode::Test)
        && target == TargetPlatform::WindowsX86_64
        && !cfg!(windows)
    {
        let sub = if mode == CompileMode::Test { "test" } else { "run" };
        eprintln!(
            "awarec {sub}: cannot execute a Windows x86_64 binary directly on Linux; use `awarec build --target windows` instead."
        );
        process::exit(1);
    }

    let cfg = CompileConfig {
        show_tokens,
        show_ast,
        emit_c,
        test_mode,
        prop_seed,
        target,
        gfx3d_backend,
        gfx3d_explicit,
        output_path,
        extra_link_flags,
        extra_include_dirs,
        extra_c_sources,
        program_args,
    };

    if mode == CompileMode::Test && file_path.is_none() {
        let discovered = discover_test_files_in_dir(Path::new("."));
        if !discovered.is_empty() {
            let mut passed = 0usize;
            let mut failed = 0usize;
            for test_file in &discovered {
                println!("running {test_file}...");
                let code = compile_single_file(test_file, mode, &cfg);
                if code == 0 {
                    println!("test {test_file} ... ok");
                    passed += 1;
                } else {
                    eprintln!("test {test_file} ... FAILED (exit {code})");
                    failed += 1;
                }
            }
            println!(
                "awarec test: {passed} passed, {failed} failed ({} file(s))",
                discovered.len()
            );
            if failed > 0 {
                process::exit(1);
            }
            return;
        }
        if !Path::new("main.aware").is_file() {
            eprintln!(
                "awarec test: no '*_test.aware' files or './main.aware' found in the current directory."
            );
            eprintln!(
                "  Create a '*_test.aware' file or pass a file path (`awarec test path/to/file_test.aware`)."
            );
            process::exit(1);
        }
        let code = compile_single_file("main.aware", mode, &cfg);
        if code != 0 {
            process::exit(code);
        }
        return;
    }

    let defaulted_to_main =
        file_path.is_none() && matches!(mode, CompileMode::Run | CompileMode::Build);
    let path = match file_path {
        Some(p) => p,
        None if defaulted_to_main => "main.aware".to_string(),
        None => {
            print_usage();
            process::exit(1);
        }
    };

    if defaulted_to_main && !Path::new(&path).is_file() {
        let sub = if mode == CompileMode::Run { "run" } else { "build" };
        eprintln!(
            "awarec {sub}: could not find './main.aware' in the current directory."
        );
        eprintln!(
            "  Pass a file path (`awarec {sub} path/to/app.aware`) or create a starter project with `awarec init`."
        );
        process::exit(1);
    }

    let code = compile_single_file(&path, mode, &cfg);
    if code != 0 {
        process::exit(code);
    }
}

fn compile_single_file(path: &str, mode: CompileMode, cfg: &CompileConfig) -> i32 {
    let show_tokens = cfg.show_tokens;
    let show_ast = cfg.show_ast;
    let emit_c = cfg.emit_c;
    let test_mode = cfg.test_mode;
    let prop_seed = cfg.prop_seed;
    let target = cfg.target;
    let gfx3d_backend = cfg.gfx3d_backend;
    let gfx3d_explicit = cfg.gfx3d_explicit;
    let output_path = cfg.output_path.clone();
    let mut extra_link_flags = cfg.extra_link_flags.clone();
    let mut extra_include_dirs = cfg.extra_include_dirs.clone();
    let mut extra_c_sources = cfg.extra_c_sources.clone();
    let program_args = &cfg.program_args;

    let source = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("awarec: failed to read '{path}': {err}");
            return 1;
        }
    };

    // Stage 1: Lexer
    let tokens = match Lexer::new(&source).tokenize() {
        Ok(tokens) => tokens,
        Err(err) => {
            let formatted = diag::format_diagnostic(
                &diag::Diagnostic {
                    code: "E0101",
                    message: &err.message,
                    file: path,
                    span: Some(err.span),
                    help: diag::lex_error_help(&err.message),
                },
                Some(&source),
            );
            eprint!("{formatted}");
            return 1;
        }
    };

    let token_count = tokens.len().saturating_sub(1); // exclude trailing EOF
    if show_tokens {
        println!("=== Stage 1: Tokens ({token_count}) ===");
        for tok in &tokens {
            println!("  {:>3}:{:<3} {:?}", tok.span.line, tok.span.col, tok.kind);
        }
    }

    // Stage 2: Parser
    let program = match Parser::new(tokens).parse_program() {
        Ok(program) => program,
        Err(err) => {
            let formatted = diag::format_diagnostic(
                &diag::Diagnostic {
                    code: "E0201",
                    message: &err.message,
                    file: path,
                    span: Some(err.span),
                    help: diag::parse_error_help(&err.message),
                },
                Some(&source),
            );
            eprint!("{formatted}");
            return 1;
        }
    };

    // Stage 3: Semantic & AI-Audit Pass
    let audited = match audit_project_file_with_options(Path::new(path), &program, test_mode) {
        Ok(audited) => audited,
        Err(errors) => {
            let proj_root = find_project_root_for(Path::new(path));
            for err in &errors {
                let err_src = diag::load_source_for_file(
                    &err.file,
                    path,
                    &source,
                    proj_root.as_deref(),
                );
                let formatted = diag::format_diagnostic(
                    &diag::Diagnostic {
                        code: err.rule.error_code(),
                        message: &err.message,
                        file: &err.file,
                        span: err.span,
                        help: err.help.as_deref(),
                    },
                    err_src.as_deref(),
                );
                eprint!("{formatted}");
            }
            eprintln!(
                "awarec: compilation aborted due to {} error(s)",
                errors.len()
            );
            return 1;
        }
    };

    // Emit any non-blocking compiler warnings to stderr without halting compilation.
    for warn in &audited.warnings {
        eprintln!("{warn}");
    }

    if show_ast {
        println!("=== Stage 2: AST ===\n{program:#?}");
    }

    // Stage 4: C11 Codegen & Native/Cross Executable Build
    let has_main = audited
        .merged_program
        .items
        .iter()
        .any(|item| matches!(item, Item::Fn(f) if f.name == "main"));

    let mut cleanup_temp_bin = false;
    let out_bin = match output_path {
        Some(p) => target.normalize_output_path(p),
        None if matches!(mode, CompileMode::Run | CompileMode::Test) => {
            cleanup_temp_bin = true;
            let stem = Path::new(path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("aware_app");
            let tag = if mode == CompileMode::Test { "test" } else { "run" };
            let temp_name = format!("awarec_{tag}_{stem}_{}", process::id());
            target.normalize_output_path(env::temp_dir().join(temp_name))
        }
        None => default_output_path(Path::new(path), target),
    };
    let c_out_path = if emit_c {
        let mut p = out_bin.clone();
        p.set_extension("c");
        Some(p)
    } else {
        None
    };

    if !has_main {
        if matches!(mode, CompileMode::Run | CompileMode::Test) {
            let sub = if mode == CompileMode::Test { "test" } else { "run" };
            eprintln!("awarec {sub}: '{path}' has no 'main' function to execute");
            return 1;
        }
        if let Some(c_path) = &c_out_path {
            let c_source = match generate_c_with_options(
                path,
                &audited.fn_source_files,
                &audited.merged_program,
                &audited.bridge_modules,
                target,
                prop_seed,
            ) {
                Ok(c) => c,
                Err(err) => {
                    eprintln!("awarec: {err}");
                    return 1;
                }
            };
            if let Err(err) = fs::write(c_path, c_source) {
                eprintln!("awarec: failed to write '{}': {err}", c_path.display());
                return 1;
            }
        }
        println!(
            "awarec: '{path}' passed Stages 1-3 cleanly (library/bridge unit, no 'main' to link)"
        );
        println!("  Stage 1 (Lexer):    {token_count} tokens");
        println!("  Stage 2 (Parser):   {} top-level items", program.items.len());
        println!("  Stage 3 (AI-Audit): all 6 audit rules passed");
        if let Some(c_path) = &c_out_path {
            println!("  Stage 4 (Codegen):  emitted '{}'", c_path.display());
        }
        return 0;
    }

    let c_source = match generate_c_with_options(
        path,
        &audited.fn_source_files,
        &audited.merged_program,
        &audited.bridge_modules,
        target,
        prop_seed,
    ) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("awarec: {err}");
            return 1;
        }
    };

    let requires_sdl3 = program_uses_sdl3(
        &audited.merged_program,
        &audited.imported_files,
        &audited.bridge_modules,
        &extra_link_flags,
    );
    let requires_gfx3d = program_uses_gfx3d(
        &audited.merged_program,
        &audited.imported_files,
        &audited.bridge_modules,
        &extra_link_flags,
    );
    let requires_audio = program_uses_audio(
        &audited.merged_program,
        &audited.imported_files,
        &audited.bridge_modules,
    );
    let requires_net = program_uses_net(
        &audited.merged_program,
        &audited.imported_files,
        &audited.bridge_modules,
    );
    if requires_sdl3 {
        if let Some(root) = &audited.project_root {
            let sdl_c = root.join("os_bridge").join("sdl3_bridge.c");
            if sdl_c.is_file() && !extra_c_sources.contains(&sdl_c) {
                extra_c_sources.push(sdl_c);
            }
            let bridge_inc = root.join("os_bridge");
            if bridge_inc.is_dir() && !extra_include_dirs.contains(&bridge_inc) {
                extra_include_dirs.push(bridge_inc);
            }
        }
    }
    let mut temp_gfx3d_dir: Option<PathBuf> = None;
    if requires_gfx3d {
        let bridge_file = gfx3d_backend.bridge_c_filename();
        let mut found_backend_on_disk = false;
        let mut found_glb_on_disk = false;
        if let Some(root) = &audited.project_root {
            let bridge_dir = root.join("os_bridge");
            let gfx_c = bridge_dir.join(bridge_file);
            if gfx_c.is_file() {
                if !extra_c_sources.contains(&gfx_c) {
                    extra_c_sources.push(gfx_c);
                }
                found_backend_on_disk = true;
            }
            let glb_c = bridge_dir.join("gfx3d_glb_loader.c");
            if glb_c.is_file()
                && bridge_dir.join("cgltf.h").is_file()
                && bridge_dir.join("stb_image.h").is_file()
            {
                if !extra_c_sources.contains(&glb_c) {
                    extra_c_sources.push(glb_c);
                }
                found_glb_on_disk = true;
            }
            if bridge_dir.is_dir() && !extra_include_dirs.contains(&bridge_dir) {
                extra_include_dirs.push(bridge_dir);
            }
        }
        let user_supplied_bridge = extra_c_sources.iter().any(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == bridge_file)
        });
        let user_supplied_glb = extra_c_sources.iter().any(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "gfx3d_glb_loader.c")
        });
        let need_fallback_backend = !found_backend_on_disk && !user_supplied_bridge;
        let need_fallback_glb = !found_glb_on_disk && !user_supplied_glb;
        if need_fallback_backend || need_fallback_glb {
            // Fallback for older projects that haven't scaffolded the selected backend or GLB loader yet.
            let tmp_dir = env::temp_dir().join(format!("awarec_gfx3d_bridge_{}", process::id()));
            if let Err(err) = fs::create_dir_all(&tmp_dir) {
                eprintln!(
                    "awarec: failed to prepare embedded gfx3d bridge in '{}': {err}",
                    tmp_dir.display()
                );
                return 1;
            }
            if need_fallback_backend {
                let (h_name, h_src, c_src) = match gfx3d_backend {
                    Gfx3dBackend::OpenGl => (
                        "gfx3d_gl_bridge.h",
                        EMBED_GFX3D_GL_BRIDGE_H,
                        EMBED_GFX3D_GL_BRIDGE_C,
                    ),
                    Gfx3dBackend::Vulkan => (
                        "gfx3d_vk_bridge.h",
                        EMBED_GFX3D_VK_BRIDGE_H,
                        EMBED_GFX3D_VK_BRIDGE_C,
                    ),
                };
                let h_path = tmp_dir.join(h_name);
                let hud_h_path = tmp_dir.join("gfx3d_hud2d.h");
                let c_path = tmp_dir.join(bridge_file);
                if let Err(err) = fs::write(&h_path, h_src)
                    .and_then(|_| fs::write(&hud_h_path, EMBED_GFX3D_HUD2D_H))
                    .and_then(|_| fs::write(&c_path, c_src))
                {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    eprintln!("awarec: failed to write embedded {bridge_file}: {err}");
                    return 1;
                }
                extra_c_sources.push(c_path);
            }
            if need_fallback_glb {
                let glb_c = tmp_dir.join("gfx3d_glb_loader.c");
                let res = fs::write(tmp_dir.join("gfx3d_glb_loader.h"), EMBED_GFX3D_GLB_LOADER_H)
                    .and_then(|_| fs::write(&glb_c, EMBED_GFX3D_GLB_LOADER_C))
                    .and_then(|_| fs::write(tmp_dir.join("cgltf.h"), EMBED_CGLTF_H))
                    .and_then(|_| fs::write(tmp_dir.join("stb_image.h"), EMBED_STB_IMAGE_H));
                if let Err(err) = res {
                    let _ = fs::remove_dir_all(&tmp_dir);
                    eprintln!("awarec: failed to write embedded gfx3d_glb_loader.c: {err}");
                    return 1;
                }
                extra_c_sources.push(glb_c);
            }
            extra_include_dirs.push(tmp_dir.clone());
            temp_gfx3d_dir = Some(tmp_dir);
        }
    }
    let mut temp_audio_dir: Option<PathBuf> = None;
    if requires_audio {
        let mut found_audio_on_disk = false;
        if let Some(root) = &audited.project_root {
            let bridge_dir = root.join("os_bridge");
            let audio_c = bridge_dir.join("audio_bridge.c");
            if audio_c.is_file() {
                if !extra_c_sources.contains(&audio_c) {
                    extra_c_sources.push(audio_c);
                }
                found_audio_on_disk = true;
            }
            if bridge_dir.is_dir() && !extra_include_dirs.contains(&bridge_dir) {
                extra_include_dirs.push(bridge_dir);
            }
        }
        let user_supplied_audio = extra_c_sources.iter().any(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "audio_bridge.c")
        });
        if !found_audio_on_disk && !user_supplied_audio {
            let tmp_dir = env::temp_dir().join(format!("awarec_audio_bridge_{}", process::id()));
            if let Err(err) = fs::create_dir_all(&tmp_dir) {
                eprintln!(
                    "awarec: failed to prepare embedded audio bridge in '{}': {err}",
                    tmp_dir.display()
                );
                return 1;
            }
            let audio_h = tmp_dir.join("audio_bridge.h");
            let audio_c = tmp_dir.join("audio_bridge.c");
            if let Err(err) = fs::write(&audio_h, EMBED_AUDIO_BRIDGE_H)
                .and_then(|_| fs::write(&audio_c, EMBED_AUDIO_BRIDGE_C))
            {
                let _ = fs::remove_dir_all(&tmp_dir);
                eprintln!("awarec: failed to write embedded audio_bridge.c: {err}");
                return 1;
            }
            extra_c_sources.push(audio_c);
            extra_include_dirs.push(tmp_dir.clone());
            temp_audio_dir = Some(tmp_dir);
        }
    }
    let mut temp_net_dir: Option<PathBuf> = None;
    if requires_net {
        let mut found_net_on_disk = false;
        if let Some(root) = &audited.project_root {
            let bridge_dir = root.join("os_bridge");
            let net_c = bridge_dir.join("net_bridge.c");
            if net_c.is_file() {
                if !extra_c_sources.contains(&net_c) {
                    extra_c_sources.push(net_c);
                }
                found_net_on_disk = true;
            }
            if bridge_dir.is_dir() && !extra_include_dirs.contains(&bridge_dir) {
                extra_include_dirs.push(bridge_dir);
            }
        }
        let user_supplied_net = extra_c_sources.iter().any(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "net_bridge.c")
        });
        if !found_net_on_disk && !user_supplied_net {
            let tmp_dir = env::temp_dir().join(format!("awarec_net_bridge_{}", process::id()));
            if let Err(err) = fs::create_dir_all(&tmp_dir) {
                eprintln!(
                    "awarec: failed to prepare embedded net bridge in '{}': {err}",
                    tmp_dir.display()
                );
                return 1;
            }
            let net_h = tmp_dir.join("net_bridge.h");
            let net_c = tmp_dir.join("net_bridge.c");
            if let Err(err) = fs::write(&net_h, EMBED_NET_BRIDGE_H)
                .and_then(|_| fs::write(&net_c, EMBED_NET_BRIDGE_C))
            {
                let _ = fs::remove_dir_all(&tmp_dir);
                eprintln!("awarec: failed to write embedded net_bridge.c: {err}");
                return 1;
            }
            extra_c_sources.push(net_c);
            extra_include_dirs.push(tmp_dir.clone());
            temp_net_dir = Some(tmp_dir);
        }
    }

    let imported_extensions = match collect_imported_extensions(
        audited.project_root.as_deref(),
        &audited.imported_files,
    ) {
        Ok(exts) => exts,
        Err(err) => {
            eprintln!("awarec: {err}");
            return 1;
        }
    };
    for ext in &imported_extensions {
        if !extra_include_dirs.contains(&ext.dir) {
            extra_include_dirs.push(ext.dir.clone());
        }
        for c_src in &ext.c_sources {
            if !extra_c_sources.contains(c_src) {
                extra_c_sources.push(c_src.clone());
            }
        }
        for lib in &ext.static_libs {
            let lib_str = lib.to_string_lossy().into_owned();
            if !extra_link_flags.contains(&lib_str) {
                extra_link_flags.push(lib_str);
            }
        }
        for flag in &ext.extra_flags {
            if !extra_link_flags.contains(flag) {
                extra_link_flags.push(flag.clone());
            }
        }
    }

    let mut build_opts = BuildOptions {
        extra_c_sources,
        extra_include_dirs,
        extra_link_flags,
        requires_sdl3: requires_sdl3 || requires_gfx3d || requires_audio,
        requires_gfx3d,
        requires_net,
        gfx3d_backend,
        sdl3_dll_path: None,
    };
    if (requires_sdl3 || requires_gfx3d || requires_audio)
        && target == TargetPlatform::WindowsX86_64
    {
        configure_windows_sdl3_options(audited.project_root.as_deref(), &mut build_opts);
    }

    let compile_result = compile_c_to_binary_with_options(
        &c_source,
        &out_bin,
        c_out_path.as_deref(),
        target,
        &build_opts,
    );
    if let Some(tmp_dir) = temp_gfx3d_dir {
        let _ = fs::remove_dir_all(&tmp_dir);
    }
    if let Some(tmp_dir) = temp_audio_dir {
        let _ = fs::remove_dir_all(&tmp_dir);
    }
    if let Some(tmp_dir) = temp_net_dir {
        let _ = fs::remove_dir_all(&tmp_dir);
    }
    let compiler_used = match compile_result {
        Ok(cc) => cc,
        Err(err) => {
            eprintln!("awarec: {err}");
            return 1;
        }
    };

    if requires_gfx3d && !gfx3d_explicit {
        let notice = format!(
            "awarec: auto-selected 3D backend {} (pass --gfx3d=vulkan for Vulkan 1.4)",
            gfx3d_backend.label()
        );
        if matches!(mode, CompileMode::Run | CompileMode::Test) {
            eprintln!("{notice}");
        } else {
            println!("{notice}");
        }
    }
    for ext in &imported_extensions {
        let notice = format!(
            "note: linking user extension ext/{} (unaudited native code)",
            ext.name
        );
        if matches!(mode, CompileMode::Run | CompileMode::Test) {
            eprintln!("{notice}");
        } else {
            println!("{notice}");
        }
    }

    if matches!(mode, CompileMode::Run | CompileMode::Test) {
        let run_status = process::Command::new(&out_bin).args(program_args).status();
        if cleanup_temp_bin {
            let _ = fs::remove_file(&out_bin);
        }
        match run_status {
            Ok(status) => return status.code().unwrap_or(1),
            Err(err) => {
                let sub = if mode == CompileMode::Test { "test" } else { "run" };
                eprintln!(
                    "awarec {sub}: failed to execute '{}': {err}",
                    out_bin.display()
                );
                return 1;
            }
        }
    }

    println!(
        "awarec: compiled '{path}' -> '{}' ({})",
        out_bin.display(),
        target.label()
    );
    println!("  Stage 1 (Lexer):    {token_count} tokens");
    println!(
        "  Stage 2 (Parser):   {} top-level items ({} merged across {} import(s))",
        program.items.len(),
        audited.merged_program.items.len(),
        audited.imported_files.len()
    );
    println!("  Stage 3 (AI-Audit): all 6 audit rules passed");
    if let Some(c_path) = &c_out_path {
        println!(
            "  Stage 4 (Codegen):  emitted '{}' and linked {} binary via {}",
            c_path.display(),
            target.label(),
            compiler_used
        );
    } else {
        println!(
            "  Stage 4 (Codegen):  linked {} binary via {compiler_used}",
            target.label()
        );
    }
    if requires_gfx3d {
        println!("  3D Backend:         {}", gfx3d_backend.label());
    }
    if target == TargetPlatform::WindowsX86_64 && requires_sdl3 && build_opts.sdl3_dll_path.is_some()
    {
        let dll_dir = match out_bin.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        println!(
            "  Windows Runtime:    copied SDL3.dll -> '{}'",
            dll_dir.join("SDL3.dll").display()
        );
    }
    0
}

fn usage_text() -> &'static str {
    concat!(
        "Quick Start:\n",
        "  awarec run                       Compile and run ./main.aware\n",
        "  awarec run app.aware             Compile and run a specific file\n",
        "  awarec run --gfx3d=vulkan        Choose 3D backend (opengl | vulkan)\n",
        "  awarec build [file] [-o out]     Compile without running (default: ./main)\n",
        "\n",
        "Usage:\n",
        "  awarec run [file.aware] [options...] [-- <program-args...>]\n",
        "  awarec test [file.aware] [options...] [-- <program-args...>]\n",
        "  awarec build [file.aware] [options...]\n",
        "  awarec check [file.aware] [--json] [--test]\n",
        "  awarec api [path...] [--json]\n",
        "  awarec rename <old> <new> [path...] [--dry-run] [--json]\n",
        "  awarec lsp\n",
        "  awarec <file.aware> [options...]\n",
        "  awarec init [dir] [--template cli|app2d|game3d] [--force]\n",
        "  awarec add <pool|arena|reduce|all>... [--force]\n",
        "  awarec doctor\n",
        "  awarec lock [dir]\n",
        "  awarec --version | -V\n",
        "  awarec --help | -h\n",
        "\n",
        "Options:\n",
        "  --test                           Enable test mode (`mock (...)` overrides and `forall (...)` property tests)\n",
        "  --seed=<u64>                     Deterministic PRNG seed for `forall (...)` property tests\n",
        "  --target linux|windows           Target platform (default: linux)\n",
        "  --gfx3d opengl|vulkan            3D backend for os_bridge/gfx3d.aware (default: opengl)\n",
        "  -o <output>                      Output binary path (default: ./<stem>)\n",
        "  -l<lib> -L<dir> -I<dir>          Extra linker/include flags\n",
        "  --link-arg <flag>                Extra linker argument\n",
        "  --c-src <file.c>                 Extra C11 source file\n",
        "  --emit-c                         Keep generated C11 source next to the binary\n",
        "  --tokens                         Print Stage 1 lexer tokens\n",
        "  --ast                            Print Stage 2 parsed AST\n",
        "\n",
        "Notes:\n",
        "  Importing \"os_bridge/sdl3.aware\" automatically compiles os_bridge/sdl3_bridge.c and links -lSDL3 (no manual --c-src or -lSDL3 flag needed).\n",
        "  Importing \"os_bridge/audio.aware\" automatically compiles os_bridge/audio_bridge.c and links -lSDL3 for 32-voice WAV mixing and looping tracks.\n",
        "  Importing \"os_bridge/net.aware\" automatically compiles os_bridge/net_bridge.c (POSIX UDP sockets on Linux; Winsock2 + -lws2_32 on Windows) for reliable/unreliable multi-channel networking.\n",
        "  Importing \"lib/<name>/<name>.aware\" loads a pure Aware drop-in module under full Rules 1-6 audit (no extern fn, no bridge.lock entry, included in api/lsp/rename).\n",
        "  Importing \"ext/<name>/<name>.aware\" automatically compiles ext/<name>/*.c (with -I ext/<name>), links any ext/<name>/lib*.a or *.lib, and applies flags from ext/<name>/flags.txt.\n",
        "  Importing \"os_bridge/gfx3d.aware\" selects the 3D backend via --gfx3d=opengl (default: os_bridge/gfx3d_gl_bridge.c + -lGL/-lopengl32 + -lSDL3) or --gfx3d=vulkan (os_bridge/gfx3d_vk_bridge.c + -lvulkan/-lvulkan-1 + -lSDL3, with async staging uploads and deferred GPU resource retirement) with 11-float UV meshes, RGBA textures, ambient + directional + 8 point lights, automatic 2048x2048 3x3 PCF directional shadow mapping, cached/multi-primitive .glb loading (os_bridge/gfx3d_glb_loader.c), named KEY_* scancodes, and microsecond timing.\n",
        "  Using `parallel_for` automatically links -pthread on Linux (no manual linker flags needed)."
    )
}

fn print_usage() {
    eprintln!("{}", usage_text());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::audit_project_file;

    #[test]
    fn init_and_lock_scaffold_valid_auditable_project() {
        let dir = env::temp_dir().join(format!("awarec_init_test_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);

        let report = scaffold_project(&dir, false).expect("scaffold_project should succeed");
        assert_eq!(report.written.len(), 30);
        assert!(report.skipped.is_empty());
        assert!(report.win32_written > 0, "expected os_bridge/win32/ files to be scaffolded");
        assert_eq!(report.win32_skipped, 0);

        for rel in [
            "os_bridge/io.aware",
            "os_bridge/fs.aware",
            "os_bridge/proc.aware",
            "os_bridge/sdl3.aware",
            "os_bridge/sdl3_bridge.h",
            "os_bridge/sdl3_bridge.c",
            "os_bridge/gfx3d.aware",
            "os_bridge/gfx3d_gl_bridge.h",
            "os_bridge/gfx3d_gl_bridge.c",
            "os_bridge/gfx3d_vk_bridge.h",
            "os_bridge/gfx3d_vk_bridge.c",
            "os_bridge/gfx3d_hud2d.h",
            "os_bridge/gfx3d_glb_loader.h",
            "os_bridge/gfx3d_glb_loader.c",
            "os_bridge/audio.aware",
            "os_bridge/audio_bridge.h",
            "os_bridge/audio_bridge.c",
            "os_bridge/net.aware",
            "os_bridge/net_bridge.h",
            "os_bridge/net_bridge.c",
            "os_bridge/cgltf.h",
            "os_bridge/stb_image.h",
            "std/str.aware",
            "std/vec.aware",
            "std/fs.aware",
            "std/rng.aware",
            "os_bridge/win32/include/SDL3/SDL.h",
            "os_bridge/win32/lib/libSDL3.dll.a",
            "os_bridge/win32/bin/SDL3.dll",
            "bridge.lock",
            "GEMINI.md",
            "main.aware",
            ".gitignore",
        ] {
            assert!(dir.join(rel).is_file(), "expected scaffolded file '{rel}'");
        }

        // Verify re-running without --force preserves existing files
        let main_path = dir.join("main.aware");
        let custom_marker = "// custom user edits\n";
        fs::write(&main_path, custom_marker).unwrap();
        let second = scaffold_project(&dir, false).expect("second scaffold should succeed");
        assert!(second.written.is_empty());
        assert_eq!(second.skipped.len(), 30);
        assert_eq!(fs::read_to_string(&main_path).unwrap(), custom_marker);

        // Verify --force overwrites existing files
        let forced = scaffold_project(&dir, true).expect("forced scaffold should succeed");
        assert_eq!(forced.written.len(), 30);
        assert!(forced.skipped.is_empty());

        // Parse and audit the scaffolded main.aware against the embedded bridge.lock
        let src = fs::read_to_string(&main_path).expect("main.aware should exist");
        assert!(!src.contains("component "));
        assert!(!src.contains("reads "));
        assert!(!src.contains("writes "));
        let tokens = Lexer::new(&src).tokenize().expect("lex should succeed");
        let prog = Parser::new(tokens)
            .parse_program()
            .expect("parse should succeed");
        audit_project_file(&main_path, &prog)
            .expect("scaffolded project should pass Stage 3 AI-Audit cleanly");

        // Re-running lock after editing os_bridge/io.aware updates SHA-256 cleanly
        let lock_before =
            audit::BridgeLock::parse(&fs::read_to_string(dir.join("bridge.lock")).unwrap())
                .expect("embedded bridge.lock should parse");
        assert_eq!(lock_before.files.len(), 7);
        assert!(lock_before.exports.contains_key("audio_init"));
        assert!(lock_before.exports.contains_key("audio_load_wav"));
        assert!(lock_before.exports.contains_key("audio_play"));
        assert!(lock_before.exports.contains_key("audio_is_playing"));
        assert!(lock_before.exports.contains_key("net_init"));
        assert!(lock_before.exports.contains_key("net_host_create"));
        assert!(lock_before.exports.contains_key("net_client_create"));
        assert!(lock_before.exports.contains_key("net_connect"));
        assert!(lock_before.exports.contains_key("net_send"));
        assert!(lock_before.exports.contains_key("net_broadcast"));
        assert!(lock_before.exports.contains_key("net_poll"));
        assert!(lock_before.exports.contains_key("net_disconnect"));
        assert!(lock_before.exports.contains_key("net_host_destroy"));
        assert!(lock_before.exports.contains_key("net_shutdown"));
        assert!(lock_before.exports.contains_key("display_open"));
        assert!(lock_before.exports.contains_key("display_draw_text"));
        assert!(lock_before.exports.contains_key("time_delta"));
        assert!(lock_before.exports.contains_key("os_println"));
        assert!(lock_before.exports.contains_key("gfx3d_open"));
        assert!(lock_before.exports.contains_key("gfx3d_draw_mesh"));
        assert!(lock_before.exports.contains_key("gfx3d_texture_create"));
        assert!(lock_before.exports.contains_key("gfx3d_texture_destroy"));
        assert!(lock_before.exports.contains_key("gfx3d_bind_texture"));
        assert!(lock_before.exports.contains_key("gfx3d_glb_primitive_count"));
        assert!(lock_before.exports.contains_key("gfx3d_glb_open"));
        assert!(lock_before.exports.contains_key("gfx3d_glb_close"));
        assert!(lock_before.exports.contains_key("gfx3d_glb_doc_primitive_count"));
        assert!(lock_before.exports.contains_key("gfx3d_glb_doc_load_mesh"));
        assert!(lock_before.exports.contains_key("gfx3d_glb_doc_load_texture"));
        assert!(lock_before.exports.contains_key("gfx3d_load_glb_mesh"));
        assert!(lock_before.exports.contains_key("gfx3d_load_glb_texture"));
        assert!(lock_before.exports.contains_key("gfx3d_load_glb_mesh_at"));
        assert!(lock_before.exports.contains_key("gfx3d_load_glb_texture_at"));
        assert!(lock_before.exports.contains_key("gfx3d_set_ambient"));
        assert!(lock_before.exports.contains_key("gfx3d_point_light_set"));
        assert!(lock_before.exports.contains_key("gfx3d_point_light_disable"));
        assert!(lock_before.exports.contains_key("gfx3d_point_lights_clear"));
        assert!(lock_before.exports.contains_key("gfx3d_shadows_set_enabled"));
        assert!(lock_before.exports.contains_key("gfx3d_shadows_set_bounds"));
        assert!(lock_before.exports.contains_key("gfx3d_shadows_set_bias"));
        assert!(lock_before.exports.contains_key("gfx3d_shadows_set_cast"));
        assert!(lock_before.exports.contains_key("gfx3d_time_ticks_us"));

        let io_path = dir.join("os_bridge").join("io.aware");
        let mut updated_io = fs::read_to_string(&io_path).unwrap();
        updated_io.push_str("\n// updated comment\n");
        fs::write(&io_path, updated_io).unwrap();

        let relocked = generate_bridge_lock(&dir).expect("re-lock should succeed");
        assert_ne!(
            relocked
                .files
                .iter()
                .find(|f| f.path == "os_bridge/io.aware")
                .unwrap()
                .sha256,
            lock_before
                .files
                .iter()
                .find(|f| f.path == "os_bridge/io.aware")
                .unwrap()
                .sha256
        );
        audit_project_file(&main_path, &prog)
            .expect("project should still pass Stage 3 after awarec lock");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_flag_detection_and_format() {
        assert_eq!(
            version_string(),
            format!("awarec {}", env!("CARGO_PKG_VERSION"))
        );
        assert!(has_version_flag(&["--version".to_string()]));
        assert!(has_version_flag(&["-V".to_string()]));
        assert!(!has_version_flag(&["test.aware".to_string()]));
    }

    #[test]
    fn discover_test_files_in_dir_returns_sorted_matches() {
        let dir = env::temp_dir().join(format!("awarec_discover_test_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("dir_test.aware")).unwrap();
        fs::write(dir.join("zeta_test.aware"), "").unwrap();
        fs::write(dir.join("alpha_test.aware"), "").unwrap();
        fs::write(dir.join("main.aware"), "").unwrap();
        fs::write(dir.join("notes.txt"), "").unwrap();

        let found = discover_test_files_in_dir(&dir);
        assert_eq!(found, vec!["alpha_test.aware", "zeta_test.aware"]);

        let _ = fs::remove_dir_all(&dir);
    }
}
