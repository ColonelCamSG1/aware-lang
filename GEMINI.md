# Aware Programming Language Specification

Aware is a statically typed, data-oriented, AI-auditable programming language designed for deterministic games and real-time simulations on Linux. Every source construct enforces explicit memory layout, strict OS-boundary isolation, component-scoped fault handling, and zero-dead-code guarantees at compile time.

---

## 1. Toolchain & Compilation Model

- **Source File Extension:** `.aware`
- **Compiler:** `awarec` (implemented in Rust)
- **Target Platform:** `x86_64` Linux (`x86_64-unknown-linux-gnu`)
- **Backend Strategy:** C code generation (emitting deterministic C11) compiled and linked into a native ELF binary via `gcc` or `clang`.

### Compiler Pipeline
1. **Stage 1 — Lexer (`src/lexer.rs`):** Scans `.aware` source files into a stream of span-annotated tokens.
2. **Stage 2 — Parser (`src/parser.rs`):** Builds a typed Abstract Syntax Tree (AST) for components, leases, functions, externs, contracts, `if alive(...)` guards, and component-scoped `try`/`catch` blocks.
3. **Stage 3 — Semantic & AI-Audit Pass:** Enforces type safety, two-zone bridge isolation, `bridge.lock` verification, `reads`/`writes` contract compliance, component-scoped `try` purity, and all AI-Audit hard compile rules.
4. **Stage 4 — C Codegen & Native Build:** Emits packed SoA C structs, timing-wheel lease buckets, and invokes `gcc`/`clang` to build the `x86_64` Linux executable.

---

## 2. Type System

### Basic Built-in Types
| Aware Type | C11 Mapping (`x86_64` Linux) | Description |
| :--- | :--- | :--- |
| `Int` | `int64_t` | 64-bit signed integer |
| `Float` | `double` | 64-bit IEEE-754 floating-point number |
| `Bool` | `bool` | Boolean (`true` / `false`) |
| `String` | `AwareString` (`const char*` + `size_t`) | Immutable UTF-8 length-prefixed string |
| `Void` | `void` | Absence of return value (default if omitted) |

User-defined `component` and `lease component` names are valid type identifiers when referencing component handles or entity indices.

---

## 3. Data & Memory Model

Aware rejects arbitrary heap-allocated object graphs in favor of two explicit, cache-friendly memory structures.

### 3.1 `component` Declarations (Packed SoA Arrays)
Standard components store dense entity data in packed Structure-of-Arrays (SoA) tables for linear iteration and predictable cache locality.

```aware
component Position {
    x: Float,
    y: Float,
    z: Float,
}
```

In C codegen, each field lowers to its own contiguous array (e.g., `Position_x[]`, `Position_y[]`, `Position_z[]`) alongside dense count/capacity metadata.

### 3.2 `lease component` Declarations (Timing-Wheel Buckets)
Ephemeral entities (projectiles, particles, temporary buffs, network sessions) are declared as `lease component`s. Instances live in fixed-overhead **timing-wheel buckets** with bounded lifetimes and automatic expiration.

```aware
lease component Projectile {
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

Omitting the `else` branch or accessing a lease handle outside an `if alive(...)` live branch is a **hard compile error**.

---

## 4. Two-Zone OS Bridge Architecture

Aware enforces a strict physical and semantic boundary between untrusted/platform-specific OS bindings and deterministic application logic:

```text
project/
├── bridge.lock          # Cryptographic manifest pinning approved OS bridge symbols & hashes
├── os_bridge/           # Zone 1: OS & C FFI layer (raw externs allowed, inward-only)
└── game/                # Zone 2: Deterministic game logic (strict reads/writes contracts)
```

### 4.1 `/os_bridge/` Zone
- **Manifest-Locked (`bridge.lock`):** Every file and exported symbol in `/os_bridge/` must match the entries, ABI signatures, and hashes locked in `bridge.lock`. Unlisted or modified bridge symbols fail compilation immediately.
- **Raw C/Linux `extern`s Allowed:** Only files inside `/os_bridge/` may declare `extern fn` bindings to Linux syscalls, libc, or native C libraries (e.g., SDL, Vulkan, epoll):
  ```aware
  extern fn write_stdout(msg: String, len: Int) -> Int;
  extern fn monotonic_time_ns() -> Int;
  ```
- **Inward-Only Call Direction:** Code in `/game/` may call approved functions exported from `/os_bridge/`, and `/os_bridge/` may call raw C/Linux `extern`s. `/os_bridge/` **must never** call into `/game/` (no callbacks or re-entrant game invocations).

### 4.2 `/game/` Zone
- **No Raw Externs:** `extern` declarations are strictly prohibited inside `/game/`.
- **Mandatory `reads [...]` / `writes [...]` Contracts:** Every function in `/game/` must explicitly declare the components it reads and the components it writes:
  ```aware
  fn integrate_motion(dt: Float) -> Void reads [Position, Velocity] writes [Position] {
      // May only read Position & Velocity, and may only mutate Position
  }
  ```
  Attempting to read an undeclared component, write to a read-only component, or omit contracts on a `/game/` function is a **hard compile error**.

---

## 5. Error Handling: Component-Scoped `try` / `catch`

Aware forbids sweeping, unstructured exception handling. Recoverable faults must be isolated to a single named component using a component-scoped `try (Component)` block:

```aware
try (Health) {
    Health.hp = Health.hp - damage;
    if Health.hp < 0 {
        fail "health underflow";
    }
} catch {
    Health.hp = 0;
}
```

### Rules
1. **Single-Component Purity:** Every line inside `try (Component) { ... }` must pertain **strictly** to the named `Component` (and local temporaries derived solely for operating on it). Reading, writing, or invoking side effects on any other component inside `try (Component)` is a **hard compile error**.
2. **Mandatory Recovery or Fail in `catch`:** Every `try (Component)` block must have a non-empty `catch { ... }` (or `catch (err) { ... }`) block that either explicitly restores/recovers the named component to a valid invariant state or terminates/propagates failure via `fail` or `return`. Empty or no-op `catch` blocks are **hard compile errors**.

---

## 6. AI-Audit Rules (Hard Compile Errors)

Aware is engineered so that human and AI-generated code cannot silently accumulate rot, hidden side effects, or unhandled edge cases. All AI-Audit checks are **hard compile errors** (never suppressible warnings):

| Audit Rule | Condition That Triggers a Hard Compile Error |
| :--- | :--- |
| **1. Orphan Functions** | Any `fn` definition not statically reachable in the call graph starting from `main()`. |
| **2. Unread Variables** | Any declared local variable or function parameter that is never read on any reachable path. |
| **3. Dead-End Writes** | Any write to a variable or component field that is overwritten before being read, or never read anywhere in the reachable program / OS output sink. |
| **4. Unapproved OS Bridge Calls** | Any `extern` declared outside `/os_bridge/`, any call to an `/os_bridge/` symbol not verified in `bridge.lock`, or any outward call from `/os_bridge/` into `/game/`. |
| **5. Mixed-Component `try` Blocks** | Any statement inside `try (C) { ... }` touching a component other than `C`, or any `catch` block missing explicit recovery or `fail`. |
| **6. Missing `alive()` `else` Branches** | Any `if alive(x) { ... }` missing its mandatory `else { ... }` branch, or any access to a `lease component` handle outside a live `if alive(x)` guard. |

---

## 7. Core Grammar Summary

```ebnf
program        := item* EOF ;
item           := component_decl | lease_decl | extern_fn_decl | fn_decl ;

component_decl := "component" IDENT "{" field_list? "}" ;
lease_decl     := "lease" "component" IDENT "{" field_list? "}" ;
field_list     := field ( "," field )* ","? ;
field          := IDENT ":" type ;

extern_fn_decl := "extern" "fn" IDENT "(" param_list? ")" ( "->" type )? ";"? ;
fn_decl        := "fn" IDENT "(" param_list? ")" fn_sig_tail block ;
fn_sig_tail    := ( "->" type )? contract* ( "->" type )? ;
contract       := ( "reads" | "writes" ) "[" ident_list? "]" ;

param_list     := param ( "," param )* ","? ;
param          := IDENT ":" type ;
ident_list     := IDENT ( "," IDENT )* ","? ;

type           := "Int" | "Float" | "Bool" | "String" | "Void" | IDENT ;

block          := "{" stmt* "}" ;
stmt           := let_stmt
                | if_alive_stmt
                | if_stmt
                | while_stmt
                | try_stmt
                | return_stmt
                | fail_stmt
                | assign_or_expr_stmt ;

let_stmt       := "let" "mut"? IDENT ( ":" type )? "=" expr ";" ;
if_alive_stmt  := "if" "alive" "(" expr ")" block "else" block ;
if_stmt        := "if" expr block ( "else" ( if_alive_stmt | if_stmt | block ) )? ;
while_stmt     := "while" expr block ;
try_stmt       := "try" "(" IDENT ")" block "catch" ( "(" IDENT ")" )? block ;
return_stmt    := "return" expr? ";" ;
fail_stmt      := "fail" expr? ";" ;
```
