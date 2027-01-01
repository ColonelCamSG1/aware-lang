# Aware Programming Language Specification

Aware is a statically typed, data-oriented, AI-auditable programming language designed for deterministic games and real-time simulations on Linux and Windows (`x86_64`). Every source construct enforces explicit memory layout, strict OS-boundary isolation, policy-driven component fault handling, and zero-dead-code guarantees at compile time.

> **AI Agent Startup Rule:** Run `awarec api` (or `awarec api lib/ std/ os_bridge/`) first to inspect module signatures, `r`/`w` effects, and compile-time capacity constants instead of reading full `lib/` and `std/` source files upfront. Only open a module's `.aware` source file when debugging or editing that specific module.

### Common AI Gotchas
- **`in`/`inout` in signatures only & aggregate types only (`E0201` / `E0307`):** Place `in`/`inout` modifiers only in `fn` parameter declarations (e.g., `fn step(inout p: Pool)`), never at call sites (`step(p)`, not `step(inout p)`). `in`/`inout` only accept structs, fixed arrays (`[T; N]`), or slices (`[T]`)—not scalar `Int`/`Float`/`Bool`.
- **`parallel_for` purity & `reduce::set*` (`E0307`):** `parallel_for` cannot read or write `comp` tables directly and rejects `reduce::set(red, w, val)` with `E0307` because `red` is an outer mutable struct. Write to a plain array (`arr[w] = val`) inside a pure `r [] w []` `parallel_for` loop and call `reduce::set` outside the loop.
- **Flat `os_bridge/` exports (`E0307`):** Call `os_bridge/` functions bare (e.g., `os_println(...)`, `os_log(...)`), **not** namespaced (`io::os_println(...)` fails with `E0307`). Only `std/`, `lib/`, and local modules use `mod::fn(...)` prefixes.

---

## 1. Toolchain & Compilation Model

- **Source File Extension:** `.aware`
- **Compiler:** `awarec` (implemented in Rust)
- **CLI Commands:**
  - `awarec run [file.aware] [--gfx3d=opengl|vulkan] [-- <program-args...>]` — compiles (defaulting to `./main.aware`) to a temporary executable, runs it immediately, forwards any arguments after `--`, and exits with the program's exit code.
  - `awarec test [file.aware] [--seed=<u64>] [--gfx3d=opengl|vulkan] [-- <program-args...>]` — compiles in test mode (enabling scoped `mock (...)` bridge overrides and `forall (...)` property-based tests), runs immediately, forwards any arguments after `--`, and exits with its status. When `[file.aware]` is omitted, discovers and runs all `*_test.aware` files in the current directory in sorted order (falling back to `./main.aware` if none exist).
  - `awarec build [file.aware] [-o <output>] [--target linux|windows] [--gfx3d=opengl|vulkan] [--test] [--seed=<u64>]` — compiles (defaulting to `./main.aware`) to `./<stem>` (e.g., `./main`) or `-o <output>` without running.
  - `awarec check [file.aware] [--json] [--test]` — runs Stages 1–3 (Lexer, Parser, AI-Audit) without invoking `gcc` or emitting a binary; `--json` outputs a JSON array of `{ "file", "line", "column", "end_line", "end_column", "severity", "code", "message", "hint"? }` diagnostics (including actionable fix `hint`s for `E0304`, `r`/`w` contracts, `alive()`, `loan`/`brief`, etc.) to `stdout` and exits `0` when clean or non-zero on errors.
  - `awarec api [path...] [--json]` — dumps compact one-line-per-item signatures (functions with `r`/`w` effects, structs, components, enums, constants — zero bodies or comments) for the workspace or specified `.aware` files/directories (such as `os_bridge/gfx3d.aware`, `os_bridge/audio.aware`, or `std/`); `--json` emits a structured JSON array.
  - `awarec rename <old> <new> [path...] [--dry-run] [--json]` — performs a scope- and span-aware rename across target files and resolved local imports (never touching strings, comments, keywords, or `std/`/`os_bridge/` unless explicitly targeted), validates identifiers/collisions, applies edits in reverse byte-offset order, and re-runs Stage 1–3 verification; `--dry-run` previews without writing and `--json` emits `{ "file", "line", "col", "end_line", "end_col", "old", "new" }` edits.
  - `awarec lsp` — starts a stdio JSON-RPC 2.0 Language Server (`Content-Length` framing, full sync `textDocumentSync: 1`, `initialize`/`initialized`/`shutdown`/`exit`, `textDocument/didOpen`/`didChange`/`didSave`/`didClose`) publishing live Stage 1–3 `textDocument/publishDiagnostics` plus `textDocument/hover`, `textDocument/completion` (trigger characters `.` and `:`), and `textDocument/rename` backed by `src/symbols.rs` (with `stdout` strictly reserved for LSP frames).
  - `awarec <file.aware> [options...]` — direct compilation syntax (equivalent to `awarec build <file.aware> [options...]`).
  - `awarec init [dir] [--template cli|app2d|game3d] [--force]` — scaffolds a complete project (`os_bridge/`, `std/`, `lib/pool/`, `lib/arena/`, `lib/reduce/`, `bridge.lock`, compact AI cheat sheet `GEMINI.md`, starter `main.aware`, `.gitignore`; `--template cli` adds a pure `std/rng.aware` entry + `main_test.aware` unit test, `--template app2d` creates a 2D window/HUD/input/audio starter, and `--template game3d` creates a `gfx3d` + `audio` + fixed-timestep loop starter).
  - `awarec doctor` — checks local toolchain availability (C compiler `gcc`/`clang`, `pkg-config`, `SDL3` headers/lib, OpenGL/Vulkan dev availability) and current-directory `os_bridge/` + `bridge.lock` status, printing exact install commands for Fedora (`dnf`), Ubuntu/Debian (`apt`), and Windows/MinGW for any missing dependency and exiting non-zero if a required toolchain item (C compiler or SDL3) is missing.
  - `awarec lock [dir]` — regenerates `bridge.lock` with SHA-256 checksums and verified `r`/`w` exports for `os_bridge/*.aware` and `ext/<name>/<name>.aware`.
- **Target Platforms:** `x86_64` Linux (`--target linux`, default) and `x86_64` Windows (`--target windows`)
- **Backend Strategy:** C code generation (emitting deterministic portable C11) compiled and linked into a native ELF or Windows PE32+ binary via `gcc`/`clang` or `x86_64-w64-mingw32-gcc`.

### Compiler Pipeline
1. **Stage 1 — Lexer (`src/lexer.rs`):** Scans `.aware` source files into a stream of span-annotated tokens.
2. **Stage 2 — Parser (`src/parser.rs`):** Builds a typed Abstract Syntax Tree (AST) for `comp`, `lease comp`, `struct`, `enum`, `match`, `import`, functions, externs, `r`/`w` contracts, `if alive(...)` guards, and policy-driven `try <policy> (...)` blocks.
3. **Stage 3 — Semantic & AI-Audit Pass (`src/audit.rs`):** Enforces type safety, two-zone bridge isolation, `bridge.lock` verification, `r`/`w` contract compliance, component-scoped `try` policy purity, and all AI-Audit hard compile rules.
4. **Stage 4 — C Codegen & Native Build (`src/codegen.rs`):** Emits packed SoA C structs, timing-wheel lease buckets, policy-driven `try` runtimes (`rollback`, `clamp`, `skip`, `halt`), and invokes `gcc`/`clang`/`x86_64-w64-mingw32-gcc`.

---

## 2. Type System

### Basic Built-in Types
| Aware Type | C11 Mapping (`x86_64`) | Description |
| :--- | :--- | :--- |
| `Int` | `int64_t` | 64-bit signed integer |
| `Float` | `double` | 64-bit IEEE-754 floating-point number |
| `Bool` | `bool` | Boolean (`true` / `false`) |
| `String` | `AwareString` (`const char*` + `size_t`) | Immutable UTF-8 length-prefixed string view (literals, `brief` arena, or `loan` heap) |
| `Str<N>` | `AwareStr_<N>` (`char data[N+1]` + `size_t len`) | Fixed-capacity persistent UTF-8 string (zero heap allocations) |
| `Void` | `void` | Absence of return value (default if omitted) |
| `[T; N]` | `AwareArray_<T>_<N>` | Fixed-size, bounds-checked stack array (zero heap allocations) |
| `List<T>` | `AwareList_<T>` | Type-safe, bounds-checked dynamic array |

User-defined `comp`, `lease comp`, `struct`, and `enum` names are valid type identifiers.

### Local Type Inference (`let` / `let mut`)
The `: Type` annotation is optional on local `let` and `let mut` bindings whenever an initializer expression is provided; Stage 3 infers the binding's static type from the right-hand side:
```aware
let x = 10;              // inferred Int
let mut speed = 250.0;   // inferred Float
let hit = dist < 18.0;   // inferred Bool
let pos = Vec2 { x: 1.0, y: 2.0 }; // inferred Vec2
```
Explicit type annotations (`let x: Int = 10;`) remain valid and are type-checked against the initializer. Untyped declarations without an initializer (e.g., `let x;`) and reassigning or mutating an immutable `let` binding without `mut` are **hard compile errors**.

### Explicit Numeric Casts (`as Int`, `as Float`, `to_int`, `to_float`)
Aware forbids implicit lossy coercions and provides explicit numeric conversions between `Int` and `Float`:
- `expr as Int` and `to_int(x: Float) -> Int` lower directly to `(int64_t)(expr)` (truncating toward zero).
- `expr as Float` and `to_float(x: Int) -> Float` lower directly to `(double)(expr)`.
- Casting non-numeric types (such as `String` or `Bool`) with `as` is a **hard compile error** (use `str::parse_int(...)` / `str::parse_float(...)` / `str_to_int(...)` / `int_to_str(...)` for string conversions).

### Bitwise Operators (`~`, `&`, `|`, `^`, `<<`, `>>`)
Unary bitwise NOT (`~`) and binary bitwise AND (`&`), OR (`|`), XOR (`^`), left shift (`<<`), and right shift (`>>`) operate strictly on `Int` operands and follow standard C11 operator precedence (`~` unary > `* / %` > `+ -` > `<< >>` > `< <= > >=` > `== !=` > `&` > `^` > `|` > `&&` > `||`). Shift operators mask the shift count (`& 63`) and perform unsigned 64-bit shifts so negative or `>= 64` shift counts never trigger C11 UB. Applying any bitwise operator to non-`Int` operands is a **hard compile error**.

### Pure Math Intrinsics (`r [] w []`)
Built-in pure math expressions have zero side effects and require no `r [...]` or `w [...]` contract permissions:
| Intrinsic | Signature | Description |
| :--- | :--- | :--- |
| `sqrt(x)` | `(Float) -> Float` | Square root via `<math.h>` `sqrt` (linked with `-lm`) |
| `sin(x)` | `(Float) -> Float` | Sine (radians) via `<math.h>` `sin` (linked with `-lm`) |
| `cos(x)` | `(Float) -> Float` | Cosine (radians) via `<math.h>` `cos` (linked with `-lm`) |
| `tan(x)` | `(Float) -> Float` | Tangent (radians) via `<math.h>` `tan` (linked with `-lm`) |
| `asin(x)` | `(Float) -> Float` | Arcsine (radians) via `<math.h>` `asin` (linked with `-lm`) |
| `acos(x)` | `(Float) -> Float` | Arccosine (radians) via `<math.h>` `acos` (linked with `-lm`) |
| `atan2(y, x)` | `(Float, Float) -> Float` | Two-argument arctangent (radians) via `<math.h>` `atan2` (linked with `-lm`) |
| `floor(x)` | `(Float) -> Float` | Largest integral float `<= x` via `<math.h>` `floor` (linked with `-lm`) |
| `ceil(x)` | `(Float) -> Float` | Smallest integral float `>= x` via `<math.h>` `ceil` (linked with `-lm`) |
| `round(x)` | `(Float) -> Float` | Nearest integral float (halfway away from zero) via `<math.h>` `round` |
| `trunc(x)` | `(Float) -> Float` | Integral float truncated toward zero via `<math.h>` `trunc` |
| `pow(base, exp)` | `(Float, Float) -> Float` | Exponentiation `base^exp` via `<math.h>` `pow` |
| `fmod(x, y)` | `(Float, Float) -> Float` | Floating-point remainder via `<math.h>` `fmod` |
| `log(x)` | `(Float) -> Float` | Natural logarithm via `<math.h>` `log` |
| `exp(x)` | `(Float) -> Float` | Natural exponential `e^x` via `<math.h>` `exp` |
| `to_float(x)` | `(Int) -> Float` | Explicit `Int` to `Float` conversion (`(double)(x)`) |
| `to_int(x)` | `(Float) -> Int` | Explicit `Float` to `Int` truncation (`(int64_t)(x)`) |
| `abs(x)` | `(Int) -> Int` / `(Float) -> Float` | Absolute value preserving numeric type |
| `min(a, b)` | `(T, T) -> T` (`Int` or `Float`) | Minimum of two matching numeric values |
| `max(a, b)` | `(T, T) -> T` (`Int` or `Float`) | Maximum of two matching numeric values |
| `clamp(val, lo, hi)` | `(T, T, T) -> T` (`Int` or `Float`) | Clamps `val` into `[lo, hi]` |

### String Inspection, Search & Formatting Built-ins
Both `String` and `Str<N>` expose bounds-checked string helpers (no `r`/`w` contracts required):
- **Non-allocating inspection & search:** `.len() -> Int`, `.byte_at(i) -> Int` (returns byte value `0..=255` with zero allocations), `.find(sub) -> Int` (returns 0-based byte index or `-1` if not found), `.find_from(sub, start) -> Int` (searches starting at byte offset `start`, returning index or `-1`; crashes loudly to `stderr` with `file:line` if `start < 0` or `start > len`), `.contains(sub) -> Bool`, `.starts_with(prefix) -> Bool`.
- **Temporary formatting & slicing (allocated in `brief` / `loan`):** `int_to_str(n: Int) -> String`, `float_to_str(x: Float) -> String`, `float_to_str_fixed(val: Float, decimals: Int) -> String` (fixed decimal places for jitter-free HUDs), `.slice(start, end) -> String`, `.char_at(i) -> String`, and `+` concatenation.
- **Loud Negative & Out-of-Bounds Checks:** Passing a negative index (such as an unchecked `-1` returned by `.find(...)` or `.find_from(...)`) into `.slice(start, end)`, `.byte_at(i)`, or `.find_from(sub, start)`, or an out-of-bounds index into `.byte_at(i)` or `.find_from(sub, start)`, triggers an immediate loud runtime crash printing the source file, line number, invalid index, and string length to `stderr` before exiting non-zero. Always check `let idx = s.find(pat); if (idx >= 0) { ... }` before indexing or slicing.

### Range Loops (`for i in start..end`) & Loop Control (`break`, `continue`)
Zero-allocation integer range loops iterate with an exclusive upper bound (`start <= i < end`), lowering directly to a C11 `for` loop:
```aware
for i in 0..count {
    if (i == skip_id) {
        continue;
    }
    if (i >= limit) {
        break;
    }
    Position[i].x = (i as Float) * 1.5;
}
```
Both `start` and `end` must evaluate to `Int`. Use the wildcard `for _ in 0..count { ... }` when the loop body does not need the iteration index (normal named loop variables like `for i in 0..count` remain under full Rule 2 unread-variable checking). `break` and `continue` are valid only inside `while` or `for` loops (standalone usage outside a loop is a **hard compile error**).

### Parallel Loops (`parallel_for i in start..end`)
Pure, race-free multi-core compute loops partition `start..end` across a lazily initialized, persistent `pthread` worker pool (sized via `sysconf(_SC_NPROCESSORS_ONLN)` with deterministic `atexit` teardown and fork-join synchronization before returning):
```aware
fn transform(in src: [Float], inout dst: [Float], scale: Float, count: Int) -> Void r [] w [] {
    parallel_for i in 0..count {
        let v = src[i] * scale;
        dst[i] = sqrt(v * v + 1.0);
    }
}
```
- **Small-Loop Fast Path (`< 256`):** Ranges with `end - start < 256` execute directly on the calling thread with zero worker wake-up or synchronization overhead (and do not even initialize the pool). Larger ranges partition contiguously across worker threads plus the calling thread.
- **Auto-Linked `-pthread`:** `awarec` automatically emits the persistent worker pool and links `-pthread` on Linux whenever a program uses `parallel_for` (no manual linker flags needed).
- **Compile-Time Purity & Race-Freedom Rules (Hard Compile Errors):**
  - **Strict Purity (`r [] w []`):** The body may only perform pure computation (`sqrt`, `sin`, `cos`, `abs`, `min`, `max`, `clamp`, and pure `r [] w []` helpers). Calling functions requiring capabilities (`Display`, `OsFs`, `OsConsole`, `Input`, `Audio`, `Time`, `OsProc`, or any `comp`), accessing `comp`/`lease comp` tables, using `brief`/`loan`/`try`/`fail`/`if alive`, allocating/mutating `List<T>` (`.push`, `.set`, `.clear`, `List.new()`), or performing temporary string allocations inside `parallel_for` are **hard compile errors**.
  - **Index-Only Outer Writes:** Captured mutable outer arrays/slices (or mutable array fields of outer structs) may **only** be written at the exact loop index `i` (`out[i] = ...`, `out[i].field = ...`, `frame.tris[i] = ...`, or passing `out[i]` to an `inout` pure helper). Mutating outer scalars (`total += x`), writing to non-`i` indices (`out[j] = ...`, `out[i + 1] = ...`), or reading a written array at a non-`i` index (`out[i] = out[i + 1]`) are **hard compile errors**.
  - **Read-Only Outer Captures:** Outer scalars, structs, and non-written arrays/slices may be read freely (large structs and fixed arrays are captured as `const T *` with zero copies).
  - **No Control-Flow Escapes or Nesting:** `return`, top-level `break`/`continue`, and nested `parallel_for` inside another `parallel_for` are **hard compile errors** (inner sequential `for`/`while` loops with their own `break`/`continue` are allowed).

### Top-Level Constants (`const`)
Immutable compile-time constants may be declared at top level for `Int`, `Float`, `Bool`, and `String` literal values:
```aware
const SCREEN_W: Int = 800;
const GRAVITY: Float = -9.81;
const DEBUG_HUD: Bool = true;
const TITLE: String = "Aware Game";
```
Constants are strictly immutable (assigning to a `const` is a **hard compile error**) and may be read inside any function without declaring `r [...]` contract permissions.

---

## 3. Data & Memory Model

Aware rejects arbitrary heap-allocated object graphs in favor of three explicit, cache-friendly memory structures: packed SoA `comp` tables, timing-wheel `lease comp` pools, and stack-allocated value `struct`s.

### 3.1 `comp` Declarations (Packed SoA Arrays)
Standard components store dense entity data in packed Structure-of-Arrays (SoA) tables for linear iteration and predictable cache locality. The keyword is strictly `comp`. Default capacity is `1024` (`AWARE_SOA_CAPACITY`); supply an optional compile-time `<N>` literal or `Int` `const` to scale a specific table with zero dynamic heap growth:

```aware
comp Position {                 // default capacity: 1024
    x: Float,
    y: Float,
    z: Float,
}

const MAX_ENTITIES: Int = 10000;
comp Transform<MAX_ENTITIES> {  // compile-time capacity override: 10000
    px: Float,
    py: Float,
}
```

In C codegen, each field lowers to its own contiguous array (e.g., `aware_soa_Position.f_x[]`, `aware_soa_Position.f_y[]`, `aware_soa_Position.f_z[]`) alongside dense count/capacity metadata. Pure library modules (such as `lib/pool/pool.aware`, which defaults to `POOL_MAX_CAP = 1024`) support compile-time `Int` constant overrides on `import`:
```aware
import "lib/pool/pool.aware" with (POOL_MAX_CAP = 10000);
```

### 3.2 `lease comp` Declarations (Timing-Wheel Buckets)
Ephemeral entities (projectiles, particles, temporary buffs, network sessions) are declared as `lease comp`. Instances live in fixed-overhead **timing-wheel buckets** with bounded lifetimes and automatic expiration (default capacity `256` via `AWARE_LEASE_CAPACITY`, optionally overridden at compile time with `lease comp Name<N>`):

```aware
lease comp Projectile<4096> {
    vx: Float,
    vy: Float,
    damage: Int,
}
```

#### Mandatory Liveness Guard (`if alive(x) { ... } else { ... }`)
Because lease handles may expire as the timing wheel advances, any dereference or mutation of a lease handle **must** be guarded by an `if alive(x)` branch that includes a mandatory `else` branch handling expiration:

```aware
if alive(bullet) {
    bullet.vx = bullet.vx * 0.99;
} else {
    log_expired(bullet);
}
```

Omitting the `else` branch or accessing a lease handle outside an `if alive(...)` live branch is a **hard compile error**. (`alive` is a contextual keyword recognized when followed by `(...)`, so variables, parameters, and struct/component fields may be named `alive`.)

### 3.3 Stack-Allocated Value `struct`s
Plain data records (vectors, bounding boxes, colors, hit results) are declared with `struct` and live purely on the stack with zero heap allocations:

```aware
struct Vec2 {
    x: Float,
    y: Float,
}

struct HitBox {
    pos: Vec2,
    size: Vec2,
}

fn translate(b: HitBox, dx: Float, dy: Float) -> HitBox r [] w [] {
    let mut moved = b;
    moved.pos.x += dx;
    moved.pos.y += dy;
    return moved;
}
```

- **Zero Contract Overhead (`r [] w []`):** Unlike global SoA `comp` tables, constructing, reading, passing/returning by value, or mutating local `struct` values requires **no** `r [...]` or `w [...]` contract permissions.
- **Mutability & Nesting:** Value `struct`s support arbitrarily nested `struct` fields (`moved.pos.x`), field reads (`v.x`), and field mutation on `let mut` bindings (`v.x = 3.0;`). Mutating a field of an immutable `let` struct binding or declaring cyclic value structs is a **hard compile error**.
- **C11 Lowering:** Every `struct` lowers directly to a topologically ordered C11 `typedef struct { ... } AwareStruct_<Name>;` emitted ahead of SoA tables and function prototypes, so nested structs compile cleanly regardless of declaration order.

### 3.4 Fixed-Size Stack Arrays (`[T; N]`)
Fixed-size stack arrays store `N` contiguous elements of type `T` on the stack with zero heap allocations, where `N` is a positive integer literal or top-level `Int` `const`:

```aware
const SLOTS: Int = 4;

struct Grid {
    cells: [Int; SLOTS],
}

fn sum_cells(arr: [Int; SLOTS]) -> Int r [] w [] {
    let mut total = 0;
    for i in 0..SLOTS {
        total += arr[i];
    }
    return total;
}
```

- **Construction & Mutation:** Construct fixed arrays with array literals (`[1, 2, 3, 4]`) or repeat literals (`[0; SLOTS]`), read with `arr[i]`, and mutate elements on `let mut` bindings (`arr[i] = val;`, `grid.cells[i] += 1;`). Mutating an element of an immutable `let` array or using a non-positive/non-`Int` length is a **hard compile error**.
- **Value Semantics & Bounds Checks:** `[T; N]` lowers to a zero-overhead C11 wrapper struct (`typedef struct { T data[N]; } AwareArray_<T>_<N>;`) so fixed arrays pass and return by value, nest inside value `struct`s, require no `r`/`w` contracts, and perform bounds-checked indexing.

#### Pass-by-Reference Parameters (`in` / `inout`)
To avoid copying large value `struct`s or fixed-size `[T; N]` arrays across function calls, parameters may be qualified with `in` (read-only pointer) or `inout` (mutable pointer):

```aware
struct Mesh {
    verts: [Float; 256],
    count: Int,
}

struct FrameBuf {
    tris: [Int; 256],
    drawn: Int,
}

fn build_frame(in mesh: Mesh, inout frame: FrameBuf) -> Void r [] w [] {
    frame.tris[0] = mesh.count;
    frame.drawn += 1;
}
```

- **Zero-Copy C11 Lowering:** `in name: T` emits `const T *` and `inout name: T` emits `T *` in C11. Callers pass arguments with normal call syntax (`build_frame(mesh, frame)`); `awarec` takes the address automatically (or forwards existing `in`/`inout` pointers directly) with zero copies.
- **Length-Generic Slice Parameters (`in [T]` / `inout [T]`):** Functions that operate on arrays of arbitrary length accept unsized slices `in [T]` (read-only) or `inout [T]` (mutable), matching any fixed-size `[T; N]` array or existing slice of element type `T` at the call site:
  ```aware
  fn sort_ints(inout xs: [Int]) -> Void r [] w [] {
      for i in 0..xs.len() {
          for j in (i + 1)..xs.len() {
              if (xs[j] < xs[i]) {
                  let tmp = xs[i];
                  xs[i] = xs[j];
                  xs[j] = tmp;
              }
          }
      }
  }

  fn sum_ints(in xs: [Int]) -> Int r [] w [] {
      let mut total = 0;
      for i in 0..xs.len() {
          total += xs[i];
      }
      return total;
  }
  ```
  - **Fat-Pointer C11 Lowering & Bounds Checks:** `in [T]` lowers to `typedef struct { const T *ptr; int64_t len; } AwareConstSlice_<T>;` and `inout [T]` lowers to `typedef struct { T *ptr; int64_t len; } AwareSlice_<T>;`. Slices support `.len() -> Int` and runtime bounds-checked indexing (`xs[i]`), trapping loudly to `stderr` with `file:line`, index, and length on negative or out-of-bounds access.
  - **Parameter-Only Views:** Unsized slice types `[T]` are valid only on `in` and `inout` function parameters (forgetting `in`/`inout`, nesting unsized slices like `[[Int]]`, returning `[T]`, storing `[T]` in `comp`/`struct`/`enum`, or binding a slice directly to a `let` variable are **hard compile errors**).
- **Eligible Types & Zero Contract Overhead:** `in` and `inout` apply to value `struct`s, fixed-size `[T; N]` arrays, and unsized `[T]` slices (using them on primitives is a **hard compile error**). Passing local data by `in`/`inout` requires **no** extra `r [...]` or `w [...]` contracts.
- **Compile-Time Mutability & Aliasing Rules:**
  - Mutating an `in` parameter (assigning to it, mutating a field/element, or passing it to an `inout` parameter) is a **hard compile error**.
  - Passing an argument to an `inout` parameter requires a mutable local binding (`let mut`) or another `inout` parameter; passing an immutable binding, `in` parameter, or temporary expression is a **hard compile error**.
  - **No Mutable Aliasing (Disjoint Field Paths Allowed):** Passing overlapping places to two `inout` parameters, or as both `in` and `inout`, in the same function call is a **hard compile error** — including identical fields (`f.a, f.a`), parent + child (`f, f.a`), or dynamically indexed elements (`arr[i], arr[j]`). Passing **disjoint fields of the same struct** (e.g., `sort_tri_indices(f.order, f.tris, count)` where `f.order` is `inout [Int]` and `f.tris` is `in [ScreenTri]`) or statically distinct constant array indices (`arr[0], arr[1]`) is permitted, as is passing the same place to multiple read-only `in` parameters.

### 3.5 Tagged `enum`s & Exhaustive `match`
Algebraic sum types are declared with `enum` and support both unit variants and single-payload variants:

```aware
enum Mode {
    Idle,
    Running,
    Damage(Int),
}

fn describe(m: Mode) -> Int r [] w [] {
    if (m == Mode::Idle) {
        return 0;
    }
    match m {
        Mode::Idle => { return 0; },
        Mode::Running => { return 1; },
        Mode::Damage(amt) => { return amt; },
    }
}
```

- Variants may be referenced with `Name::Variant` (preferred) or `Name.Variant` in expressions and `match` arms, and compared directly with `==` and `!=`.
- Every `match` statement must cover **all** variants exhaustively (missing or duplicate arms are **hard compile errors**).

### 3.6 Multi-File `import`, `filename::` Namespacing & `r`/`w` Ceilings
Core `.aware` modules are imported relative to the importing file with optional caller-enforced read/write ceilings:

```aware
import "math_utils.aware";                           // pure ceiling: r [] w []
import "systems/ui.aware" r [Health] w [Display];    // explicit r/w ceiling
import "std/str.aware";                              // standard library (project-root relative)
import "std/vec.aware";                              // bounded stack vectors (r [] w [])
import "std/fs.aware" r [OsFs] w [OsFs];             // capability-safe file/line helpers
import "os_bridge/sdl3.aware";                       // locked Zone 1 OS bridge
```

- **Automatic `filename::` Namespacing:** Every imported core module derives its namespace prefix from the file's stem (e.g., `systems/ui.aware` -> `ui::`, `std/str.aware` -> `str::`, `std/vec.aware` -> `vec::`, `std/fs.aware` -> `fs::`). All imported functions, constants, structs, and enums **must** be referenced through their prefix (`ui::update_hud()`, `str::str_trim(s)`, `vec::vec_int_new(8)`, `fs::read_text(path)`), preventing cross-file name collisions and making every external dependency explicit at the call site.
- **Prefix Collision & Cycle Rejection:** Importing two different files with the same filename stem in the same file (e.g., `a/utils.aware` and `b/utils.aware`) or forming a circular import chain is a **hard compile error**. Repeated or diamond imports of the same file are deduplicated automatically.
- **Caller-Enforced `r`/`w` Ceilings:** Every function inside an imported core file may only declare/use (directly or transitively) `r` and `w` components within the importing ceiling (`r [] w []` by default when omitted). If the same file is imported from multiple sites with different ceilings, Stage 3 enforces the **strictest ceiling** (intersection of all callers' ceilings) so access is never silently widened.
- **Standard Library (`std/`):** Resolves against the project root (nearest ancestor containing `bridge.lock`) from both the root and nested subdirectories, tree-shakes unused `std/` functions cleanly out of generated C11, and enforces `r`/`w` ceilings on every reachable `std/` function:
  - `std/str.aware` (`str::`, pure `r [] w []`): `str_len`, `str_eq`, `str_contains`, `str_starts_with`, `str_find`, `str_find_from`, `str_is_space`, `str_trim`, `str_slice`, `str_split_first`, `str_split_at`, `parse_int` / `str_parse_int`, `parse_float` / `str_parse_float` with explicit result structs (`StrSliceResult`, `StrSplitResult`, `IntParseResult`, `FloatParseResult`).
  - `std/vec.aware` (`vec::`, pure `r [] w []`): zero-heap fixed-capacity stack vectors `IntVec` / `FloatVec` (`VEC_MAX_CAP = 256`) and `StrVec` (`STR_VEC_MAX_CAP = 64`, items stored as persistent `Str<STR_VEC_ITEM_CAP>` with `STR_VEC_ITEM_CAP = 64` for `brief`-safe ownership) with `new`, `push`, `get`, `set`, `pop`, `len`, `cap`, `clear`, plus `vec_int_contains` and `vec_str_contains` (`IntVecResult` / `FloatVecResult` / `StrVecResult`).
  - `std/rng.aware` (`rng::`, pure `r [] w []`): deterministic, zero-global-state Xorshift64 PRNG (`Rng`, `RngInt`, `RngFloat`) with `rng_new(seed)` (safe on `seed == 0`), `rng_next_int(rng)` / `rng_next_u64(rng)`, `rng_range(rng, min_val, max_val)` (`[min_val, max_val)`), and `rng_float(rng)` (`[0.0, 1.0)`).
  - `std/fs.aware` (`fs::`, built on locked `os_bridge/fs.aware`): `exists`, `read_text` (`FsReadResult`), `write_text`, and pure line helpers `count_lines`, `next_line`, `next_line_from` (`FsLineCursor`), `line_at` (`FsLineSplit`). Note: `fs::read_text(path)` calls both `fs_exists(path)` and `fs_read(path)`, so disk-free `mock (...)` tests must mock both symbols.

### 3.7 Fixed-Size Persistent Strings (`Str<N>`)
Persistent strings that live in `comp` tables, value `struct`s, fixed arrays (`[Str<32>; 8]`), local bindings, or function parameters/returns use `Str<N>`, where `N` is a positive compile-time integer literal or top-level `Int` `const`:

```aware
const NAME_CAP: Int = 32;

comp Player {
    name: Str<NAME_CAP>,
}

struct Tag {
    label: Str<16>,
}

fn rename(id: Int, suffix: String) -> Void r [] w [Player] {
    brief {
        let full = "Hero_" + suffix;
        Player[id].name = full; // checked runtime copy into flat Str<32> buffer
    }
}
```

- **Flat Zero-Heap C11 Layout:** Each `Str<N>` lowers to a fixed-size C11 value struct (`typedef struct { char data[N + 1u]; size_t len; } AwareStr_<N>;`) that stores a null-terminated UTF-8 payload inline with zero heap allocations.
- **Copying & Conversions:** Copy a `String` literal, a `brief`-scoped `String`, or another `Str<M>` into a `Str<N>` via initialization (`let s: Str<16> = "ok";`), assignment (`Player[0].name = tmp;`), explicit construction (`Str<16>.from(expr)`), or in-place mutation (`buf.copy(expr)` on a `let mut` binding or writable `comp` field). `Str<N>` also supports `.len()`, `.slice(start, end)`, `.contains(sub)`, `.starts_with(prefix)`, `.char_at(index)`, `+`, `==`, and `!=`.
- **Compile-Time Literal Bounds Check:** Assigning or passing a string literal (or `const String`) whose byte length exceeds `N` is a **hard compile error**.
- **Runtime Overflow Diagnostics (No Silent Truncation):** Copying a dynamic string longer than `N` into a `Str<N>` prints an explicit diagnostic to `stderr` naming the exact target variable/field, source file and line number, attempted length, and maximum capacity `N`, then exits non-zero.

### 3.8 Scoped Temporary Memory (`brief { ... }`)
Aware eliminates hidden heap allocations and garbage collection for temporary strings via explicit bump-allocated `brief { ... }` scratch scopes:

```aware
for i in 0..1000 {
    brief {
        let msg = "tick=" + int_to_str(i);
        os_log(msg, i);
    } // O(1) bump-pointer restore (buffer bytes are NOT zeroed)
}
```

- **O(1) Bump Arena & Nesting:** Entering `brief { ... }` saves the current arena offset (`aware_brief_offset`) and exiting restores it without zeroing buffer bytes. Nested `brief { ... }` blocks save and restore their own offsets cleanly, and `return`, `break`, `continue`, and `try` `longjmp` unwind active `brief` scopes automatically.
- **Mandatory Loop Scoping:** Constructing temporary strings (`+`, `int_to_str(...)`, `float_to_str(...)`, `float_to_str_fixed(...)`, `.slice(...)`, `.char_at(...)`) inside a `while` or `for` loop **must** be wrapped in an enclosing `brief { ... }` block; otherwise Stage 3 emits a **hard compile error** pointing to the loop. Non-allocating string queries (`.len()`, `.byte_at(i)`, `.find(sub)`, `.find_from(sub, start)`, `.contains(sub)`, `.starts_with(pre)`) require no `brief` block.
- **Strict Escape Analysis:** A `brief`-scoped `String` (or value derived from one) **cannot** escape its `brief` block: returning it from a function, assigning it directly to a `comp` `String` field, assigning it to an outer `let mut` binding, or pushing/setting it into an outer `List<String>` are all **hard compile errors**. To persist temporary text past a `brief` block, copy it into a fixed-size `Str<N>` (e.g., `Player[0].name = tmp;` or `let saved: Str<32> = tmp;`).
- **Runtime Arena Overflow Diagnostics:** The default `brief` arena capacity is `64 KiB` (customizable at C compile time via `-DAWARE_BRIEF_CAPACITY=<bytes>`). If an allocation inside `brief { ... }` exceeds remaining space, the runtime prints a diagnostic to `stderr` showing the source file/line, requested bytes, remaining bytes, and total `brief` buffer capacity, then exits non-zero.

### 3.9 Scoped Runtime Heap Memory (`loan { ... }`) & File I/O
When a buffer's size cannot be known at compile time (such as reading a file of arbitrary length), Aware uses deterministic `loan { ... }` scopes backed by tracked `malloc`/`free` allocations with zero garbage collection:

```aware
comp Config {
    header: Str<32>,
    version: Int,
}

fn load_config(path: String) -> Void r [OsFs] w [Config] {
    loan {
        let raw = file_read(path);               // exact runtime size allocated in `loan`
        Config[0].header = raw.slice(0, 8);      // safe checked copy into persistent Str<32>
        Config[0].version = str_to_int(raw.slice(9, 12));
    } // every heap allocation created in `loan` is deterministically freed here
}
```

- **Deterministic Auto-Free & Unwinding:** Each `loan { ... }` block pushes a tracked allocation frame (`AwareLoanFrame`) and automatically calls `free()` on every allocation created within that block at the closing `}`. Nested `loan` blocks manage independent frames, and early exits via `return`, `break`, `continue`, or `try` `longjmp` unwind and free all active inner `loan` frames with zero leaks.
- **Strict Escape Analysis:** Just like `brief`, a `loan`-scoped string/buffer **cannot** escape its enclosing `loan { ... }` block: returning it directly from a function, assigning it directly to a `comp` `String` field, assigning it to an outer `let mut` binding, or pushing/setting it into an outer `List<String>` are **hard compile errors**. Persist needed data by copying into a fixed-size `Str<N>` or parsing into non-borrowed types (`Int`, `Float`, `Bool`).
- **Built-in File I/O (`file_read` / `file_read_bytes` / `file_write` / `file_write_bytes`) with Mandatory `OsFs` Contracts:**
  - `file_read(path) -> String` (**requires `r [OsFs]`**): opens `path`, measures exact byte length at runtime (`fseek`/`ftell`), allocates an exact null-terminated `size + 1` buffer inside the enclosing `loan { ... }` block, reads the contents, and closes the file handle. Calling `file_read(...)` outside a `loan { ... }` block or from a function missing `r [OsFs]` (directly or transitively) is a **hard compile error**.
  - `file_read_bytes(path) -> List<Int>` (**requires `r [OsFs]`**): opens `path` in binary mode (`"rb"`), reads the exact file contents without null-termination truncation, and returns an owned `List<Int>` containing every byte as an integer in `0..=255` (preserving embedded `0x00` and `0xFF` bytes for round-tripping binary files such as `.wav` headers and PCM payloads written by `file_write_bytes`). Because it returns an owned `List<Int>`, it does not require a `loan { ... }` block; calling `file_read_bytes(...)` from a function missing `r [OsFs]` (directly or transitively) is a **hard compile error**.
  - `file_write(path, content) -> Void` (**requires `w [OsFs]`**): writes a string literal, `Str<N>`, `brief` string, or `loan` string directly to `path` and closes the handle with zero dynamic heap buffer required. Calling `file_write(...)` from a function missing `w [OsFs]` (directly or transitively) is a **hard compile error**.
  - `file_write_bytes(path, data) -> Void` (**requires `w [OsFs]`**): writes raw binary bytes from a fixed array `[Int; N]`, slice `[Int]`, or dynamic `List<Int>` directly to `path` using `fopen(..., "wb")` + `fwrite` (never routed through null-terminated `String`/`strlen`, so embedded `0x00` bytes are preserved intact). Every element is validated in `0..=255` before writing; any out-of-range value (such as `-1` or `256`) triggers an immediate loud crash to `stderr` with source `file:line`, index, and invalid value before exiting non-zero. Calling `file_write_bytes(...)` without `w [OsFs]` (directly or transitively) is a **hard compile error**.
- **Runtime Allocation & File Error Diagnostics:** If a `loan` allocation (`malloc`) returns `NULL`, the runtime prints the source file/line and requested byte size to `stderr` and exits non-zero. If `file_read`, `file_read_bytes`, `file_write`, or `file_write_bytes` fails to open, seek, size, read, write, or close a file, the runtime prints the exact file path, source file/line, and OS error (`strerror(errno)`) to `stderr` and exits non-zero (no silent failure).

---

## 4. Two-Zone OS Bridge Architecture

Aware enforces a strict physical and semantic boundary between untrusted/platform-specific OS bindings and deterministic application logic:

```text
project/
├── bridge.lock          # Cryptographic manifest pinning approved OS bridge symbols & hashes
├── os_bridge/           # Zone 1: OS & C FFI layer (raw externs allowed, inward-only)
└── game/                # Zone 2: Deterministic game logic (strict r/w contracts)
```

### 4.1 `/os_bridge/` Zone
- **Manifest-Locked (`bridge.lock`):** Every file and exported symbol in `/os_bridge/` must match the entries, `r=[...] w=[...]` permissions, and SHA-256 hashes locked in `bridge.lock` (regenerated via `awarec lock`). Unlisted or modified bridge symbols fail compilation immediately.
- **Contract-Aware C-FFI `extern fn` Bindings:** Only files inside `/os_bridge/` may declare `extern fn` bindings to OS or C runtime/library functions. `extern fn` declarations support explicit Aware `r [...] w [...]` contracts so C-FFI bindings participate directly in contract enforcement:
  ```aware
  extern fn aware_rt_log(tag: String, code: Int) -> Int;
  extern fn sdl_poll_quit() -> Int r [Input] w [];
  ```
- **Inward-Only Call & Import Direction:** Core files outside `/os_bridge/` may import and call approved functions exported from `/os_bridge/`. Files inside `/os_bridge/` **must never** import or call anything outside `/os_bridge/`.
- **Standard Console Bridge (`os_bridge/io.aware`):** Exports `os_log(tag: String, code: Int) -> Int` (`[aware] <tag>: <code>\n`) and `os_println(msg: String) -> Void` (plain `<msg>\n` without prefix or trailing code), both requiring `w [OsConsole]`.
- **Native Linker Flags & Dependency Checks:** `awarec` supports passing extra linker/compiler flags (`-l<lib>`, `-L<dir>`, `-I<dir>`, `--link-arg <flag>`, `--c-src <file.c>`). When linking SDL3 builds, `awarec` runs a pre-flight check for `gcc` and `<SDL3/SDL.h>` / `libSDL3` and reports an actionable install hint if missing.

### 4.2 Official SDL3 OS Bridge (`os_bridge/sdl3.aware`)
Backed by the zero-boilerplate C11 wrapper (`os_bridge/sdl3_bridge.h`, `os_bridge/sdl3_bridge.c`) and linked with `-lSDL3`. Importing `"os_bridge/sdl3.aware"` **automatically compiles `os_bridge/sdl3_bridge.c` and links `-lSDL3`** (no manual `--c-src` or `-lSDL3` flag is needed). The official SDL3 bridge exposes four explicit hardware contracts:

| Contract | Bridge Functions | Description |
| :--- | :--- | :--- |
| **`w [Display]`** | `display_open(title, width, height) -> Int`, `display_clear(red, green, blue)`, `display_draw_rect(x, y, width, height, red, green, blue)`, `display_draw_line(x1, y1, x2, y2, red, green, blue)`, `display_begin_lines()`, `display_push_line(x1, y1, x2, y2, red, green, blue, alpha)`, `display_flush_lines()`, `display_draw_filled_triangle(x1, y1, x2, y2, x3, y3, red, green, blue, alpha)`, `display_begin_triangles()`, `display_push_triangle(x1, y1, x2, y2, x3, y3, red, green, blue, alpha)`, `display_flush_triangles()`, `display_load_bmp(path) -> Int`, `display_draw_texture(id, x, y, width, height)`, `display_free_texture(id)`, `display_draw_text(text, x, y, red, green, blue)`, `display_present()`, `display_close()` | Window + hardware-accelerated 2D renderer lifecycle, filled rectangles, single lines (`display_draw_line`), **batched line submission** (`display_begin_lines` / `display_push_line` / `display_flush_lines` backed by a static point buffer with zero per-frame heap allocations, coalescing connected runs into `SDL_RenderLines` with cached blend mode and draw color, flushing automatically on color/blend-mode changes, buffer capacity, or `display_present()`), single filled triangles (`display_draw_filled_triangle`), **batched triangle submission** (`display_begin_triangles` / `display_push_triangle` / `display_flush_triangles` backed by a static vertex buffer with zero per-frame heap allocations, submitting queued triangles in a single `SDL_RenderGeometry` draw call per blend mode while preserving draw order), fixed-table integer-handle BMP textures (`-1` on load failure, auto-freed on `display_close()`), built-in debug text rendering (`SDL_RenderDebugText`), and VSync presentation (uncapped when `SDL_VIDEODRIVER=dummy` or `AWARE_UNCAPPED=1` for headless soak tests). |
| **`r [Input]`** | `input_poll() -> Int`, `input_key_down(scancode) -> Int`, `input_mouse_x() -> Int`, `input_mouse_y() -> Int`, `input_mouse_down(button) -> Int`, `input_mouse_dx() -> Float`, `input_mouse_dy() -> Float` | Event polling (`1` on quit/close; resets and accumulates per-frame relative mouse motion deltas), SDL3 scancode keyboard queries (with named `KEY_W`/`A`/`S`/`D`/`Q`/`E`/`R`, `KEY_UP`/`DOWN`/`LEFT`/`RIGHT`, `KEY_SPACE`, `KEY_ESC`/`KEY_ESCAPE`, `KEY_ENTER`, `KEY_LSHIFT`, `KEY_0`–`KEY_9` constants), mouse coordinates/buttons (`1`=left, `2`=middle, `3`=right), and per-frame relative mouse deltas (`dx`, `dy`). |
| **`w [Input]`** | `input_set_relative_mouse(enabled: Bool) -> Bool` | Toggles SDL3 relative mouse mode (`SDL_SetWindowRelativeMouseMode`) for FPS mouse-look and clears pending mouse deltas; returns `true` on success (auto-released on `display_close()`). |
| **`w [Audio]`** | `audio_beep(freq, duration_ms) -> Int`, `audio_play_wav(path) -> Int` | SDL3 audio stream tone synthesis and WAV playback. |
| **`r [Time]`** | `time_ticks_ms() -> Int`, `time_delta() -> Float`, `time_sleep_ms(ms)` | Monotonic millisecond ticks (`SDL_GetTicks`), clamped frame delta seconds (`time_delta()`), and millisecond sleep (`SDL_Delay`). |

#### Windows Cross-Compilation (`--target windows`)
`awarec init` bundles the official MinGW `x86_64` SDL3 SDK under `os_bridge/win32/` (`include/`, `lib/libSDL3.dll.a`, and `bin/SDL3.dll`). When compiling an SDL3 project with `--target windows`, `awarec` automatically passes `-Ios_bridge/win32/include -Los_bridge/win32/lib -lSDL3 -mwindows` to `x86_64-w64-mingw32-gcc` and copies `os_bridge/win32/bin/SDL3.dll` next to the output `.exe` so it runs standalone on Windows.

### 4.2b Hardware 3D Graphics Bridge (`os_bridge/gfx3d.aware`) — OpenGL 4.6 Core & Vulkan 1.4
A backend-agnostic, handle-based hardware Z-buffered 3D graphics interface with two swappable Zone 1 C11 backends behind the exact same Aware API (zero game-code changes required to switch):

- **OpenGL 4.6 Core / GLSL 4.60 (`--gfx3d=opengl`, default):** Implemented in `os_bridge/gfx3d_gl_bridge.h` and `os_bridge/gfx3d_gl_bridge.c`. Importing `"os_bridge/gfx3d.aware"` **automatically compiles `os_bridge/gfx3d_gl_bridge.c` and links `-lGL` (or `-lopengl32` on Windows) plus `-lSDL3`**. Creates a resizable SDL3 OpenGL 4.6 Core window (`SDL_WINDOW_OPENGL`, 24-bit hardware depth buffer, `GL_DEPTH_TEST`/`GL_LESS`, `GL_CULL_FACE` back-face culling), loads GL 4.6 Core entry points directly via `SDL_GL_GetProcAddress` (zero GLAD/GLEW dependency), and embeds a GLSL 4.60 (`#version 460 core`) multi-light shader (base ambient + directional light + 8 uniform-array point lights with smooth distance attenuation multiplied by `texel.rgb * v_color`).
- **Vulkan 1.4 / SPIR-V (`--gfx3d=vulkan`):** Implemented in `os_bridge/gfx3d_vk_bridge.h` and `os_bridge/gfx3d_vk_bridge.c`. Passing `--gfx3d=vulkan` (or `--gfx3d vulkan`) **automatically compiles `os_bridge/gfx3d_vk_bridge.c` and links `-lvulkan` (or `-lvulkan-1` on Windows) plus `-lSDL3`**. Creates a resizable SDL3 Vulkan window (`SDL_WINDOW_VULKAN` + `SDL_Vulkan_CreateSurface`, with automatic `VK_EXT_headless_surface` fallback for headless software testing), initializes a Vulkan 1.4 (`VK_API_VERSION_1_4`) instance/device/swapchain/depth buffer (`D32_SFLOAT` with fallback)/render pass/pipeline with 2-frames-in-flight sync, an epoch-tagged deferred GPU resource destroy queue with async texture staging uploads (eliminating both `vkDeviceWaitIdle` destroy stalls and `vkQueueWaitIdle` texture upload stalls), `set = 0` combined image-sampler descriptors, `set = 1` per-frame host-visible lighting UBO (`dir + ambient + 8 point lights`), and embeds precompiled SPIR-V 1.3 bytecode with 128-byte vertex push constants (`mvp` + `model`) matching the OpenGL shader identically (zero runtime shader-compiler dependency).
- **Multi-Light, Ambient & Directional Shadow Mapping:**
  - `gfx3d_set_ambient(r, g, b)` configures the base ambient lighting term (defaults to `(0.18, 0.20, 0.24)` for backward compatibility; negative values clamp to `0.0`).
  - `gfx3d_set_light(dir_x, dir_y, dir_z, r, g, b)` controls the directional key light (backward-compatible default when no point lights are enabled).
  - Fixed 8-slot point light table (`0..7`) under `w [Display]`: `gfx3d_point_light_set(index, x, y, z, r, g, b, intensity, radius)`, `gfx3d_point_light_disable(index)`, and `gfx3d_point_lights_clear()`.
  - Each active point light contributes world-space Lambertian diffuse `max(dot(N, L), 0.0)` with smooth quadratic distance attenuation `(1.0 - clamp(dist / radius, 0.0, 1.0))^2` multiplied by `rgb * intensity` across both backends. Negative colors, `intensity <= 0.0`, or `radius <= 0.0` are safely clamped (treating zero/negative radius or intensity as zero contribution with no division by zero), and indices outside `0..7` log loud `file:line` diagnostics to `stderr` without crashing or corrupting state.
  - **Automatic Two-Pass Directional Shadow Mapping (`2048x2048`, 3x3 PCF):** Shadows default to disabled (`0`) for full backward compatibility. Calling `gfx3d_shadows_set_enabled(1)` automatically enables transparent two-pass rendering on both OpenGL 4.6 Core (`GL_DEPTH_COMPONENT32F` FBO) and Vulkan 1.4 (`D32_SFLOAT` depth render pass + vertex-only shadow pipeline): draws submitted between `gfx3d_begin_frame()` and `gfx3d_end_frame()` are recorded and automatically replayed into the 2048×2048 orthographic shadow depth pass before the main pass with zero extra caller boilerplate. Use `gfx3d_shadows_set_cast(0)` / `gfx3d_shadows_set_cast(1)` (default `1`) around specific draws (such as emissive markers or skyboxes) to skip casting shadows for those draws without disabling shadow receiving or the shadow pass. Configure the orthographic frustum around the origin along the directional light with `gfx3d_shadows_set_bounds(half_extent, near_plane, far_plane)` (default `15.0, 0.5, 60.0`; non-positive/inverted bounds clamp safely with loud `file:line` stderr diagnostics) and depth acne bias with `gfx3d_shadows_set_bias(bias)` (default `0.002`, clamped to `0.0..0.1`). Border clamping (`1.0`) keeps geometry outside the frustum lit, and 3×3 PCF attenuates only the directional diffuse term so ambient and point lights remain unshadowed identically across OpenGL NDC (`[-1, 1]`) and Vulkan NDC (`[0, 1]`).
- **Zero-Copy 11-Float Mesh & RGBA Texture Uploads:**
  - `gfx3d_mesh_create(in verts: [Float], in indices: [Int]) -> Int` accepts any fixed-size `[Float; N]` / `[Int; M]` array via zero-copy `in` slices using an interleaved **11-Float vertex layout** (`px, py, pz, nx, ny, nz, r, g, b, u, v`), storing GPU mesh handles (`0..511`) in a fixed-capacity 512-slot table with loud `file:line` diagnostics and deterministic teardown in `gfx3d_close()`.
  - `gfx3d_texture_create(in rgba: [Int], width: Int, height: Int) -> Int` uploads 4-channel RGBA pixel data (`0..255` per `Int`, `rgba.len == width * height * 4`) using linear filtering and `REPEAT` wrapping, returning user texture handles (`1..=256`) from a fixed-capacity 256-slot table. Passing `0` or `-1` to `gfx3d_bind_texture(handle)` binds a built-in 1x1 white RGBA fallback texture so untextured colored meshes multiply cleanly by `1.0`. Calling `gfx3d_texture_destroy(0)` on the built-in fallback handle is a silent no-op (safe when destroying the return value of `gfx3d_load_glb_texture` on untextured `.glb` assets); negative (`-1`) and out-of-range (`>= 257`) handles or invalid dimensions log loud `file:line` diagnostics to `stderr`.
- **2D Screen-Space HUD / Overlay Pass (`w [Display]`):** `gfx3d_draw_rect(x, y, w, h, r, g, b, a)`, `gfx3d_draw_line(x1, y1, x2, y2, r, g, b, a)`, and `gfx3d_draw_text(text, x, y, scale, r, g, b, a)` render screen-space crosshairs, bars, and built-in 5×7 ASCII bitmap font text automatically on top of the 3D scene in `gfx3d_end_frame()` with depth testing disabled and alpha blending enabled identically across OpenGL 4.6 Core and Vulkan 1.4 (pixel coordinates from top-left `(0, 0)`, RGBA floats `0.0..1.0`, zero external font dependencies).
- **Named SDL3 Scancode Constants:** `os_bridge/gfx3d.aware` (and `os_bridge/sdl3.aware`) export standard SDL3 keyboard scancode `const` values for `gfx3d_key_down(...)` / `input_key_down(...)`: `KEY_W` (26), `KEY_A` (4), `KEY_S` (22), `KEY_D` (7), `KEY_Q` (20), `KEY_E` (8), `KEY_R` (21), `KEY_SPACE` (44), `KEY_ESCAPE` / `KEY_ESC` (41), `KEY_ENTER` (40), `KEY_UP` (82), `KEY_DOWN` (81), `KEY_LEFT` (80), `KEY_RIGHT` (79), `KEY_LSHIFT` (225), `KEY_1`–`KEY_9` (30–38), and `KEY_0` (39).
- **Project-Root-Relative Bridge Imports:** Core `.aware` files inside subdirectories (such as `examples/showcase/main.aware`) may import `"os_bridge/gfx3d.aware"` directly against the ancestor `bridge.lock` project root, while existing relative paths (such as `"../../os_bridge/gfx3d.aware"`) continue to work unchanged.
- **Binary glTF 2.0 (`.glb`) Multi-Primitive & Cached Document Loader (`os_bridge/gfx3d_glb_loader.c`):** Vendored single-header `cgltf.h` (MIT) and `stb_image.h` (Public Domain / MIT) live directly in `os_bridge/` with zero external shared-library dependencies and are compiled automatically whenever `"os_bridge/gfx3d.aware"` is imported.
  - **Cached Document Handle API (Recommended for Multi-Primitive Assets):** Parses a `.glb` once into a 32-slot document table, caches flattened primitives + world transforms, and deduplicates uploaded GPU textures per glTF image index so multiple primitives sharing an embedded PNG/JPEG reuse the exact same VRAM texture handle:
    - `gfx3d_glb_open(path: String) -> Int` (`r [OsFs] w []`): parses `.glb` once and returns doc handle (`0..31`) or `-1` on error.
    - `gfx3d_glb_doc_primitive_count(doc: Int) -> Int` (`r [] w []`): returns total triangle primitives in the open doc (`-1` on invalid/closed handle).
    - `gfx3d_glb_doc_load_mesh(doc: Int, prim_index: Int) -> Int` (`r [] w [Display]`): uploads primitive `prim_index` with baked node world transforms and `pbrMetallicRoughness.baseColorFactor` RGB tint (clamped `0..1`, multiplied with `COLOR_0` or default white).
    - `gfx3d_glb_doc_load_texture(doc: Int, prim_index: Int) -> Int` (`r [] w [Display]`): decodes/uploads `baseColorTexture` once per glTF image index and returns the cached GPU texture handle (`>= 1`), `0` fallback when untextured, or `-1` on error.
    - `gfx3d_glb_close(doc: Int) -> Void` (`r [] w []`): frees the parsed `cgltf_data` and releases the doc slot (caller retains ownership of uploaded GPU mesh/texture handles; invalid/closed handles log loud `file:line` diagnostics).
  - **Path-Based Convenience API (Backward-Compatible):** `gfx3d_glb_primitive_count(path)` (`r [OsFs] w []`), `gfx3d_load_glb_mesh(path)` / `gfx3d_load_glb_mesh_at(path, prim_index)` (`r [OsFs] w [Display]`), and `gfx3d_load_glb_texture(path)` / `gfx3d_load_glb_texture_at(path, prim_index)` (`r [OsFs] w [Display]`) apply the same baked node world transforms, `baseColorFactor` RGB tint, top-left glTF UV orientation, and single non-fatal missing-attribute warnings.

| Contract | Bridge Functions | Description |
| :--- | :--- | :--- |
| **`w [Display]`** | `gfx3d_open(title, width, height) -> Int`, `gfx3d_close()`, `gfx3d_begin_frame(r, g, b)`, `gfx3d_end_frame()`, `gfx3d_clear_depth()`, `gfx3d_set_unlit(enabled: Bool)`, `gfx3d_set_camera(eye_x, eye_y, eye_z, target_x, target_y, target_z, fov_deg, near_z, far_z)`, `gfx3d_set_light(dir_x, dir_y, dir_z, r, g, b)`, `gfx3d_set_ambient(r, g, b)`, `gfx3d_point_light_set(index, x, y, z, r, g, b, intensity, radius)`, `gfx3d_point_light_disable(index)`, `gfx3d_point_lights_clear()`, `gfx3d_shadows_set_enabled(enabled)`, `gfx3d_shadows_set_bounds(half_extent, near_plane, far_plane)`, `gfx3d_shadows_set_bias(bias)`, `gfx3d_shadows_set_cast(enabled)`, `gfx3d_shadows_set_center(x, y, z)`, `gfx3d_mesh_create(in verts: [Float], in indices: [Int]) -> Int`, `gfx3d_mesh_destroy(handle)`, `gfx3d_texture_create(in rgba: [Int], width, height) -> Int`, `gfx3d_texture_destroy(handle)`, `gfx3d_bind_texture(handle)`, `gfx3d_glb_doc_load_mesh(doc, prim_index) -> Int`, `gfx3d_glb_doc_load_texture(doc, prim_index) -> Int`, `gfx3d_draw_mesh(handle, in model_mat: [Float])`, `gfx3d_draw_mesh_trs(handle, tx, ty, tz, rx, ry, rz, sx, sy, sz)`, `gfx3d_draw_mesh_trs_tinted(handle, tx, ty, tz, rx, ry, rz, sx, sy, sz, r, g, b, a)`, `gfx3d_draw_rect(x, y, w, h, r, g, b, a)`, `gfx3d_draw_line(x1, y1, x2, y2, r, g, b, a)`, `gfx3d_draw_text(text, x, y, scale, r, g, b, a)` | Hardware Z-buffered 3D window/context lifecycle, color+depth clear, mid-frame depth clear (`gfx3d_clear_depth()` for FPS viewmodels), per-draw emissive/unlit toggle (`gfx3d_set_unlit(enabled)`, resets to `false` on open/begin_frame), swapchain/buffer present, perspective/look-at camera, configurable ambient + directional + up to 8 attenuated point lights, automatic two-pass 2048×2048 3×3 PCF directional shadow mapping (with per-draw shadow-cast toggle and movable shadow frustum center defaulting to `(0, 0, 0)`), zero-copy 11-float indexed mesh and RGBA texture creation/binding/deferred destruction, cached GLB doc mesh/texture uploads (with texture deduplication and `baseColorFactor` RGB tint), 4x4 column-major matrix / TRS / RGBA-tinted TRS drawing, and 2D screen-space HUD overlay pass. |
| **`r [] w []`** | `gfx3d_glb_doc_primitive_count(doc) -> Int`, `gfx3d_glb_close(doc)` | Pure cached `.glb` document primitive-count query and document teardown (caller keeps uploaded GPU handles). |
| **`r [OsFs] w []`** | `gfx3d_glb_open(path) -> Int`, `gfx3d_glb_primitive_count(path) -> Int` | Opens/caches a parsed `.glb` document handle or queries total triangle primitives in a `.glb` file (`-1` on parse/file error). |
| **`r [OsFs] w [Display]`** | `gfx3d_load_glb_mesh(path) -> Int`, `gfx3d_load_glb_texture(path) -> Int`, `gfx3d_load_glb_mesh_at(path, prim_index) -> Int`, `gfx3d_load_glb_texture_at(path, prim_index) -> Int` | Path-based single- and multi-primitive binary glTF 2.0 (`.glb`) mesh (with baked node world transforms + `baseColorFactor` tint) and embedded PNG/JPEG `baseColorTexture` loader returning standard `gfx3d` handles identically on OpenGL 4.6 Core and Vulkan 1.4. |
| **`r [Display]`** | `gfx3d_backend_name() -> String`, `gfx3d_version_string() -> String`, `gfx3d_window_width() -> Int`, `gfx3d_window_height() -> Int` | Runtime backend confirmation (`"OpenGL 4.6 Core"` or `"Vulkan 1.4"`, plus active GPU/driver version string) and current window/drawable dimensions (`0` when closed) for resize-safe 2D HUD layouts. |
| **`r [Input]`** | `gfx3d_poll_event() -> Int`, `gfx3d_key_down(scancode) -> Int`, `gfx3d_mouse_x() -> Int`, `gfx3d_mouse_y() -> Int`, `gfx3d_mouse_down(button) -> Int`, `gfx3d_mouse_dx() -> Float`, `gfx3d_mouse_dy() -> Float` | Window/resize event polling (`1` on quit/close; resets and accumulates per-frame relative mouse motion deltas), keyboard/mouse queries (with named `KEY_*` SDL3 scancode constants), and per-frame relative mouse deltas (`dx`, `dy`). |
| **`w [Input]`** | `gfx3d_set_relative_mouse(enabled: Bool) -> Bool` | Toggles SDL3 relative mouse mode (`SDL_SetWindowRelativeMouseMode`) directly on the `gfx3d` window for FPS mouse-look and resets pending deltas to `0.0` on toggle; returns `true` on success (auto-released on `gfx3d_close()`). |
| **`r [Time]`** | `gfx3d_time_ticks_ms() -> Int`, `gfx3d_time_ticks_us() -> Int`, `gfx3d_time_delta() -> Float` | Monotonic millisecond ticks, sub-millisecond microsecond ticks (`SDL_GetTicksNS() / 1000`), and clamped frame delta seconds. |
| **`w [Audio]`** | `gfx3d_audio_beep(freq: Float, duration_ms: Int)` | Built-in SDL3 audio stream sine-wave tone synthesis (no `os_bridge/sdl3.aware` import required, avoiding `KEY_*` constant collisions). |

### 4.2c Standalone Multi-Voice Audio Bridge (`os_bridge/audio.aware`)
Backed by `os_bridge/audio_bridge.h` and `os_bridge/audio_bridge.c` over SDL3's built-in audio API (`SDL_LoadWAV`, `SDL_ConvertAudioSamples`, `SDL_OpenAudioDeviceStream`). Importing `"os_bridge/audio.aware"` **automatically compiles `os_bridge/audio_bridge.c` and links `-lSDL3`** on Linux and Windows, with zero `KEY_*` or window-symbol collisions so it composes cleanly alongside `os_bridge/gfx3d.aware` or `os_bridge/sdl3.aware`. Uses a fixed 256-clip / 32-voice 48 kHz stereo float32 software mixer with stack-only callback mixing (zero heap churn during playback), smooth soft-limiting output clamp, ABA-safe generation-tagged voice handles, and graceful headless (`SDL_AUDIODRIVER=dummy`) operation:

| Contract | Bridge Functions | Description |
| :--- | :--- | :--- |
| **`w [Audio]`** | `audio_init() -> Bool`, `audio_shutdown()`, `audio_unload(handle)`, `audio_play(handle, volume, looping) -> Int`, `audio_stop(voice_handle)`, `audio_stop_all()`, `audio_set_volume(voice_handle, volume)`, `audio_set_master_volume(volume)` | Idempotent audio stream lifecycle, clip unloading (auto-stopping active voices), 32-voice overlapping SFX & looping music playback (returns voice handle `>= 0` or `-1`), per-voice / global stop, and clamped per-voice / master volume control. |
| **`r [OsFs] w [Audio]`** | `audio_load_wav(path: String) -> Int` | Loads a `.wav` file via `SDL_LoadWAV` and resamples to 48 kHz stereo float32; returns clip handle `>= 0` or `-1` on missing/invalid file. |
| **`r [Audio]`** | `audio_is_playing(voice_handle: Int) -> Bool` | Queries whether the generation-matched voice handle is currently active. |

### 4.2d Standalone Reliable/Unreliable UDP Networking Bridge (`os_bridge/net.aware`)
Backed by `os_bridge/net_bridge.h` and `os_bridge/net_bridge.c` (self-contained C11 POSIX UDP sockets on Linux with zero external libraries; Winsock2 + auto-linked `-lws2_32` on Windows). Importing `"os_bridge/net.aware"` **automatically compiles `os_bridge/net_bridge.c`** with zero symbol collisions alongside `gfx3d.aware`, `sdl3.aware`, and `audio.aware`. Uses fixed-capacity host (16) and peer (64/host) tables, generation-tagged ABA-safe handles (`-1` on invalid/exhausted slots), up to 8 channels, bounded 1200-byte payloads with malformed/oversized packet rejection, and reliable ACK/retransmission with duplicate suppression:

- **Event Constants & Struct:** `NET_EVENT_NONE = 0`, `NET_EVENT_CONNECT = 1`, `NET_EVENT_DISCONNECT = 2`, `NET_EVENT_RECEIVE = 3`, and value struct `NetEvent { kind: Int, peer_handle: Int, channel: Int, payload: String }`.

| Contract | Bridge Functions | Description |
| :--- | :--- | :--- |
| **`w [Net]`** | `net_init() -> Bool`, `net_shutdown()` | Idempotent networking subsystem init/shutdown (closes and frees all open hosts on shutdown). |
| **`w [Net]`** | `net_host_create(bind_ip, port, max_clients, channels) -> Int`, `net_client_create(channels) -> Int`, `net_connect(client_handle, address, port, channels) -> Int`, `net_disconnect(host_handle, peer_handle)`, `net_host_destroy(host_handle)` | Server/client UDP host creation, non-blocking connection initiation (returns peer handle `>= 0` or `-1`), graceful disconnect (`FIN`), and host teardown. |
| **`w [Net]`** | `net_send(host_handle, peer_handle, channel, reliable, payload) -> Bool`, `net_broadcast(host_handle, channel, reliable, payload)`, `net_poll(host_handle, timeout_ms) -> NetEvent` | Reliable (ACK + retry + dedup) or unreliable per-channel messaging, server/host broadcast to all connected peers, and bounded-timeout event polling. |

### 4.2e Drop-in Native Extensions (`ext/<name>/`) & Pure Aware Modules (`lib/<name>/`)
Aware cleanly separates pure Aware drop-in libraries from native FFI extensions:

| Folder | Purpose | `extern fn` Allowed? | `bridge.lock`? | AI-Audit & Tooling |
| :--- | :--- | :---: | :---: | :--- |
| `std/` | Built-in standard library (`str`, `vec`, `rng`, `fs`) | No | No | Audited (unused helpers tree-shaken); `awarec api`, `awarec lsp` |
| `os_bridge/` | Built-in Zone 1 OS & hardware bridges (`io`, `fs`, `proc`, `sdl3`, `gfx3d`, `audio`, `net`) | Yes | Yes | Inward-only Zone 1; `awarec api`, `awarec lsp` |
| `lib/<name>/` | Pure Aware drop-in modules (`lib/<name>/<name>.aware` + helper `.aware` files) | **No** (Rule 4 `E0304`) | **No** | Fully audited under all 6 AI-Audit rules, no unaudited build note; `awarec api`, `awarec lsp`, `awarec rename` |
| `ext/<name>/` | Native C/Zig/Rust/C++ FFI mod folders (`<name>.aware`, `*.c`/`*.h`, `lib*.a`, `flags.txt`) | Yes (`<name>.aware` only) | Yes (`awarec lock`) | Prints unaudited native code note; `awarec api`, `awarec lsp` (never touched by `awarec rename`) |

#### Pure Aware Drop-in Modules (`lib/<name>/`)
```text
lib/
  physics/
    physics.aware   # Pure Aware module entry (imported as "lib/physics/physics.aware" -> physics::)
    aabb.aware      # Optional helper .aware files inside the same folder
```
- **Project-Root-Relative & Strictly Audited:** `import "lib/<name>/<name>.aware"` resolves relative to the project root (from both root and nested subdirectories), namespaces symbols as `<name>::`, and enforces all 6 AI-Audit rules including Rule 4 (`extern fn` is strictly rejected with `E0304`).
- **Zero Lock Overhead & Full Refactoring Support:** `lib/` files are never recorded in `bridge.lock`, emit no unaudited-code build note, and participate fully in `awarec api`, `awarec lsp`, and `awarec rename`.

#### Native FFI Extensions (`ext/<name>/`)
User-supplied native C/Zig/Rust/C++ extensions live in self-contained mod folders under `ext/<name>/`, kept strictly separate from built-in Zone 1 `os_bridge/` modules:

```text
ext/
  greeter/
    greeter.aware   # Aware-visible fn signatures with explicit r [...] w [...] + internal extern bindings
    greeter.c       # Auto-compiled with -I ext/greeter on Linux & Windows MinGW
    greeter.h       # Optional C header (use AwareString { const char *ptr; size_t len; } for String)
    libgreeter.a    # Optional prebuilt static library (lib*.a or *.lib), auto-linked if present
    flags.txt       # Optional extra compiler/linker flags (blank lines and # comments ignored)
```

- **Explicit Boundary & Audit Rules:** Only `ext/<name>/<name>.aware` may declare `extern fn` bindings outside `os_bridge/`; every `fn` inside `ext/<name>/<name>.aware` must declare explicit `r [...] w [...]` effects, and regular Aware code remains under all 6 AI-Audit rules. `os_bridge/` modules stay strictly isolated and cannot import `ext/`.
- **Auto-Compile & Link:** Importing `"ext/<name>/<name>.aware"` automatically compiles `ext/<name>/*.c` (with `-I ext/<name>`), links any `ext/<name>/lib*.a` or `*.lib`, applies `ext/<name>/flags.txt`, and prints `note: linking user extension ext/<name> (unaudited native code)`.
- **Locking & Tooling:** `awarec lock` records `ext/<name>/<name>.aware` SHA-256 hashes and `r`/`w` exports in `bridge.lock`. `awarec api` and `awarec lsp` expose its Aware-visible signatures (filtering raw internal `extern fn` bindings), while `awarec rename` never touches `ext/` files.

### 4.3 Core / `/game/` Zone
- **No Raw Externs:** `extern` declarations are strictly prohibited outside `/os_bridge/`.
- **Mandatory `r [...] w [...]` Contracts (Contextual Keywords):** Every function outside `/os_bridge/` must explicitly declare both `r [...]` (components/resources read) and `w [...]` (components/resources written). `r` and `w` are **contextual keywords**: they are parsed as contract clauses only in function signatures, `extern fn` signatures, and `import` ceilings, and remain ordinary identifiers everywhere else (`struct Rgb { r: Int, g: Int, b: Int }`, `col.r`, `rect.w`, `let r = 10`, `let w = 640`, and function parameters):
  ```aware
  fn integrate_motion(dt: Float) -> Void r [Position, Velocity] w [Position] {
      // May only read Position & Velocity, and may only mutate Position
  }
  ```
  Attempting to read an undeclared component, write to a read-only component, or omit either `r [...]` or `w [...]` on a core function is a **hard compile error**.

### 4.4 Swappable Test Bridges (`mock (...) { ... }`)
To test application logic deterministically without touching real files, windows, or hardware, test runs (`awarec test` or `--test`) allow scoped `mock` blocks that temporarily swap `bridge.lock`-approved `/os_bridge/` functions for local or imported Aware stub functions:

```aware
comp FakeFs {
    reads: Int,
}

fn stub_fs_read(path: String) -> String r [FakeFs] w [FakeFs] {
    FakeFs[0].reads += path.len();
    return "stubbed_payload";
}

fn load_config(path: String) -> String r [OsFs] w [] {
    return fs_read(path); // production code unchanged
}

fn main() -> Int r [FakeFs, OsFs] w [FakeFs] {
    FakeFs[0].reads = 0;
    mock (fs_read => stub_fs_read) {
        let data = load_config("config.ini");
        if (data != "stubbed_payload" || FakeFs[0].reads != 10) {
            return 1;
        }
    } // previous handler (NULL / outer mock) is deterministically restored here
    return 0;
}
```

- **Zero Production Overhead:** Normal builds (`awarec run` / `awarec build` without `--test`) reject `mock (...)` at compile time, keep `bridge.lock` unchanged, and emit direct C11 bridge calls with **zero** function-pointer indirection or dispatch checks.
- **Strict Audit & Signature Enforcement:**
  - `mock (...)` is only valid in test mode (`awarec test` / `--test`) and is forbidden inside `/os_bridge/` files and `parallel_for` loops.
  - Each target must be a `bridge.lock`-approved `/os_bridge/` function (core functions cannot be mocked) and each stub must be a declared Aware function (local or `module::stub_fn`) with the **exact** same parameter count, parameter passing modes (`value` / `in` / `inout`), resolved parameter types, and return type.
  - Rule 1, Rule 2, Rule 3, and Rule 4 stay fully enforced: stub functions count as reachable and propagate their `r`/`w` contracts into the enclosing test function while production functions keep their untouched `r`/`w` signatures.
- **Deterministic Unwinding:** Exiting a `mock` block normally or early via `return`, `break`, `continue`, or `try` `longjmp` deterministically restores the previous bridge handler (supporting nested `mock` blocks cleanly with zero heap allocations).

### 4.5 Deterministic Property-Based Testing (`forall (...) { ... }`) & Shrinking
In test mode (`awarec test` or `--test`), `forall` runs deterministic property-based tests over generated primitive inputs (`Int`, `Float`, `Bool`, `String`) using an embedded zero-heap `splitmix64` PRNG (zero OS entropy) and automatically shrinks failing counterexamples:

```aware
import "std/str.aware";

fn clamp_non_neg(x: Int) -> Int r [] w [] {
    if (x < 0) {
        return 0;
    }
    return x;
}

fn main() -> Int r [] w [] {
    forall (x: Int, y: Float, flag: Bool, s: String) runs = 200, seed = 42 {
        assert(clamp_non_neg(x) >= 0, "must be non-negative");
        let trimmed = str::str_trim(s);
        assert(str::str_eq(trimmed, str::str_trim(trimmed)), "trim idempotent");
        if (flag) {
            return (y - y) == 0.0;
        }
        return true;
    }
    return 0;
}
```

- **Header Options & Replay (`--seed=<u64>`):** Defaults to `runs = 100` and deterministic seed `123456789` (customizable per block via optional `runs = N` / `seed = S` clauses, overridden at the CLI via `awarec test --seed=<u64>` or `AWARE_PROP_SEED=<u64>` for exact replay). Generated `String` values use a deterministic printable ASCII alphabet (`0x20..=0x7E`) up to 64 bytes stored in a fixed stack buffer (zero heap allocations).
- **Pass/Fail & Shrinking:** A property body fails if it executes `return false;`, fails an `assert(cond[, msg])`, or triggers an unhandled `fail`/runtime fault (falling off the end or `return true;` passes). On failure, Aware deterministically shrinks the tuple toward the simplest counterexample (`Int` toward `0`, `Float` toward `0.0` with integer snapping, `Bool` `true -> false`, `String` toward `""` via chunk/character deletion and character simplification toward `'a'`/`'0'`/`' '`), prints the seed, run number, shrink count, reason, original inputs (with escaped quoted strings), shrunk inputs, and replay command to `stderr`, and exits non-zero.
- **Composes with `mock (...)`:** `forall` blocks may contain or sit inside `mock (...)` blocks so both pure invariants and mocked side-effecting components work together under full Rules 1–6 enforcement.
- **Zero Production Overhead:** Normal builds (`awarec run` / `awarec build` without `--test`) reject `forall (...)` at compile time and emit zero PRNG or shrinker code in generated C11.

---

## 5. Error Handling: Multi-Component Policy `try` Blocks

Aware forbids sweeping, unstructured exception handling. Faults are scoped explicitly to the affected component(s) with a mandatory built-in recovery policy:

```aware
try <policy> (CompA, CompB, ...) {
    ...
}
```

An optional trailing `catch { ... }` (or `catch (err) { ... }`) block may be appended only when custom recovery logic is strictly required.

### Built-in Policies
| Policy | Runtime Behavior |
| :--- | :--- |
| **`rollback`** | Snapshots every listed component's state before the `try` block and restores all snapshots atomically on failure, underflow, or bounds error, then continues cleanly. |
| **`clamp`** | Automatically clamps numeric (`Int`/`Float`) component writes to valid bounds (`>= 0`) and clamps SoA indices to valid capacity instead of failing on underflow/overflow. |
| **`skip`** | Aborts the remaining statements inside the `try` block on a missing file, parse fault, or out-of-bounds record and continues cleanly after the block. |
| **`halt`** | Prints a clear runtime error diagnostic to `stderr` and exits non-zero immediately on failure. |

### Examples
```aware
// Preferred: rely directly on the built-in policy (no catch block)
try clamp (Health) {
    Health[id].hp = Health[id].hp - damage;
}

try rollback (Health, Position) {
    Health[0].hp -= 20;
    Position[0].x += 5.0;
    if (Health[0].hp < 0) {
        fail "invalid move";
    }
}

try skip (Health) {
    let data: String = fs_read("optional_save.dat");
    if (data != "") {
        Health[0].hp = str_to_int(data);
    }
}
```

### Audit & Authoring Rules
1. **Strict Component Scoping:** Every component listed in `try <policy> (CompA, CompB, ...)` **must** be actively used inside the `try` block AND **must** be permitted by the enclosing function's `r [...]` / `w [...]` signature. Accessing any unlisted component or mutating outer variables/lists/structs inside `try` is a **hard compile error**.
2. **AI Authoring Rule — Omit `catch` by Default:** **ALWAYS omit `catch` blocks** and rely on the built-in policy (`rollback`, `clamp`, `skip`, or `halt`) unless custom recovery logic that cannot be expressed by a built-in policy is strictly required.
3. **AI Authoring Rule — Avoid `try rollback` Inside Loops:** **NEVER generate `try rollback (...)` inside `for` or `while` loops.** Snapshotting component tables on every iteration causes heavy memory copy overhead for large tables. Use `try clamp (...)` or `try skip (...)` inside loops instead (or hoist `try rollback` outside the loop). `awarec` emits a non-blocking compiler performance warning to `stderr` whenever `try rollback` appears inside a loop.
4. **Non-Empty Custom `catch`:** Whenever an optional `catch { ... }` block *is* provided, it must be non-empty and must mutate/recover at least one listed component or propagate failure via `fail`/`return`.

---

## 6. AI-Audit Rules (Hard Compile Errors)

Aware is engineered so that human and AI-generated code cannot silently accumulate rot, hidden side effects, or unhandled edge cases. All AI-Audit checks are **hard compile errors** (never suppressible warnings):

| Audit Rule | Condition That Triggers a Hard Compile Error |
| :--- | :--- |
| **1. Orphan Functions** | Any `fn` definition not statically reachable in the call graph starting from `main()`. |
| **2. Unread Variables & Dead-End Writes** | Any unread parameter, local variable, list, or struct field; or any write overwritten before being read or never read anywhere in the reachable program. |
| **3. Explicit `r`/`w` Contracts** | Any core function missing `r [...]` or `w [...]`, or directly/transitively reading/writing an undeclared component. |
| **4. Unapproved OS Bridge Calls** | Any `extern` declared outside `/os_bridge/`, any call to an `/os_bridge/` symbol not verified in `bridge.lock` or lacking required `r`/`w` permissions, or any outward import/call from `/os_bridge/`. |
| **5. Component-Scoped `try` Policy Purity** | Any statement inside `try <policy> (CompA, ...)` touching an unlisted component or mutating outer state; any listed component never used inside the `try` block or not allowed by the enclosing function's `r`/`w` signature; or any empty/no-op custom `catch` block. |
| **6. Missing `alive()` `else` Branches** | Any `if alive(x) { ... }` missing its mandatory `else { ... }` branch, or any access to a `lease comp` handle outside a live `if alive(x)` guard. |

### Non-Blocking Compiler Warnings
Stage 3 also runs a non-blocking warning pass (printing `warning: <file>:<line>:<col>: ...` to `stderr` without halting compilation):
- **Loop Rollback Performance Warning:** Triggered whenever `try rollback (...)` is nested inside a `for` or `while` loop, recommending `skip` or `clamp` for large component tables.

### Diagnostic Error Codes & Formatting
All Stage 1–3 compile errors are formatted in plain text (zero ANSI escape codes) with a stable error code, `file:line:col` location, offending source line with `^^^` caret underline, and targeted `= help:` hints when a concrete fix applies:
- `E0101` (lexer), `E0201` (parser), `E0301` (Rule 1: orphan function), `E0302` (Rule 2: unread/dead write), `E0303` (Rule 3: `r`/`w` contract & import ceiling), `E0304` (Rule 4: OS bridge, `bridge.lock`, and test-mode gates), `E0305` (Rule 5: `try` policy purity), `E0306` (Rule 6: mandatory `if alive(...)` guard), `E0307` (type safety, imports, `mock` signatures, `parallel_for`, `forall`).
- Machine-readable diagnostics: run `awarec check --json [file.aware]` for JSON output on `stdout`, or connect an editor to `awarec lsp` over stdio (e.g., in Neovim `init.lua`):
  ```lua
  vim.api.nvim_create_autocmd("FileType", {
    pattern = "aware",
    callback = function()
      vim.lsp.start({ name = "awarec", cmd = { "awarec", "lsp" }, root_dir = vim.fs.root(0, { "bridge.lock" }) })
    end,
  })
  ```

---

## 7. Core Grammar Summary

```ebnf
program        := item* EOF ;
item           := import_decl | const_decl | comp_decl | lease_decl | struct_decl | enum_decl | extern_fn_decl | fn_decl ;

import_decl    := "import" STRING contract* ";" ;
const_decl     := "const" IDENT ":" ( "Int" | "Float" | "Bool" | "String" ) "=" literal_expr ";" ;
comp_decl      := "comp" IDENT "{" field_list? "}" ;
lease_decl     := "lease" "comp" IDENT "{" field_list? "}" ;
struct_decl    := "struct" IDENT "{" field_list? "}" ;
enum_decl      := "enum" IDENT "{" variant_list? "}" ;
field_list     := field ( "," field )* ","? ;
field          := IDENT ":" type ;
variant_list   := variant ( "," variant )* ","? ;
variant        := IDENT ( "(" type ")" )? ;

extern_fn_decl := "extern" STRING? "fn" IDENT "(" param_list? ")" fn_sig_tail ";"? ;
fn_decl        := "fn" IDENT "(" param_list? ")" fn_sig_tail block ;
fn_sig_tail    := ( "->" type )? contract* ( "->" type )? ;
contract       := ( "r" | "w" ) "[" ident_list? "]" ;

param_list     := param ( "," param )* ","? ;
param          := ( "in" | "inout" )? IDENT ":" type ;
ident_list     := IDENT ( "," IDENT )* ","? ;

type           := "Int" | "Float" | "Bool" | "String" | "Str" "<" ( INT | qualified_ident ) ">" | "Void" | "List" "<" type ">" | "[" type ( ";" ( INT | qualified_ident ) )? "]" | qualified_ident ;
qualified_ident := IDENT ( "::" IDENT )? ;

block          := "{" stmt* "}" ;
stmt           := let_stmt
                | if_alive_stmt
                | if_stmt
                | while_stmt
                | for_stmt
                | parallel_for_stmt
                | break_stmt
                | continue_stmt
                | match_stmt
                | brief_stmt
                | loan_stmt
                | mock_stmt
                | forall_stmt
                | try_stmt
                | return_stmt
                | fail_stmt
                | assign_or_expr_stmt ;

let_stmt       := "let" "mut"? IDENT ( ":" type )? "=" expr ";" ;
if_alive_stmt  := "if" "alive" "(" expr ")" block "else" block ;
if_stmt        := "if" expr block ( "else" ( if_alive_stmt | if_stmt | block ) )? ;
while_stmt     := "while" expr block ;
for_stmt       := "for" IDENT "in" expr ".." expr block ;
parallel_for_stmt := "parallel_for" IDENT "in" expr ".." expr block ;
break_stmt     := "break" ";" ;
continue_stmt  := "continue" ";" ;
match_stmt     := "match" expr "{" match_arm* "}" ;
match_arm      := IDENT ( "::" IDENT )? ( "::" | "." ) IDENT ( "(" IDENT ")" )? "=>" block ","? ;
brief_stmt     := "brief" block ;
loan_stmt      := "loan" block ;
mock_binding   := IDENT "=>" qualified_ident ;
mock_stmt      := "mock" "(" mock_binding ( "," mock_binding )* ","? ")" block ;
forall_param   := IDENT ":" type ;
forall_opt     := ( "runs" | "seed" ) "=" INT ;
forall_stmt    := "forall" "(" forall_param ( "," forall_param )* ","? ")" ( forall_opt ( ","? forall_opt )* )? block ;
try_policy     := "rollback" | "clamp" | "skip" | "halt" ;
try_stmt       := "try" try_policy "(" ident_list ")" block ( "catch" ( "(" IDENT ")" )? block )? ;
return_stmt    := "return" expr? ";" ;
fail_stmt      := "fail" expr? ";" ;
cast_expr      := unary_expr ( "as" ( "Int" | "Float" ) )* ;
```
