use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_v0420_line_directives_and_runtime_trap_messages() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_v0420_debug_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    // 0. Verify version matches Cargo.toml (0.44.0)
    let ver_out = Command::new(bin)
        .arg("--version")
        .output()
        .expect("failed to run awarec --version");
    assert!(ver_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ver_out.stdout),
        format!("awarec {}\n", env!("CARGO_PKG_VERSION"))
    );

    // 1. Multi-file project: verify `#line <line> "<file>"` directives in emitted C11
    let sub_dir = dir.join("mods");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::write(
        sub_dir.join("helper.aware"),
        "fn double_it(x: Int) -> Int r [] w [] {\n    let doubled = x * 2;\n    return doubled;\n}\n",
    )
    .unwrap();
    fs::write(
        dir.join("line_test.aware"),
        "import \"mods/helper.aware\";\n\nfn main() -> Int r [] w [OsConsole] {\n    let v = helper::double_it(21);\n    os_log(\"val\", v);\n    return 0;\n}\n",
    )
    .unwrap();

    let emit_out = Command::new(bin)
        .args(["build", "line_test.aware", "--emit-c"])
        .current_dir(&dir)
        .output()
        .expect("failed to build line_test.aware with --emit-c");
    assert!(
        emit_out.status.success(),
        "build --emit-c failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&emit_out.stdout),
        String::from_utf8_lossy(&emit_out.stderr)
    );
    let c_src = fs::read_to_string(dir.join("line_test.c")).expect("expected line_test.c");
    assert!(
        c_src.contains("#line 1 \"mods/helper.aware\"")
            && c_src.contains("#line 2 \"mods/helper.aware\"")
            && c_src.contains("#line 3 \"line_test.aware\"")
            && c_src.contains("#line 4 \"line_test.aware\"")
            && c_src.contains("#line 5 \"line_test.aware\""),
        "expected normalized #line directives for both main and imported module in emitted C11:\n{}",
        c_src
            .lines()
            .filter(|l| l.starts_with("#line "))
            .collect::<Vec<_>>()
            .join("\n")
    );
    // Ensure emitted `#line` directives never contain Windows backslashes
    for line in c_src.lines().filter(|l| l.starts_with("#line ")) {
        assert!(
            !line.contains('\\'),
            "expected normalized forward slashes in #line directive, found: {line}"
        );
    }

    // 2. Runtime guard: fixed array index out-of-bounds prints `.aware` file, line, and bounds reason
    fs::write(
        dir.join("trap_array.aware"),
        "fn main() -> Int r [] w [] {\n    let arr: [Int; 3] = [10, 20, 30];\n    let idx = 5;\n    let bad = arr[idx];\n    return bad;\n}\n",
    )
    .unwrap();
    let arr_out = Command::new(bin)
        .args(["run", "trap_array.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run trap_array.aware");
    assert!(!arr_out.status.success(), "expected non-zero exit on array OOB");
    let arr_err = String::from_utf8_lossy(&arr_out.stderr);
    assert!(
        arr_err.contains("array index out of bounds at trap_array.aware:4")
            && arr_err.contains("index=5, len=3"),
        "unexpected array OOB trap message:\n{arr_err}"
    );

    // 3. Runtime guard: List<T>.get out-of-bounds prints `.aware` file, line, and List<Int>.get guard
    fs::write(
        dir.join("trap_list.aware"),
        "fn main() -> Int r [] w [] {\n    let mut xs: List<Int> = List.new();\n    xs.push(42);\n    let bad = xs.get(9);\n    return bad;\n}\n",
    )
    .unwrap();
    let list_out = Command::new(bin)
        .args(["run", "trap_list.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run trap_list.aware");
    assert!(!list_out.status.success(), "expected non-zero exit on List OOB");
    let list_err = String::from_utf8_lossy(&list_out.stderr);
    assert!(
        list_err.contains("List<Int>.get index out of bounds")
            && list_err.contains("trap_list.aware:4")
            && list_err.contains("index=9, len=1"),
        "unexpected List OOB trap message:\n{list_err}"
    );

    // 4. Runtime guard: `assert(false, ...)` prints `.aware` file, line, and assert trap reason
    fs::write(
        dir.join("trap_assert.aware"),
        "fn main() -> Int r [] w [] {\n    let hp = -1;\n    assert(hp >= 0, \"hp must be non-negative\");\n    return hp;\n}\n",
    )
    .unwrap();
    let assert_out = Command::new(bin)
        .args(["run", "trap_assert.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run trap_assert.aware");
    assert!(!assert_out.status.success(), "expected non-zero exit on assert trap");
    let assert_err = String::from_utf8_lossy(&assert_out.stderr);
    assert!(
        assert_err.contains("aware runtime trap [assert] at trap_assert.aware:3")
            && assert_err.contains("hp must be non-negative"),
        "unexpected assert trap message:\n{assert_err}"
    );

    // 5. Runtime guard: unhandled `fail "..."` prints `.aware` file, line, and reason via `#line`
    fs::write(
        dir.join("trap_fail.aware"),
        "fn main() -> Int r [] w [] {\n    fail \"unexpected state\";\n}\n",
    )
    .unwrap();
    let fail_out = Command::new(bin)
        .args(["run", "trap_fail.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run trap_fail.aware");
    assert!(!fail_out.status.success(), "expected non-zero exit on fail");
    let fail_err = String::from_utf8_lossy(&fail_out.stderr);
    assert!(
        fail_err.contains("aware fatal fail at trap_fail.aware:2")
            && fail_err.contains("unexpected state"),
        "unexpected fail trap message:\n{fail_err}"
    );

    let _ = fs::remove_dir_all(&dir);
}
