use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_test_auto_discovers_sorted_test_files_forwards_seed_and_falls_back_to_main() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_test_disc_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    // 1. Empty directory: bare `awarec test` prints clear error mentioning *_test.aware & main.aware
    let empty_dir = dir.join("empty");
    fs::create_dir_all(&empty_dir).unwrap();
    let empty_out = Command::new(bin)
        .arg("test")
        .current_dir(&empty_dir)
        .output()
        .expect("failed to execute bare awarec test in empty dir");
    assert!(!empty_out.status.success());
    let empty_err = String::from_utf8_lossy(&empty_out.stderr);
    assert!(
        empty_err.contains("*_test.aware") && empty_err.contains("./main.aware"),
        "expected clear missing test message, got:\n{empty_err}"
    );

    // 2. Scaffolded project with only main.aware (no *_test.aware): bare `awarec test` falls back to main.aware
    let proj_dir = dir.join("proj");
    let init_out = Command::new(bin)
        .args(["init", proj_dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    let fallback_out = Command::new(bin)
        .arg("test")
        .current_dir(&proj_dir)
        .output()
        .expect("failed to execute bare awarec test fallback");
    assert!(
        fallback_out.status.success(),
        "bare `awarec test` fallback to main.aware failed:\nstderr: {}",
        String::from_utf8_lossy(&fallback_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&fallback_out.stdout).contains("[aware] aware_ready_hp: 75"),
        "expected main.aware fallback output, got:\n{}",
        String::from_utf8_lossy(&fallback_out.stdout)
    );

    // 3. Add two *_test.aware files: bare `awarec test` discovers & runs them in sorted order
    fs::write(
        proj_dir.join("beta_test.aware"),
        r#"
            import "os_bridge/io.aware";
            fn main() -> Int r [] w [OsConsole] {
                os_println("ran_beta");
                return 0;
            }
        "#,
    )
    .unwrap();
    fs::write(
        proj_dir.join("alpha_test.aware"),
        r#"
            import "os_bridge/io.aware";
            fn main() -> Int r [] w [OsConsole] {
                os_println("ran_alpha");
                return 0;
            }
        "#,
    )
    .unwrap();

    let disc_out = Command::new(bin)
        .arg("test")
        .current_dir(&proj_dir)
        .output()
        .expect("failed to run bare awarec test discovery");
    assert!(
        disc_out.status.success(),
        "bare `awarec test` discovery failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&disc_out.stdout),
        String::from_utf8_lossy(&disc_out.stderr)
    );
    let disc_stdout = String::from_utf8_lossy(&disc_out.stdout);
    let alpha_pos = disc_stdout
        .find("running alpha_test.aware...")
        .expect("expected alpha_test.aware in output");
    let beta_pos = disc_stdout
        .find("running beta_test.aware...")
        .expect("expected beta_test.aware in output");
    assert!(
        alpha_pos < beta_pos,
        "expected sorted execution order (alpha before beta), got:\n{disc_stdout}"
    );
    assert!(
        disc_stdout.contains("ran_alpha")
            && disc_stdout.contains("ran_beta")
            && disc_stdout.contains("awarec test: 2 passed, 0 failed (2 file(s))")
            && !disc_stdout.contains("aware_ready_hp"),
        "unexpected discovery stdout:\n{disc_stdout}"
    );

    // 4. Add a failing property test and confirm `--seed=...` is forwarded across discovered files
    fs::write(
        proj_dir.join("gamma_test.aware"),
        r#"
            fn main() -> Int r [] w [] {
                forall (x: Int) runs = 200 {
                    return x < 50;
                }
                return 0;
            }
        "#,
    )
    .unwrap();

    let seed_out = Command::new(bin)
        .args(["test", "--seed=777123"])
        .current_dir(&proj_dir)
        .output()
        .expect("failed to run bare awarec test --seed=777123");
    assert!(
        !seed_out.status.success(),
        "expected non-zero exit when one discovered test file fails"
    );
    let seed_stdout = String::from_utf8_lossy(&seed_out.stdout);
    let seed_stderr = String::from_utf8_lossy(&seed_out.stderr);
    assert!(
        seed_stdout.contains("awarec test: 2 passed, 1 failed (3 file(s))")
            && seed_stderr.contains("seed=777123")
            && seed_stderr.contains("shrunk:   x = 50")
            && seed_stderr.contains("test gamma_test.aware ... FAILED"),
        "expected --seed=777123 forwarded to gamma_test.aware:\nstdout:\n{seed_stdout}\nstderr:\n{seed_stderr}"
    );

    // 5. Explicit `awarec test alpha_test.aware` runs only that file and exits 0
    let explicit_out = Command::new(bin)
        .args(["test", "alpha_test.aware"])
        .current_dir(&proj_dir)
        .output()
        .expect("failed to run explicit awarec test alpha_test.aware");
    assert!(explicit_out.status.success());
    let explicit_stdout = String::from_utf8_lossy(&explicit_out.stdout);
    assert!(
        explicit_stdout.contains("ran_alpha") && !explicit_stdout.contains("ran_beta"),
        "explicit `awarec test alpha_test.aware` should only run alpha_test.aware:\n{explicit_stdout}"
    );

    let _ = fs::remove_dir_all(&dir);
}
