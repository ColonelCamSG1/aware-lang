use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_diagnostics_format_codes_carets_and_targeted_help_hints() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_diag_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    // 1. Lexer error (E0101): code, file:line:col, source line, caret, help, no ANSI
    let lex_file = dir.join("lex_err.aware");
    fs::write(
        &lex_file,
        "fn main() -> Int r [] w [] {\n    let s = \"unterminated;\n    return 0;\n}\n",
    )
    .unwrap();
    let lex_out = Command::new(bin)
        .args(["build", "lex_err.aware"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!lex_out.status.success());
    let lex_err = String::from_utf8_lossy(&lex_out.stderr);
    assert!(
        lex_err.contains("error[E0101]:")
            && lex_err.contains(" --> lex_err.aware:2:13")
            && lex_err.contains("2 |     let s = \"unterminated;")
            && lex_err.contains("  |             ^")
            && lex_err.contains(" = help: add a closing '\"'")
            && !lex_err.contains('\x1b'),
        "unexpected lexer diagnostic:\n{lex_err}"
    );

    // 2. Parser error (E0201): code, file:line:col, source line, caret, help
    let parse_file = dir.join("parse_err.aware");
    fs::write(
        &parse_file,
        "fn main() -> Int r [] w [] {\n    return 0\n}\n",
    )
    .unwrap();
    let parse_out = Command::new(bin)
        .args(["build", "parse_err.aware"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!parse_out.status.success());
    let parse_err = String::from_utf8_lossy(&parse_out.stderr);
    assert!(
        parse_err.contains("error[E0201]:")
            && parse_err.contains(" --> parse_err.aware:3:1")
            && parse_err.contains("3 | }")
            && parse_err.contains("  | ^")
            && parse_err.contains(" = help: add a trailing ';'"),
        "unexpected parser diagnostic:\n{parse_err}"
    );

    // 3. Insufficient import capability ceiling (E0303): suggests exact updated import ceiling
    let ceil_file = dir.join("ceil_err.aware");
    fs::write(
        &ceil_file,
        r#"import "std/fs.aware" r [OsFs] w [];

fn main() -> Int r [OsFs] w [OsFs] {
    if (fs::write_text("out.txt", "hi")) {
        return 0;
    }
    return 1;
}
"#,
    )
    .unwrap();
    let ceil_out = Command::new(bin)
        .args(["build", "ceil_err.aware"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!ceil_out.status.success());
    let ceil_err = String::from_utf8_lossy(&ceil_out.stderr);
    assert!(
        ceil_err.contains("error[E0303]:")
            && ceil_err.contains(" --> std/fs.aware:")
            && ceil_err.contains("fn write_text(")
            && ceil_err.contains("^^^")
            && ceil_err.contains(
                " = help: widen the import ceiling in 'ceil_err.aware' to: import \"std/fs.aware\" r [OsFs] w [OsFs];"
            ),
        "unexpected ceiling diagnostic:\n{ceil_err}"
    );

    // 4. `mock` and `forall` outside test mode (E0304): suggest `awarec test` / `--test`
    let nontest_file = dir.join("nontest_err.aware");
    fs::write(
        &nontest_file,
        r#"import "os_bridge/fs.aware";

fn fake_exists(path: String) -> Bool r [] w [] {
    return path.len() > 0;
}

fn main() -> Int r [OsFs] w [] {
    mock (fs_exists => fake_exists) {
        forall (x: Int) {
            return x == x && fs_exists("a");
        }
    }
    return 0;
}
"#,
    )
    .unwrap();
    let nontest_out = Command::new(bin)
        .args(["run", "nontest_err.aware"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!nontest_out.status.success());
    let nontest_err = String::from_utf8_lossy(&nontest_out.stderr);
    assert!(
        nontest_err.contains("error[E0304]: 'mock (...)'")
            && nontest_err.contains("error[E0304]: 'forall (...)'")
            && nontest_err.contains(" --> nontest_err.aware:8:5")
            && nontest_err.contains(" --> nontest_err.aware:9:9")
            && nontest_err.contains(" = help: re-run with 'awarec test nontest_err.aware' or pass '--test'"),
        "unexpected non-test diagnostic:\n{nontest_err}"
    );

    // 5. `mock` signature mismatch (E0307): displays expected vs. found signatures side by side
    let sig_file = dir.join("sig_err.aware");
    fs::write(
        &sig_file,
        r#"import "os_bridge/fs.aware";

fn bad_read(path: Int) -> Int r [] w [] {
    return path + 1;
}

fn main() -> Int r [OsFs] w [] {
    mock (fs_read => bad_read) {
        let s = fs_read("cfg");
        return s.len();
    }
}
"#,
    )
    .unwrap();
    let sig_out = Command::new(bin)
        .args(["test", "sig_err.aware"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!sig_out.status.success());
    let sig_err = String::from_utf8_lossy(&sig_out.stderr);
    assert!(
        sig_err.contains("error[E0307]: mock signature mismatch")
            && sig_err.contains(" --> sig_err.aware:8:11")
            && sig_err.contains("8 |     mock (fs_read => bad_read) {")
            && sig_err.contains("  |           ^^^^^^^^^^^^^^^^^^^")
            && sig_err.contains(" = help: expected: fn fs_read(path: String) -> String")
            && sig_err.contains("         found:    fn bad_read(path: Int) -> Int"),
        "unexpected mock signature diagnostic:\n{sig_err}"
    );

    // 6. Unread `forall` parameter (E0302): points straight to param name & `_name` suggestion
    let unread_file = dir.join("unread_forall.aware");
    fs::write(
        &unread_file,
        r#"fn main() -> Int r [] w [] {
    forall (x: Int, unused_y: Int) {
        return x == x;
    }
    return 0;
}
"#,
    )
    .unwrap();
    let unread_out = Command::new(bin)
        .args(["test", "unread_forall.aware"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!unread_out.status.success());
    let unread_err = String::from_utf8_lossy(&unread_out.stderr);
    assert!(
        unread_err.contains("error[E0302]: unread forall parameter 'unused_y' in function 'main'")
            && unread_err.contains(" --> unread_forall.aware:2:21")
            && unread_err.contains(" = help: use 'unused_y' inside the 'forall' body, or rename it to '__unused_y'"),
        "unexpected unread forall param diagnostic:\n{unread_err}"
    );

    // 7. Missing/unresolvable import path (E0307): notes project-root-relative std/ & os_bridge/
    let imp_file = dir.join("bad_imp.aware");
    fs::write(
        &imp_file,
        "import \"missing_mod.aware\";\nfn main() -> Int r [] w [] { return 0; }\n",
    )
    .unwrap();
    let imp_out = Command::new(bin)
        .args(["build", "bad_imp.aware"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!imp_out.status.success());
    let imp_err = String::from_utf8_lossy(&imp_out.stderr);
    assert!(
        imp_err.contains("error[E0307]: failed to load imported module 'missing_mod.aware'")
            && imp_err.contains(" --> bad_imp.aware:1:1")
            && imp_err.contains("std/str.aware")
            && imp_err.contains("os_bridge/fs.aware"),
        "unexpected missing import diagnostic:\n{imp_err}"
    );

    // 8. Tampered bridge file SHA-256 mismatch (E0304): suggests `awarec lock`
    let io_bridge = dir.join("os_bridge/io.aware");
    let orig_io = fs::read_to_string(&io_bridge).unwrap();
    fs::write(&io_bridge, format!("{orig_io}\n// tampered\n")).unwrap();
    let lock_out = Command::new(bin)
        .args(["build", "main.aware"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!lock_out.status.success());
    let lock_err = String::from_utf8_lossy(&lock_out.stderr);
    assert!(
        lock_err.contains("error[E0304]: SHA-256 mismatch against bridge.lock")
            && lock_err.contains(" --> os_bridge/io.aware")
            && lock_err.contains(" = help:")
            && lock_err.contains("awarec lock"),
        "unexpected bridge.lock diagnostic:\n{lock_err}"
    );

    let _ = fs::remove_dir_all(&dir);
}
