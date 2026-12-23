use std::process::Command;

#[test]
fn cli_version_flags_print_version_and_exit_zero() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let expected = format!("awarec {}\n", env!("CARGO_PKG_VERSION"));

    for flag in ["--version", "-V"] {
        let out = Command::new(bin)
            .arg(flag)
            .output()
            .expect("failed to execute awarec");
        assert!(
            out.status.success(),
            "expected exit code 0 for '{flag}', got: {:?}",
            out.status
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected,
            "unexpected stdout for '{flag}'"
        );
        assert!(
            out.stderr.is_empty(),
            "expected empty stderr for '{flag}', got: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn cli_help_flags_print_usage_and_exit_zero() {
    let bin = env!("CARGO_BIN_EXE_awarec");

    for flag in ["--help", "-h"] {
        let out = Command::new(bin)
            .arg(flag)
            .output()
            .expect("failed to execute awarec");
        assert!(
            out.status.success(),
            "expected exit code 0 for '{flag}', got: {:?}",
            out.status
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("Usage:")
                && stdout.contains("awarec --help | -h")
                && stdout.contains("--gfx3d")
                && stdout.contains("gfx3d_vk_bridge.c")
                && stdout.contains("-lvulkan")
                && stdout.contains("os_bridge/sdl3_bridge.c")
                && stdout.contains("-lSDL3"),
            "expected usage text and SDL3/gfx3d auto-link notes on stdout for '{flag}', got:\n{stdout}"
        );
        assert!(
            out.stderr.is_empty(),
            "expected empty stderr for '{flag}', got: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
