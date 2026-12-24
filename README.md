     █████╗ ██╗    ██╗ █████╗ ██████╗ ███████╗ 
    ██╔══██╗██║    ██║██╔══██╗██╔══██╗██╔════╝ 
    ███████║██║ █╗ ██║███████║██████╔╝█████╗   
    ██╔══██║██║███╗██║██╔══██║██╔══██╗██╔══╝   
    ██║  ██║╚███╔███╔╝██║  ██║██║  ██║███████╗ 
    ╚═╝  ╚═╝ ╚══╝╚══╝ ╚═╝  ╚═╝╚═╝  ╚═╝╚══════╝ 
    
    A data-oriented, AI-auditable language, Coded by AI
                       [ v0.27.0 Alpha ]

---

**Status:** Experimental alpha — under active development. Expect rough edges, breaking changes, and incomplete standard library coverage.

Aware (`.aware`) is a statically typed, data-oriented, AI-auditable programming language designed for deterministic games and real-time simulations on `x86_64` Linux and Windows. Its compiler (`awarec`, written in Rust) lowers Aware code to portable C11 and enforces strict memory layouts, explicit `r`/`w` component contracts, OS-boundary isolation, and compile-time audit rules.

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
  - Automatic `filename::` namespacing for imported `.aware` modules.
  - Compile-time rejection of orphan functions, unread variables, dead-end writes, and unapproved OS calls.
- **Two-Zone OS Bridge (`os_bridge/` + `bridge.lock`)**
  - Raw `extern fn` bindings are restricted to `os_bridge/` and verified against SHA-256 hashes and permissions in `bridge.lock`.
  - **`os_bridge/sdl3.aware`**: SDL3 2D rendering (with batched lines/triangles), BMP textures, input, audio, and timers.
  - **`os_bridge/gfx3d.aware`**: Backend-agnostic Z-buffered 3D graphics bridge backed by OpenGL 4.6 Core (GLSL 4.60) and Vulkan 1.4 (SPIR-V) with textures, multi-lighting, directional shadow mapping, and `.glb` loading.
- **Policy-Driven Fault Handling**
  - Component-scoped `try <policy> (CompA, ...)` blocks with built-in `rollback`, `clamp`, `skip`, and `halt` policies.
- **Multi-Core Compute**
  - `parallel_for` loops lowered to a persistent `pthread` worker pool with compile-time purity and race-freedom checks.

---

## Requirements

- **Rust** toolchain (`cargo`) to build `awarec`.
- **C11 compiler:** `gcc` or `clang` on Linux (`--target linux`, default), or `x86_64-w64-mingw32-gcc` for Windows cross-compilation (`--target windows`).
- **SDL3** development headers and library (`<SDL3/SDL.h>` / `libSDL3`) on Linux for `os_bridge/sdl3.aware` and `os_bridge/gfx3d.aware`. (A MinGW `x86_64` SDL3 SDK is bundled under `os_bridge/win32/` for Windows builds.)
- **OpenGL 4.6 Core** or **Vulkan 1.4** capable GPU/driver for `os_bridge/gfx3d.aware`.

---

## Building the Compiler

```bash
cargo build --release
```

The compiled CLI lives at `target/release/awarec` (or install it into your `PATH` with `cargo install --path .`).

---

## Quick Start

```bash
# Scaffold a starter project (creates main.aware, os_bridge/, bridge.lock, GEMINI.md)
awarec init my_app
cd my_app

# Compile and run ./main.aware immediately
awarec run

# Compile and run a specific file (forwarding extra args after --)
awarec run app.aware -- --demo

# Select the Vulkan 1.4 or OpenGL 4.6 Core backend for 3D projects
awarec run --gfx3d=vulkan
awarec run --gfx3d=opengl

# Compile without running (outputs ./main or custom -o path)
awarec build
awarec build app.aware -o dist/app
```
