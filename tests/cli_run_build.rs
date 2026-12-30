use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_run_and_build_defaults_arg_forwarding_and_missing_main_errors() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_run_build_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    // 1. Missing ./main.aware prints a clear actionable error for both `run` and `build`
    let empty_dir = dir.join("empty");
    fs::create_dir_all(&empty_dir).unwrap();
    for sub in ["run", "build"] {
        let out = Command::new(bin)
            .arg(sub)
            .current_dir(&empty_dir)
            .output()
            .expect("failed to execute awarec");
        assert!(
            !out.status.success(),
            "expected non-zero exit for `awarec {sub}` in empty dir"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("./main.aware") && stderr.contains("Pass a file path"),
            "expected clear missing main.aware message for `awarec {sub}`, got:\n{stderr}"
        );
    }

    // 2. Scaffold a project and verify `awarec run` with no filename picks up ./main.aware
    let proj_dir = dir.join("proj");
    let init_out = Command::new(bin)
        .args(["init", proj_dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    let run_default = Command::new(bin)
        .arg("run")
        .current_dir(&proj_dir)
        .output()
        .expect("failed to execute `awarec run`");
    assert!(
        run_default.status.success(),
        "`awarec run` failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run_default.stdout),
        String::from_utf8_lossy(&run_default.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run_default.stdout).contains("[aware] aware_ready_hp: 75"),
        "expected starter output from `awarec run`, got:\n{}",
        String::from_utf8_lossy(&run_default.stdout)
    );

    // 3. Verify `awarec build` with no filename produces `./main` and runs cleanly
    let build_default = Command::new(bin)
        .arg("build")
        .current_dir(&proj_dir)
        .output()
        .expect("failed to execute `awarec build`");
    assert!(
        build_default.status.success(),
        "`awarec build` failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build_default.stdout),
        String::from_utf8_lossy(&build_default.stderr)
    );
    let built_main = proj_dir.join("main");
    assert!(built_main.is_file(), "expected `awarec build` to produce ./main");
    let exec_built = Command::new(&built_main)
        .current_dir(&proj_dir)
        .output()
        .expect("failed to execute ./main");
    assert!(exec_built.status.success());
    assert!(
        String::from_utf8_lossy(&exec_built.stdout).contains("[aware] aware_ready_hp: 75"),
        "unexpected ./main output: {}",
        String::from_utf8_lossy(&exec_built.stdout)
    );

    // 4. Verify `awarec run <file> -- <args...>` forwards args (including --version) and exit code
    let args_app = proj_dir.join("echo_args.aware");
    fs::write(
        &args_app,
        r#"
            import "os_bridge/proc.aware";

            fn main() -> Int r [OsProc] w [OsConsole] {
                let n = cli_argc();
                os_log("argc", n);
                if (n >= 3) {
                    let a1 = cli_argv(1);
                    let a2 = cli_argv(2);
                    os_println(a1);
                    os_println(a2);
                    return 0;
                }
                return 7;
            }
        "#,
    )
    .unwrap();

    let fwd_ok = Command::new(bin)
        .args(["run", "echo_args.aware", "--", "--version", "hello_world"])
        .current_dir(&proj_dir)
        .output()
        .expect("failed to run echo_args.aware");
    assert!(
        fwd_ok.status.success(),
        "expected exit 0 with forwarded args, got {:?}, stderr:\n{}",
        fwd_ok.status,
        String::from_utf8_lossy(&fwd_ok.stderr)
    );
    let fwd_stdout = String::from_utf8_lossy(&fwd_ok.stdout);
    assert!(
        fwd_stdout.contains("[aware] argc: 3")
            && fwd_stdout.lines().any(|l| l == "--version")
            && fwd_stdout.lines().any(|l| l == "hello_world"),
        "expected forwarded args in stdout, got:\n{fwd_stdout}"
    );

    let fwd_exit = Command::new(bin)
        .args(["run", "echo_args.aware"])
        .current_dir(&proj_dir)
        .output()
        .expect("failed to run echo_args.aware without args");
    assert_eq!(
        fwd_exit.status.code(),
        Some(7),
        "expected `awarec run` to propagate program exit code 7"
    );

    // 5. Verify `awarec run --gfx3d=vulkan` and `awarec run --gfx3d=opengl` work in any flag order
    fs::write(
        proj_dir.join("main.aware"),
        r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [Display] w [OsConsole] {
                let name = gfx3d_backend_name();
                os_println(name);
                return 0;
            }
        "#,
    )
    .unwrap();

    // Default (no --gfx3d flag) auto-selects OpenGL with a single clear notice
    let auto_gl = Command::new(bin)
        .arg("run")
        .current_dir(&proj_dir)
        .output()
        .expect("failed to run default gfx3d project");
    assert!(
        auto_gl.status.success(),
        "default `awarec run` on gfx3d failed:\nstderr: {}",
        String::from_utf8_lossy(&auto_gl.stderr)
    );
    assert!(
        String::from_utf8_lossy(&auto_gl.stdout)
            .lines()
            .any(|l| l == "OpenGL 4.6 Core"),
        "expected OpenGL 4.6 Core stdout, got:\n{}",
        String::from_utf8_lossy(&auto_gl.stdout)
    );
    assert!(
        String::from_utf8_lossy(&auto_gl.stderr).contains("auto-selected 3D backend OpenGL 4.6 Core"),
        "expected default backend notice on stderr, got:\n{}",
        String::from_utf8_lossy(&auto_gl.stderr)
    );

    // Flag before filename (and without filename)
    for (args, expected_backend) in [
        (vec!["run", "--gfx3d=opengl"], "OpenGL 4.6 Core"),
        (vec!["run", "--gfx3d=opengl", "main.aware"], "OpenGL 4.6 Core"),
        (vec!["run", "main.aware", "--gfx3d=opengl"], "OpenGL 4.6 Core"),
        (vec!["run", "--gfx3d=vulkan"], "Vulkan 1.4"),
        (vec!["run", "--gfx3d=vulkan", "main.aware"], "Vulkan 1.4"),
        (vec!["run", "main.aware", "--gfx3d=vulkan"], "Vulkan 1.4"),
    ] {
        let out = Command::new(bin)
            .args(&args)
            .current_dir(&proj_dir)
            .output()
            .expect("failed to execute awarec run with --gfx3d");
        assert!(
            out.status.success(),
            "command `awarec {}` failed:\nstdout: {}\nstderr: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.lines().any(|l| l == expected_backend),
            "expected '{expected_backend}' from `awarec {}`, got:\n{stdout}",
            args.join(" ")
        );
    }

    // 6. Verify project-root-relative `import "os_bridge/gfx3d.aware";` works from a nested subdirectory
    let sub_dir = proj_dir.join("examples/showcase");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::write(
        sub_dir.join("main.aware"),
        r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [Display, Input] w [Display, OsConsole] {
                let name = gfx3d_backend_name();
                let keys = gfx3d_key_down(KEY_1) + gfx3d_key_down(KEY_9) + gfx3d_key_down(KEY_0);
                gfx3d_shadows_set_cast(0);
                gfx3d_shadows_set_cast(1);
                os_println(name);
                return keys;
            }
        "#,
    )
    .unwrap();

    let sub_run = Command::new(bin)
        .args(["run", "--gfx3d=vulkan"])
        .current_dir(&sub_dir)
        .output()
        .expect("failed to execute `awarec run --gfx3d=vulkan` from nested subdir");
    assert!(
        sub_run.status.success(),
        "`awarec run --gfx3d=vulkan` from nested subdir failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&sub_run.stdout),
        String::from_utf8_lossy(&sub_run.stderr)
    );
    assert!(
        String::from_utf8_lossy(&sub_run.stdout)
            .lines()
            .any(|l| l == "Vulkan 1.4"),
        "expected Vulkan 1.4 from nested subdir root-relative bridge import, got:\n{}",
        String::from_utf8_lossy(&sub_run.stdout)
    );

    let _ = fs::remove_dir_all(&dir);
}
