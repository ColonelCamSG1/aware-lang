use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_v0443_string_len_field_diagnostic_and_lib_reachability() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_v0443_dx_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    // 1. `s.len` field access on `String` must be rejected by `awarec check --json`
    //    with a diagnostic pointing to `str::str_len()`.
    fs::write(
        dir.join("bad_str_len.aware"),
        r#"fn main() -> Int r [] w [] {
    let s = "hello";
    let n = s.len;
    return n;
}
"#,
    )
    .unwrap();
    let bad_str_out = Command::new(bin)
        .args(["check", "--json", "bad_str_len.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on s.len");
    assert!(
        !bad_str_out.status.success(),
        "s.len on String must fail Stage 3 check instead of slipping to Stage 4 codegen"
    );
    let bad_str_json = String::from_utf8_lossy(&bad_str_out.stdout);
    assert!(
        bad_str_json.contains("str::str_len()"),
        "expected diagnostic mentioning str::str_len(), got:\n{bad_str_json}"
    );

    // Explicit `str::str_len(s)` and `s.len()` both pass `awarec check --json` and run cleanly.
    fs::write(
        dir.join("good_str_len.aware"),
        r#"import "std/str.aware";

fn main() -> Int r [] w [] {
    let s = "hello";
    if (str::str_len(s) != 5 || s.len() != 5) {
        return 1;
    }
    return 0;
}
"#,
    )
    .unwrap();
    let good_str_chk = Command::new(bin)
        .args(["check", "--json", "good_str_len.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on str::str_len");
    assert!(
        good_str_chk.status.success() && String::from_utf8_lossy(&good_str_chk.stdout).trim() == "[]",
        "expected clean check for str::str_len(), got:\n{}",
        String::from_utf8_lossy(&good_str_chk.stdout)
    );
    let good_str_run = Command::new(bin)
        .args(["run", "good_str_len.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run good_str_len.aware");
    assert!(good_str_run.status.success());

    // 2. Minimal program importing `lib/reduce` and using just one helper passes E0301 & runs.
    fs::write(
        dir.join("min_reduce.aware"),
        r#"import "lib/reduce/reduce.aware";

fn main() -> Int r [] w [] {
    let r = reduce::new(4);
    return reduce::sum(r);
}
"#,
    )
    .unwrap();
    let min_reduce_chk = Command::new(bin)
        .args(["check", "--json", "min_reduce.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on min_reduce.aware");
    assert!(
        min_reduce_chk.status.success()
            && String::from_utf8_lossy(&min_reduce_chk.stdout).trim() == "[]",
        "minimal lib/reduce usage must not trip E0301:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&min_reduce_chk.stdout),
        String::from_utf8_lossy(&min_reduce_chk.stderr)
    );
    let min_reduce_run = Command::new(bin)
        .args(["run", "min_reduce.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run min_reduce.aware");
    assert!(
        min_reduce_run.status.success(),
        "min_reduce.aware failed to build/run:\nstderr: {}",
        String::from_utf8_lossy(&min_reduce_run.stderr)
    );

    // Minimal program importing `lib/pool` and using only `new` + `spawn` passes E0301 & runs.
    fs::write(
        dir.join("min_pool.aware"),
        r#"import "lib/pool/pool.aware";

fn main() -> Int r [] w [] {
    let mut p = pool::new(8);
    let sp = pool::spawn(p);
    if (!sp.ok || sp.dense_idx != 0) {
        return 1;
    }
    return 0;
}
"#,
    )
    .unwrap();
    let min_pool_chk = Command::new(bin)
        .args(["check", "--json", "min_pool.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on min_pool.aware");
    assert!(
        min_pool_chk.status.success()
            && String::from_utf8_lossy(&min_pool_chk.stdout).trim() == "[]",
        "minimal lib/pool usage must not trip E0301/E0302:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&min_pool_chk.stdout),
        String::from_utf8_lossy(&min_pool_chk.stderr)
    );
    let min_pool_run = Command::new(bin)
        .args(["run", "min_pool.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run min_pool.aware");
    assert!(min_pool_run.status.success());

    // 3. Unused user-defined functions (in main or in non-lib imported modules) MUST still trigger E0301.
    fs::write(
        dir.join("user_util.aware"),
        r#"fn used_util() -> Int r [] w [] {
    return 0;
}

fn unused_user_util() -> Int r [] w [] {
    return 99;
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("orphan_user.aware"),
        r#"import "lib/reduce/reduce.aware";
import "user_util.aware";

fn unused_main_helper() -> Int r [] w [] {
    return 42;
}

fn main() -> Int r [] w [] {
    let r = reduce::new(2);
    return reduce::sum(r) + user_util::used_util();
}
"#,
    )
    .unwrap();
    let orphan_chk = Command::new(bin)
        .args(["check", "--json", "orphan_user.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on orphan_user.aware");
    assert!(
        !orphan_chk.status.success(),
        "unused user functions must still trigger E0301"
    );
    let orphan_json = String::from_utf8_lossy(&orphan_chk.stdout);
    assert!(
        orphan_json.contains(r#""code":"E0301""#)
            && orphan_json.contains("unused_main_helper")
            && orphan_json.contains("unused_user_util"),
        "expected E0301 for both unused_main_helper and unused_user_util, got:\n{orphan_json}"
    );
    assert!(
        !orphan_json.contains("lib/reduce"),
        "E0301 must not flag unused functions in lib/reduce:\n{orphan_json}"
    );

    // 4. Rule 2 (`E0302`) respects `__` prefix on intentionally unused locals & params,
    //    while still flagging normal unread variables (suggesting `__name`, never `____name`).
    fs::write(
        dir.join("double_underscore_ok.aware"),
        r#"import "lib/reduce/reduce.aware";

fn helper(__ignored_param: Int, val: Int) -> Int r [] w [] {
    let __h_gen = val + 1;
    let mut r = reduce::new(2);
    let __ok = reduce::set(r, 0, val);
    return reduce::sum(r);
}

fn main() -> Int r [] w [] {
    let __unused_local = 123;
    return helper(99, 0);
}
"#,
    )
    .unwrap();
    let du_chk = Command::new(bin)
        .args(["check", "--json", "double_underscore_ok.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check double_underscore_ok.aware");
    assert!(
        du_chk.status.success() && String::from_utf8_lossy(&du_chk.stdout).trim() == "[]",
        "__-prefixed unused locals/params must pass E0302 cleanly:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&du_chk.stdout),
        String::from_utf8_lossy(&du_chk.stderr)
    );
    let du_run = Command::new(bin)
        .args(["run", "double_underscore_ok.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run double_underscore_ok.aware");
    assert!(du_run.status.success());

    fs::write(
        dir.join("unread_normal.aware"),
        r#"fn main() -> Int r [] w [] {
    let h_gen = 7;
    return 0;
}
"#,
    )
    .unwrap();
    let unread_chk = Command::new(bin)
        .args(["check", "--json", "unread_normal.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check unread_normal.aware");
    assert!(!unread_chk.status.success());
    let unread_json = String::from_utf8_lossy(&unread_chk.stdout);
    assert!(
        unread_json.contains(r#""code":"E0302""#)
            && unread_json.contains("__h_gen")
            && !unread_json.contains("____"),
        "expected E0302 suggesting __h_gen, got:\n{unread_json}"
    );

    let _ = fs::remove_dir_all(&dir);
}
