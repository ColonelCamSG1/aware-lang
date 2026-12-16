# Aware Programming Language Specification

Aware is a statically typed, data-oriented, AI-auditable programming language designed for deterministic games and real-time simulations on Linux and Windows (`x86_64`). Every source construct enforces explicit memory layout, strict OS-boundary isolation, policy-driven component fault handling, and zero-dead-code guarantees at compile time.

---

## 1. Toolchain & Compilation Model

- **Source File Extension:** `.aware`
- **Compiler:** `awarec` (implemented in Rust)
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
| `String` | `AwareString` (`const char*` + `size_t`) | Immutable UTF-8 length-prefixed string |
| `Void` | `void` | Absence of return value (default if omitted) |
| `List<T>` | `AwareList_<T>` | Type-safe, bounds-checked dynamic array |

User-defined `comp`, `lease comp`, `struct`, and `enum` names are valid type identifiers.

---

## 3. Data & Memory Model

Aware rejects arbitrary heap-allocated object graphs in favor of two explicit, cache-friendly memory structures.

### 3.1 `comp` Declarations (Packed SoA Arrays)
Standard components store dense entity data in packed Structure-of-Arrays (SoA) tables for linear iteration and predictable cache locality. The keyword is strictly `comp`.

```aware
comp Position {
    x: Float,
    y: Float,
    z: Float,
}
```

In C codegen, each field lowers to its own contiguous array (e.g., `aware_soa_Position.f_x[]`, `aware_soa_Position.f_y[]`, `aware_soa_Position.f_z[]`) alongside dense count/capacity metadata.

### 3.2 `lease comp` Declarations (Timing-Wheel Buckets)
Ephemeral entities (projectiles, particles, temporary buffs, network sessions) are declared as `lease comp`. Instances live in fixed-overhead **timing-wheel buckets** with bounded lifetimes and automatic expiration.

```aware
lease comp Projectile {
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
└── game/                # Zone 2: Deterministic game logic (strict r/w contracts)
```

### 4.1 `/os_bridge/` Zone
- **Manifest-Locked (`bridge.lock`):** Every file and exported symbol in `/os_bridge/` must match the entries, `r=[...] w=[...]` permissions, and SHA-256 hashes locked in `bridge.lock` (regenerated via `awarec lock`). Unlisted or modified bridge symbols fail compilation immediately.
- **Raw C/OS `extern`s Allowed:** Only files inside `/os_bridge/` may declare `extern fn` bindings to OS or C runtime helpers:
  ```aware
  extern fn aware_rt_log(tag: String, code: Int) -> Int;
  ```
- **Inward-Only Call & Import Direction:** Core files outside `/os_bridge/` may import and call approved functions exported from `/os_bridge/`. Files inside `/os_bridge/` **must never** import or call anything outside `/os_bridge/`.

### 4.2 Core / `/game/` Zone
- **No Raw Externs:** `extern` declarations are strictly prohibited outside `/os_bridge/`.
- **Mandatory `r [...] w [...]` Contracts:** Every function outside `/os_bridge/` must explicitly declare both `r [...]` (components/resources read) and `w [...]` (components/resources written). The keywords are strictly `r` and `w`:
  ```aware
  fn integrate_motion(dt: Float) -> Void r [Position, Velocity] w [Position] {
      // May only read Position & Velocity, and may only mutate Position
  }
  ```
  Attempting to read an undeclared component, write to a read-only component, or omit either `r [...]` or `w [...]` on a core function is a **hard compile error**.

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
3. **Non-Empty Custom `catch`:** Whenever an optional `catch { ... }` block *is* provided, it must be non-empty and must mutate/recover at least one listed component or propagate failure via `fail`/`return`.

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

---

## 7. Core Grammar Summary

```ebnf
program        := item* EOF ;
item           := import_decl | comp_decl | lease_decl | struct_decl | enum_decl | extern_fn_decl | fn_decl ;

import_decl    := "import" STRING ";" ;
comp_decl      := "comp" IDENT "{" field_list? "}" ;
lease_decl     := "lease" "comp" IDENT "{" field_list? "}" ;
struct_decl    := "struct" IDENT "{" field_list? "}" ;
enum_decl      := "enum" IDENT "{" variant_list? "}" ;
field_list     := field ( "," field )* ","? ;
field          := IDENT ":" type ;
variant_list   := variant ( "," variant )* ","? ;
variant        := IDENT ( "(" type ")" )? ;

extern_fn_decl := "extern" "fn" IDENT "(" param_list? ")" ( "->" type )? ";"? ;
fn_decl        := "fn" IDENT "(" param_list? ")" fn_sig_tail block ;
fn_sig_tail    := ( "->" type )? contract* ( "->" type )? ;
contract       := ( "r" | "w" ) "[" ident_list? "]" ;

param_list     := param ( "," param )* ","? ;
param          := IDENT ":" type ;
ident_list     := IDENT ( "," IDENT )* ","? ;

type           := "Int" | "Float" | "Bool" | "String" | "Void" | "List" "<" type ">" | IDENT ;

block          := "{" stmt* "}" ;
stmt           := let_stmt
                | if_alive_stmt
                | if_stmt
                | while_stmt
                | match_stmt
                | try_stmt
                | return_stmt
                | fail_stmt
                | assign_or_expr_stmt ;

let_stmt       := "let" "mut"? IDENT ( ":" type )? "=" expr ";" ;
if_alive_stmt  := "if" "alive" "(" expr ")" block "else" block ;
if_stmt        := "if" expr block ( "else" ( if_alive_stmt | if_stmt | block ) )? ;
while_stmt     := "while" expr block ;
match_stmt     := "match" expr "{" match_arm* "}" ;
match_arm      := IDENT "." IDENT ( "(" IDENT ")" )? "=>" block ","? ;
try_policy     := "rollback" | "clamp" | "skip" | "halt" ;
try_stmt       := "try" try_policy "(" ident_list ")" block ( "catch" ( "(" IDENT ")" )? block )? ;
return_stmt    := "return" expr? ";" ;
fail_stmt      := "fail" expr? ";" ;
```
