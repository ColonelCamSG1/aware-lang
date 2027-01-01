use std::env;
use std::fs;
use std::process::{self, Command};

fn assert_compact_gemini_cheatsheet(dir: &std::path::Path) {
    let content = fs::read_to_string(dir.join("GEMINI.md"))
        .expect("expected GEMINI.md cheat sheet in initialized project");
    assert!(
        content.len() < 12_000,
        "expected compact GEMINI.md cheat sheet (< 12 KB), got {} bytes",
        content.len()
    );
    for needle in [
        "AI-Audit",
        "brief",
        "loan",
        "alive",
        "lib/<name>/",
        "lib/math/math.aware",
        "lib/config/config.aware",
        "lib/ui/ui.aware",
        "lib/log/log.aware",
        "lib/time/time.aware",
        "lib/str/str.aware",
        "lib/path/path.aware",
        "lib/json/json.aware",
        "lib/pool/pool.aware",
        "lib/arena/arena.aware",
        "lib/reduce/reduce.aware",
        "ext/<name>/",
        "awarec api",
        "awarec check --json",
        "awarec run",
        "awarec doctor",
    ] {
        assert!(
            content.contains(needle),
            "expected GEMINI.md cheat sheet to mention '{needle}'"
        );
    }
}

#[test]
fn cli_doctor_runs_cleanly_in_project_and_empty_dir() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let root = env::temp_dir().join(format!("awarec_doctor_e2e_{}", process::id()));
    let _ = fs::remove_dir_all(&root);
    let proj_dir = root.join("proj");
    let empty_dir = root.join("empty");
    fs::create_dir_all(&empty_dir).unwrap();

    // 1. Run doctor in empty directory (not an Aware project)
    let empty_out = Command::new(bin)
        .arg("doctor")
        .current_dir(&empty_dir)
        .output()
        .expect("failed to execute awarec doctor in empty dir");
    assert!(
        empty_out.status.success(),
        "awarec doctor failed in empty dir:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&empty_out.stdout),
        String::from_utf8_lossy(&empty_out.stderr)
    );
    let empty_stdout = String::from_utf8_lossy(&empty_out.stdout);
    assert!(
        empty_stdout.contains("awarec doctor (v0.43.0)")
            && empty_stdout.contains("[PASS] C compiler")
            && empty_stdout.contains("[PASS] SDL3")
            && empty_stdout.contains("[INFO] workspace"),
        "unexpected doctor output in empty dir:\n{empty_stdout}"
    );

    // 2. Initialize a project and run doctor inside it
    let init_out = Command::new(bin)
        .args(["init", proj_dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    let proj_out = Command::new(bin)
        .arg("doctor")
        .current_dir(&proj_dir)
        .output()
        .expect("failed to execute awarec doctor in project dir");
    assert!(
        proj_out.status.success(),
        "awarec doctor failed in project dir:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&proj_out.stdout),
        String::from_utf8_lossy(&proj_out.stderr)
    );
    let proj_stdout = String::from_utf8_lossy(&proj_out.stdout);
    assert!(
        proj_stdout.contains("[PASS] C compiler")
            && proj_stdout.contains("[PASS] SDL3")
            && proj_stdout.contains("[PASS] os_bridge/")
            && proj_stdout.contains("[PASS] bridge.lock")
            && proj_stdout.contains("SHA-256 verified"),
        "unexpected doctor output in project dir:\n{proj_stdout}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cli_init_templates_cli_app2d_game3d_pass_check_json_cleanly() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let root = env::temp_dir().join(format!("awarec_init_templates_e2e_{}", process::id()));
    let _ = fs::remove_dir_all(&root);

    // 1. --template cli
    let cli_dir = root.join("cli_proj");
    let init_cli = Command::new(bin)
        .args(["init", "--template", "cli", cli_dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init --template cli");
    assert!(
        init_cli.status.success(),
        "init --template cli failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&init_cli.stdout),
        String::from_utf8_lossy(&init_cli.stderr)
    );
    assert_compact_gemini_cheatsheet(&cli_dir);
    assert!(cli_dir.join("main.aware").is_file());
    assert!(cli_dir.join("main_test.aware").is_file());

    let check_cli = Command::new(bin)
        .args(["check", "--json"])
        .current_dir(&cli_dir)
        .output()
        .expect("failed to run awarec check --json on cli template");
    assert!(
        check_cli.status.success(),
        "check --json failed for cli template:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_cli.stdout),
        String::from_utf8_lossy(&check_cli.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&check_cli.stdout), "[]\n");

    let check_cli_test = Command::new(bin)
        .args(["check", "--json", "main_test.aware"])
        .current_dir(&cli_dir)
        .output()
        .expect("failed to run awarec check --json on cli main_test.aware");
    assert!(
        check_cli_test.status.success(),
        "check --json failed for cli main_test.aware:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_cli_test.stdout),
        String::from_utf8_lossy(&check_cli_test.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&check_cli_test.stdout), "[]\n");

    let run_cli = Command::new(bin)
        .arg("run")
        .current_dir(&cli_dir)
        .output()
        .expect("failed to run cli template");
    assert!(
        run_cli.status.success()
            && String::from_utf8_lossy(&run_cli.stdout).contains("[aware] 3d20_total:"),
        "cli template run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run_cli.stdout),
        String::from_utf8_lossy(&run_cli.stderr)
    );

    let test_cli = Command::new(bin)
        .arg("test")
        .current_dir(&cli_dir)
        .output()
        .expect("failed to run awarec test on cli template");
    assert!(
        test_cli.status.success()
            && String::from_utf8_lossy(&test_cli.stdout).contains("PASS: std/rng unit tests"),
        "cli template test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&test_cli.stdout),
        String::from_utf8_lossy(&test_cli.stderr)
    );

    // 2. --template app2d
    let app2d_dir = root.join("app2d_proj");
    let init_2d = Command::new(bin)
        .args(["init", app2d_dir.to_str().unwrap(), "--template=app2d"])
        .output()
        .expect("failed to run awarec init --template=app2d");
    assert!(
        init_2d.status.success(),
        "init --template=app2d failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&init_2d.stdout),
        String::from_utf8_lossy(&init_2d.stderr)
    );
    assert_compact_gemini_cheatsheet(&app2d_dir);

    let check_2d = Command::new(bin)
        .args(["check", "--json"])
        .current_dir(&app2d_dir)
        .output()
        .expect("failed to run awarec check --json on app2d template");
    assert!(
        check_2d.status.success(),
        "check --json failed for app2d template:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_2d.stdout),
        String::from_utf8_lossy(&check_2d.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&check_2d.stdout), "[]\n");

    // 3. --template game3d
    let game3d_dir = root.join("game3d_proj");
    let init_3d = Command::new(bin)
        .args(["init", "--template", "game3d", game3d_dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init --template game3d");
    assert!(
        init_3d.status.success(),
        "init --template game3d failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&init_3d.stdout),
        String::from_utf8_lossy(&init_3d.stderr)
    );
    assert_compact_gemini_cheatsheet(&game3d_dir);

    let check_3d = Command::new(bin)
        .args(["check", "--json"])
        .current_dir(&game3d_dir)
        .output()
        .expect("failed to run awarec check --json on game3d template");
    assert!(
        check_3d.status.success(),
        "check --json failed for game3d template:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_3d.stdout),
        String::from_utf8_lossy(&check_3d.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&check_3d.stdout), "[]\n");

    // 4. Reject unknown template cleanly
    let bad_tmpl = Command::new(bin)
        .args(["init", "--template", "invalid_tpl", root.join("bad").to_str().unwrap()])
        .output()
        .expect("failed to run awarec init with unknown template");
    assert!(!bad_tmpl.status.success());
    assert!(String::from_utf8_lossy(&bad_tmpl.stderr).contains("unknown template"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cli_check_json_and_plain_emit_actionable_hints_for_e0304_alive_and_loan() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_diag_hints_e2e_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    // 1. Intentional E0304 violation: calls `os_log` without `w [OsConsole]`
    let e0304_file = dir.join("missing_bridge_contract.aware");
    fs::write(
        &e0304_file,
        r#"comp Score {
    pts: Int,
}

fn main() -> Int r [Score] w [Score] {
    Score[0].pts = 10;
    os_log("score", Score[0].pts);
    return 0;
}
"#,
    )
    .unwrap();

    let json_out = Command::new(bin)
        .args(["check", "--json", "missing_bridge_contract.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on E0304 violation");
    assert!(!json_out.status.success(), "expected non-zero exit on E0304");
    let json_stdout = String::from_utf8_lossy(&json_out.stdout);
    assert!(
        json_stdout.contains(r#""code":"E0304""#)
            && json_stdout.contains(r#""hint":"#)
            && json_stdout.contains("w [OsConsole]")
            && json_stdout.contains("r [Score] w [Score, OsConsole]"),
        "expected E0304 JSON diagnostic with exact missing w [OsConsole] hint, got:\n{json_stdout}"
    );

    let plain_out = Command::new(bin)
        .args(["check", "missing_bridge_contract.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check on E0304 violation");
    assert!(!plain_out.status.success());
    let plain_stderr = String::from_utf8_lossy(&plain_out.stderr);
    assert!(
        plain_stderr.contains("error[E0304]:")
            && plain_stderr.contains(" = help:")
            && plain_stderr.contains("r [Score] w [Score, OsConsole]"),
        "expected plain E0304 diagnostic with exact w [OsConsole] help, got:\n{plain_stderr}"
    );

    // 2. Intentional unguarded lease handle read (E0306) -> hint shows `if alive(proj) { ... } else { ... }`
    let alive_file = dir.join("unguarded_handle.aware");
    fs::write(
        &alive_file,
        r#"lease comp Bullet {
    dmg: Int,
}

fn inspect(b: Bullet) -> Int r [Bullet] w [] {
    return b.dmg;
}

fn main() -> Int r [Bullet] w [Bullet] {
    let b = Bullet.spawn(5, 10);
    return inspect(b);
}
"#,
    )
    .unwrap();

    let alive_json = Command::new(bin)
        .args(["check", "--json", "unguarded_handle.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on unguarded handle");
    assert!(!alive_json.status.success());
    let alive_stdout = String::from_utf8_lossy(&alive_json.stdout);
    assert!(
        alive_stdout.contains(r#""code":"E0306""#)
            && alive_stdout.contains(r#""hint":"#)
            && alive_stdout.contains("if alive(b) { ... } else { ... }"),
        "expected E0306 JSON diagnostic with if alive(b) hint, got:\n{alive_stdout}"
    );

    // 3. Intentional unguarded `file_read(...)` outside `loan { ... }` -> hint shows `loan { ... }`
    let loan_file = dir.join("unguarded_loan.aware");
    fs::write(
        &loan_file,
        r#"fn main() -> Int r [OsFs] w [] {
    let raw = file_read("cfg.txt");
    return raw.len();
}
"#,
    )
    .unwrap();

    let loan_json = Command::new(bin)
        .args(["check", "--json", "unguarded_loan.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on unguarded file_read");
    assert!(!loan_json.status.success());
    let loan_stdout = String::from_utf8_lossy(&loan_json.stdout);
    assert!(
        loan_stdout.contains(r#""hint":"#)
            && loan_stdout.contains("loan { let data = file_read(path); ... }"),
        "expected unguarded loan JSON diagnostic with loan block hint, got:\n{loan_stdout}"
    );

    let _ = fs::remove_dir_all(&dir);
}
