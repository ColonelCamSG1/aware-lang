use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_test_swappable_bridges_mock_and_zero_prod_overhead() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_test_mock_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    let lock_before = fs::read_to_string(dir.join("bridge.lock")).unwrap();

    // 1. Test program using `mock (...)` to swap `fs_read` and `fs_exists` for in-memory stubs
    let test_file = dir.join("test_app.aware");
    fs::write(
        &test_file,
        r#"
            import "os_bridge/fs.aware";
            import "os_bridge/io.aware";

            comp StubLog {
                count: Int,
            }

            fn fake_fs_read(path: String) -> String r [StubLog] w [StubLog] {
                StubLog[0].count = StubLog[0].count + path.len();
                return "IN_MEMORY_CONFIG=99";
            }

            fn fake_fs_exists(path: String) -> Bool r [StubLog] w [StubLog] {
                StubLog[0].count = StubLog[0].count + path.len();
                return true;
            }

            fn load_setting(path: String) -> String r [OsFs] w [] {
                if (fs_exists(path)) {
                    return fs_read(path);
                }
                return "MISSING";
            }

            fn main() -> Int r [StubLog, OsFs] w [StubLog, OsConsole] {
                StubLog[0].count = 0;
                mock (fs_read => fake_fs_read, fs_exists => fake_fs_exists) {
                    let val = load_setting("app.cfg");
                    os_println(val);
                    if (val != "IN_MEMORY_CONFIG=99") {
                        return 1;
                    }
                }
                // Outside mock: missing file falls back to real fs_exists -> 0 -> "MISSING"
                let real_res = load_setting("/aware_nonexistent_path_xyz");
                if (real_res != "MISSING") {
                    return 2;
                }
                os_log("stub_bytes", StubLog[0].count);
                return 0;
            }
        "#,
    )
    .unwrap();

    // `awarec test test_app.aware` compiles in test mode, executes, and exits 0
    let test_run = Command::new(bin)
        .args(["test", "test_app.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to execute `awarec test`");
    assert!(
        test_run.status.success(),
        "`awarec test test_app.aware` failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&test_run.stdout),
        String::from_utf8_lossy(&test_run.stderr)
    );
    let stdout = String::from_utf8_lossy(&test_run.stdout);
    assert!(
        stdout.lines().any(|l| l == "IN_MEMORY_CONFIG=99")
            && stdout.contains("[aware] stub_bytes: 14"),
        "expected stubbed output and 14 stub bytes, got:\n{stdout}"
    );

    // 2. Running the same file via `awarec run` (non-test build) must reject `mock (...)`
    let prod_reject = Command::new(bin)
        .args(["run", "test_app.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to execute `awarec run` on mock file");
    assert!(
        !prod_reject.status.success(),
        "non-test `awarec run` must reject `mock (...)`"
    );
    let reject_stderr = String::from_utf8_lossy(&prod_reject.stderr);
    assert!(
        reject_stderr.contains("awarec test") && reject_stderr.contains("--test"),
        "expected actionable test-mode error on stderr, got:\n{reject_stderr}"
    );

    // 3. Signature mismatch rejected at compile time under `awarec test`
    let bad_sig_file = dir.join("bad_sig.aware");
    fs::write(
        &bad_sig_file,
        r#"
            import "os_bridge/fs.aware";

            fn wrong_stub(path: String) -> Int r [] w [] {
                return path.len();
            }

            fn main() -> Int r [OsFs] w [] {
                mock (fs_read => wrong_stub) {
                    let s = fs_read("cfg");
                    return s.len();
                }
            }
        "#,
    )
    .unwrap();
    let bad_sig_run = Command::new(bin)
        .args(["test", "bad_sig.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to execute `awarec test bad_sig.aware`");
    assert!(
        !bad_sig_run.status.success(),
        "signature mismatch must fail `awarec test`"
    );
    let bad_sig_stderr = String::from_utf8_lossy(&bad_sig_run.stderr);
    assert!(
        bad_sig_stderr.contains("mock signature mismatch")
            && bad_sig_stderr.contains("bridge returns 'String', stub returns 'Int'"),
        "expected signature mismatch error, got:\n{bad_sig_stderr}"
    );

    // 4. Normal production build emits direct C11 bridge calls with zero mock indirection
    let prod_file = dir.join("prod.aware");
    fs::write(
        &prod_file,
        r#"
            import "os_bridge/fs.aware";

            fn main() -> Int r [OsFs] w [] {
                if (fs_exists("/aware_nonexistent_path_xyz")) {
                    return 1;
                }
                return 0;
            }
        "#,
    )
    .unwrap();
    let prod_build = Command::new(bin)
        .args(["build", "--emit-c", "prod.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to execute `awarec build --emit-c prod.aware`");
    assert!(
        prod_build.status.success(),
        "`awarec build --emit-c prod.aware` failed:\nstderr: {}",
        String::from_utf8_lossy(&prod_build.stderr)
    );
    let prod_c = fs::read_to_string(dir.join("prod.c")).expect("expected prod.c");
    assert!(
        prod_c.contains("aware_fn_fs_exists(")
            && !prod_c.contains("aware_mock_")
            && !prod_c.contains("AwareMockFn_"),
        "production build must emit direct C11 bridge calls with zero mock overhead"
    );

    // bridge.lock remains completely unchanged
    let lock_after = fs::read_to_string(dir.join("bridge.lock")).unwrap();
    assert_eq!(lock_before, lock_after);

    let _ = fs::remove_dir_all(&dir);
}
