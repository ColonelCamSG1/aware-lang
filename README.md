     █████╗ ██╗    ██╗ █████╗ ██████╗ ███████╗ 
    ██╔══██╗██║    ██║██╔══██╗██╔══██╗██╔════╝ 
    ███████║██║ █╗ ██║███████║██████╔╝█████╗   
    ██╔══██║██║███╗██║██╔══██║██╔══██╗██╔══╝   
    ██║  ██║╚███╔███╔╝██║  ██║██║  ██║███████╗ 
    ╚═╝  ╚═╝ ╚══╝╚══╝ ╚═╝  ╚═╝╚═╝  ╚═╝╚══════╝ 
    
    A data-oriented, AI-auditable language, Coded by AI
                       [ v0.43.0 Alpha ]

---

**Status:** Experimental alpha — under active development. Expect rough edges, breaking changes, and evolving standard library coverage.

Aware (`.aware`) is a statically typed, data-oriented, AI-auditable programming language designed for deterministic, high-performance native software and real-time simulations on `x86_64` Linux and Windows. Its compiler (`awarec`, written in Rust) lowers Aware code to portable C11 and enforces strict memory layouts, explicit `r`/`w` component contracts, OS-boundary isolation, and compile-time audit rules.

> See [`GEMINI.md`](GEMINI.md) for the full language specification and grammar.

---

## Key Features

- **Explicit Data & Memory Layout**
  - `comp`: packed Structure-of-Arrays (SoA) tables for cache-friendly entity data.
  - `lease comp`: timing-wheel pools with mandatory `if alive(x) { ... } else { ... }` liveness guards.
  - `struct`, `enum`/`match`, fixed-size `[T; N]` stack arrays, `Str<N>` fixed persistent strings, and `List<T>` dynamic arrays.
  - Zero-copy `in` / `inout` reference parameters and length-generic `[T]` slices.
  - `brief { ... }` bump-allocated scratch arenas and `loan { ... }` tracked heap scopes with strict escape analysis.
- **Strict Contracts & AI-Audit Rules (Hard Compile Errors)**
  - Mandatory `r [...] w [...]` read/write contracts on core functions and caller-enforced ceilings on `import`ed modules.
  - Automatic `filename::` namespacing for imported `.aware` modules, plus a small zero-hidden-allocation standard library (`std/str.aware`, `std/vec.aware`, `std/fs.aware`, `std/rng.aware`).
  - Compile-time rejection of orphan functions, unread variables, dead-end writes, and unapproved OS calls—with plain-text diagnostics, error codes (`E0101`–`E0307`), carets, and actionable `help:` hints.
- **Built-In Deterministic Testing (`awarec test`)**
  - Scoped `mock (bridge_fn => stub_fn) { ... }` swappable test bridges with zero overhead in production builds.
  - Deterministic `forall (...)` property-based tests with automatic shrinking and `--seed=<u64>` replay.
- **Two-Zone OS Bridge (`os_bridge/` + `bridge.lock`)**
  - Raw `extern fn` bindings are restricted to `os_bridge/` and verified against SHA-256 hashes and permissions in `bridge.lock`.
  - **`os_bridge/sdl3.aware`**: SDL3 2D rendering (with batched lines/triangles), BMP textures, input, audio, and timers.
  - **`os_bridge/gfx3d.aware`**: Backend-agnostic Z-buffered 3D graphics bridge backed by OpenGL 4.6 Core (GLSL 4.60) and Vulkan 1.4 (SPIR-V) with textures, multi-lighting, directional shadow mapping, and `.glb` loading.
  - **`os_bridge/audio.aware`**: Standalone SDL3 32-voice WAV audio mixer (`audio_load_wav`, overlapping SFX, looping music, per-voice/master volume) with zero collisions with `gfx3d.aware` or `sdl3.aware`.
  - **`os_bridge/net.aware`**: Standalone dependency-free C11 reliable/unreliable multi-channel UDP networking bridge (`net_host_create`, `net_client_create`, `net_connect`, `net_send`, `net_broadcast`, `net_poll`) with ABA-safe handles and zero collisions with graphics/audio bridges.
  - **Pure Aware Drop-in Modules (`lib/<name>/`)**: Drop-in pure Aware packages at `lib/<name>/<name>.aware` (plus helper `.aware` files), fully audited under all 6 AI-Audit rules (no `extern fn`, never in `bridge.lock`, no unaudited build note, included in `awarec api`, `awarec lsp`, and `awarec rename`).
  - **Drop-in Native Extensions (`ext/<name>/`)**: Mod-folder FFI convention auto-compiling `*.c`, linking `lib*.a`/`*.lib`, reading optional `flags.txt`, and pinning SHA-256 + `r`/`w` exports via `awarec lock`.

### Project Module Layout

| Folder | Role | `extern fn` Allowed? | Pin in `bridge.lock`? | AI-Audit & CLI Tooling |
| :--- | :--- | :---: | :---: | :--- |
| `std/` | Built-in pure/capability standard library (`str`, `vec`, `rng`, `fs`) | No | No | Audited (unused helpers tree-shaken); `api`, `lsp` |
| `os_bridge/` | Built-in Zone 1 OS/hardware bridges (`sdl3`, `gfx3d`, `audio`, `net`, `io`, `fs`, `proc`) | Yes | Yes | Inward-only Zone 1; `api`, `lsp` |
| `lib/<name>/` | User/community pure Aware drop-in modules (`lib/<name>/<name>.aware` + helpers) | **No** (Rule 4 `E0304`) | **No** | Fully audited (all 6 rules), no unaudited build note; `api`, `lsp`, `rename` |
| `ext/<name>/` | User native C/C++/Zig/Rust FFI mods (`<name>.aware`, `*.c`/`*.h`, `lib*.a`, `flags.txt`) | Yes (`<name>.aware` only) | Yes (`awarec lock`) | Emits unaudited native code note; `api`, `lsp` (skipped by `rename`) |

**Included Baseline Packs (`lib/`):**
- `lib/math/math.aware`: scalar `min`/`max`/`clamp`/`lerp`/`smoothstep`, `Vec2`/`Vec3` math, and AABB/circle/sphere overlap checks (`r [] w []`).
- `lib/config/config.aware`: fixed-capacity `key=value` config `parse`, typed `get_*` (with fallback), `set*`, and `loan`/`brief`-safe `load`/`save` (`OsFs`).
- `lib/ui/ui.aware`: immediate-mode 2D HUD widgets over `os_bridge/sdl3.aware` (`panel`, left/center `label`, clickable/keyboard `button`, `checkbox`, clamped `0.0..1.0` `slider`).
- `lib/log/log.aware`: leveled console + optional file-append logger (`info`, `warn`, `error`, configurable `min_level`) safely scoped inside `loan`/`brief`.
- `lib/time/time.aware`: frame delta clamping (`clamp_dt`), fixed-timestep accumulator (`FixedStep`), `Cooldown`, and `Stopwatch` helpers (`r [] w []`).
- `lib/str/str.aware`: self-contained text helpers (`trim`, `split`, `replace`, `starts_with`, `ends_with`, `parse_int_or`, `parse_float_or`) (`r [] w []`).
- `lib/path/path.aware`: cross-platform path helpers handling `/` and `\` (`join`, `parent`, `filename`, `extension`) (`r [] w []`).
- `lib/json/json.aware`: fixed-capacity arena JSON `parse` and `stringify` for flat/nested objects, arrays, strings, numbers, bools, and `null`, with fallback getters (`get_str`/`get_int`/`get_float`/`get_bool`) and builders (`r [] w []`).
- `lib/pool/pool.aware`: sparse-set generational handle table up to `1024` slots (`new`, `spawn`, `kill` returning swap-remove `(dst_idx, src_idx)`, `is_alive`, `get_dense_idx`, `handle_at`) for caller-owned dense/SoA arrays (`r [] w []`).
- `lib/arena/arena.aware`: checkpoint scratch buffers (`RangeArena`: zero-storage `new_range`/`range_save`/`range_restore`/`range_clear`/`range_remaining`/`alloc_range` for caller-owned typed arrays; `Arena`: bounds-checked `Int` scratch up to `1024` via `new`/`save`/`restore`/`clear`/`remaining`/`push`/`get`/`set`) (`r [] w []`).
- `lib/reduce/reduce.aware`: cache-line-strided (`REDUCE_STRIDE = 8`, 64-byte spacing) deterministic worker-local reduction tables (`ReduceInt` and `ReduceFloat`: `new*`, `reset*`, `set*`, `add*`, `get*`, `sum*`, `min_val*`, `max_val*`, `slot_index`) (`r [] w []`).
- **Policy-Driven Fault Handling**
  - Component-scoped `try <policy> (CompA, ...)` blocks with built-in `rollback`, `clamp`, `skip`, and `halt` policies.
- **Multi-Core Compute**
  - `parallel_for` loops lowered to a persistent `pthread` worker pool with compile-time purity and race-freedom checks.

---

## Quick Install

Install prebuilt `x86_64` binaries directly from [GitHub Releases](https://github.com/ColonelCamSG1/aware-lang/releases) — no Rust toolchain required:

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/ColonelCamSG1/aware-lang/main/install.ps1 | iex
```

Extracts to `%LOCALAPPDATA%\Aware`, adds it to your User `PATH`, and verifies `awarec --version`.

### Linux (`x86_64`)

```bash
curl -fsSL https://raw.githubusercontent.com/ColonelCamSG1/aware-lang/main/install.sh | sh
```

Extracts to `~/.aware` (and symlinks `~/.local/bin/awarec` when `~/.local/bin` is on your `PATH`), then verifies `awarec --version`. Refuses to silently downgrade/shadow a newer local `awarec` (e.g., `~/.cargo/bin/awarec`) unless `AWARE_FORCE_DOWNGRADE=1` is set; pin a specific tag with `AWARE_VERSION=v0.43.0`.

### Prerequisites

- **C11 compiler (`gcc` or `clang`) — required to build Aware programs:** `awarec` emits portable C11 and invokes `gcc` to link native executables.
  - **Linux:** `sudo dnf install gcc` (Fedora), `sudo apt install gcc` (Debian/Ubuntu), or `sudo pacman -S gcc` (Arch).
  - **Windows:** Install a lightweight C compiler such as [w64devkit](https://github.com/skeeto/w64devkit/releases) (unzip and add its `bin` folder to `PATH`) or MSYS2 UCRT64 (`pacman -S mingw-w64-ucrt-x86_64-gcc`).
- **SDL3 & Vulkan — optional (only for 2D/3D graphics bridges):** Needed only if your program imports `os_bridge/sdl3.aware` or `os_bridge/gfx3d.aware` (`--gfx3d=opengl` / `--gfx3d=vulkan`). On Linux install `SDL3-devel` / `sdl3` (and optional Vulkan headers/loader); Windows builds use the MinGW SDL3 SDK bundled in `os_bridge/win32/`.
- **Windows Smart App Control:** Unsigned prebuilt or freshly compiled `.exe` binaries may be blocked on systems with Smart App Control strictly enforced.

<details>
<summary><strong>Build from Source (Rust + GCC / MSYS2)</strong></summary>

#### Linux (from source)

1. Install Rust (`cargo`/`rustc`), GCC, Git, and optional SDL3 / Vulkan development packages:

```bash
# Fedora
sudo dnf install rust cargo gcc git SDL3-devel vulkan-headers vulkan-loader-devel

# Arch Linux
sudo pacman -S rust gcc git sdl3 vulkan-headers vulkan-icd-loader
```

*(On Debian/Ubuntu or other distros, install `gcc`, `git`, Rust via `rustup`, and your distro's SDL3 / Vulkan development packages.)*

2. Clone, build, and install `awarec`:

```bash
mkdir -p ~/.local/bin
git clone https://github.com/ColonelCamSG1/aware-lang.git && cd aware-lang && cargo build --release && rm -f ~/.local/bin/awarec && cp target/release/awarec ~/.local/bin/awarec
awarec --version
```

#### Windows (MSYS2 UCRT64 + Rust GNU Toolchain)

1. Install [Git for Windows](https://git-scm.com/download/win) and [Rustup](https://rustup.rs/), then switch Rust to the GNU target:

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
rustup default stable-x86_64-pc-windows-gnu
```

2. Install [MSYS2](https://www.msys2.org/), open the **MSYS2 UCRT64** terminal, and install GCC and SDL3 (plus optional Vulkan headers/loader for `--gfx3d=vulkan`):

```bash
pacman -S mingw-w64-ucrt-x86_64-gcc mingw-w64-ucrt-x86_64-sdl3
# Optional (for --gfx3d=vulkan):
pacman -S mingw-w64-ucrt-x86_64-vulkan-headers mingw-w64-ucrt-x86_64-vulkan-loader
```

*(Add `C:\msys64\ucrt64\bin` to your Windows `PATH` if you also want to invoke `awarec` from PowerShell or Command Prompt.)*

3. Clone, build, and install `awarec.exe` inside the MSYS2 UCRT64 terminal:

```bash
git clone https://github.com/ColonelCamSG1/aware-lang.git
cd aware-lang
cargo build --release
cp target/release/awarec.exe "$USERPROFILE/.cargo/bin/awarec.exe"
awarec --version
```

*(Run `cargo clean` afterward if you want to reclaim build artifacts — total setup footprint including Rust + MSYS2 is ~3.5–6 GB.)*

</details>

---

## Quick Start

```bash
# Verify C compiler, pkg-config, SDL3, OpenGL/Vulkan dev, and project bridge status
awarec doctor

# Scaffold a starter project (creates main.aware, std/, os_bridge/, bridge.lock, compact GEMINI.md)
awarec init my_app
awarec init my_cli --template cli        # Pure Aware CLI + std/rng.aware unit test
awarec init my_2d --template app2d       # 2D window + HUD + input + audio starter
awarec init my_3d --template game3d      # 3D gfx3d + audio + fixed-timestep loop starter
cd my_app

# Scaffold optional pure-Aware lib/ packs directly from the awarec binary
awarec add pool arena reduce
awarec add all --force

# Compile and run ./main.aware immediately
awarec run

# Auto-discover and run all *_test.aware files (or pass a specific file)
awarec test
awarec test tests.aware --seed=42

# Compile and run a specific file (forwarding extra args after --)
awarec run app.aware -- --demo

# Select the Vulkan 1.4 or OpenGL 4.6 Core backend for 3D projects
awarec run --gfx3d=vulkan
awarec run --gfx3d=opengl

# Check Stages 1-3 without invoking gcc (human-readable or structured JSON with fix hints)
awarec check
awarec check --json app.aware

# Dump compact API signatures (text or JSON) and run span-aware renames
awarec api std/rng.aware
awarec api --json os_bridge/audio.aware
awarec rename old_fn new_fn --dry-run

# Start the built-in stdio Language Server (for Neovim / editors)
awarec lsp

# Compile without running (outputs ./main or custom -o path)
awarec build
awarec build app.aware -o dist/app
```

### Editor Support (Neovim LSP)

Add to your Neovim `init.lua` for live diagnostics, hover signatures, completion, and workspace rename on `.aware` files:

```lua
vim.api.nvim_create_autocmd("FileType", {
  pattern = "aware",
  callback = function()
    vim.lsp.start({ name = "awarec", cmd = { "awarec", "lsp" }, root_dir = vim.fs.root(0, { "bridge.lock" }) })
  end,
})
```

---

## License

MIT — see [`LICENSE`](LICENSE).
