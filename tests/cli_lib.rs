use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_lib_pure_aware_module_audits_apis_renames_and_rejects_extern_fn() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_lib_e2e_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to execute awarec init");
    assert!(init_out.status.success());

    // Create a pure-Aware drop-in module at `lib/physics/physics.aware` + helper `lib/physics/vec2.aware`
    let phys_dir = dir.join("lib").join("physics");
    fs::create_dir_all(&phys_dir).unwrap();
    fs::write(
        phys_dir.join("vec2.aware"),
        r#"struct Vec2 {
    x: Float,
    y: Float,
}

fn step_sum(v: Vec2, dx: Float) -> Float r [] w [] {
    return v.x + v.y + dx;
}
"#,
    )
    .unwrap();
    fs::write(
        phys_dir.join("physics.aware"),
        r#"import "vec2.aware";

fn integrate_pos(x: Float, vx: Float, dt: Float) -> Float r [] w [] {
    let p = vec2::Vec2 { x: x, y: 0.0 };
    return vec2::step_sum(p, vx * dt);
}
"#,
    )
    .unwrap();

    // Import `lib/physics/physics.aware` from main.aware (and verify nested subdir root-relative import too)
    fs::write(
        dir.join("main.aware"),
        r#"import "lib/physics/physics.aware";

fn main() -> Int r [] w [OsConsole] {
    let next_x = physics::integrate_pos(10.0, 20.0, 0.5);
    os_log("phys_x", next_x as Int);
    return 0;
}
"#,
    )
    .unwrap();

    let sub_dir = dir.join("game");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::write(
        sub_dir.join("nested.aware"),
        r#"import "lib/physics/physics.aware";

fn main() -> Int r [] w [OsConsole] {
    let next_x = physics::integrate_pos(4.0, 10.0, 0.5);
    os_log("nested_x", next_x as Int);
    return 0;
}
"#,
    )
    .unwrap();

    // 1. `awarec check --json` passes cleanly with `[]` for both root and nested importers
    let check_main = Command::new(bin)
        .args(["check", "--json", "main.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json main.aware");
    assert!(
        check_main.status.success(),
        "check --json failed for main.aware:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_main.stdout),
        String::from_utf8_lossy(&check_main.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&check_main.stdout), "[]\n");

    let check_nested = Command::new(bin)
        .args(["check", "--json", "game/nested.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json game/nested.aware");
    assert!(
        check_nested.status.success(),
        "check --json failed for game/nested.aware:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&check_nested.stdout),
        String::from_utf8_lossy(&check_nested.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&check_nested.stdout), "[]\n");

    // 2. `awarec build` and `awarec run` emit NO unaudited extension notice
    let build_out = Command::new(bin)
        .args(["build", "main.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to build main.aware");
    assert!(
        build_out.status.success(),
        "awarec build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build_out.stdout),
        String::from_utf8_lossy(&build_out.stderr)
    );
    let build_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&build_out.stdout),
        String::from_utf8_lossy(&build_out.stderr)
    );
    assert!(
        !build_combined.contains("unaudited native code")
            && !build_combined.contains("linking user extension"),
        "pure lib/ module must NOT emit an unaudited extension notice:\n{build_combined}"
    );

    let run_out = Command::new(bin)
        .args(["run", "main.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run main.aware");
    assert!(run_out.status.success());
    assert!(
        String::from_utf8_lossy(&run_out.stdout).contains("[aware] phys_x: 20"),
        "unexpected run stdout: {}",
        String::from_utf8_lossy(&run_out.stdout)
    );
    assert!(
        !String::from_utf8_lossy(&run_out.stderr).contains("unaudited"),
        "unexpected unaudited stderr: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );

    // 3. `awarec lock` must NEVER record `lib/` files in `bridge.lock`
    let lock_out = Command::new(bin)
        .arg("lock")
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec lock");
    assert!(lock_out.status.success());
    let lock_txt = fs::read_to_string(dir.join("bridge.lock")).unwrap();
    assert!(
        !lock_txt.contains("lib/physics"),
        "bridge.lock must not include lib/ modules:\n{lock_txt}"
    );

    // 4. `awarec api` includes `lib/physics/physics.aware` signatures
    let api_out = Command::new(bin)
        .arg("api")
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec api");
    assert!(
        api_out.status.success(),
        "awarec api failed:\nstderr: {}",
        String::from_utf8_lossy(&api_out.stderr)
    );
    let api_stdout = String::from_utf8_lossy(&api_out.stdout);
    assert!(
        api_stdout.contains("lib/physics/physics.aware")
            && api_stdout.contains("fn integrate_pos(x: Float, vx: Float, dt: Float) -> Float r [] w []"),
        "expected lib/physics/physics.aware in awarec api output:\n{api_stdout}"
    );

    // 5. `awarec rename` works across `lib/physics/physics.aware` and its callers
    let rename_out = Command::new(bin)
        .args(["rename", "integrate_pos", "step_pos"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec rename");
    assert!(
        rename_out.status.success(),
        "awarec rename failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&rename_out.stdout),
        String::from_utf8_lossy(&rename_out.stderr)
    );
    assert!(fs::read_to_string(phys_dir.join("physics.aware"))
        .unwrap()
        .contains("fn step_pos("));
    assert!(fs::read_to_string(dir.join("main.aware"))
        .unwrap()
        .contains("physics::step_pos("));

    // 6. Rule 4 strictly rejects `extern fn` inside `lib/physics/physics.aware`
    fs::write(
        phys_dir.join("physics.aware"),
        r#"extern fn raw_c_phys(x: Float) -> Float r [] w [];

fn step_pos(x: Float, vx: Float, dt: Float) -> Float r [] w [] {
    return raw_c_phys(x + vx * dt);
}
"#,
    )
    .unwrap();
    let bad_check = Command::new(bin)
        .args(["check", "--json", "main.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on lib with extern fn");
    assert!(
        !bad_check.status.success(),
        "expected Rule 4 error when lib/ declares extern fn"
    );
    let bad_json = String::from_utf8_lossy(&bad_check.stdout);
    assert!(
        bad_json.contains(r#""code":"E0304""#) && bad_json.contains("extern fn raw_c_phys"),
        "expected E0304 Rule 4 rejection for extern fn in lib/, got:\n{bad_json}"
    );

    let _ = fs::remove_dir_all(&dir);
}
