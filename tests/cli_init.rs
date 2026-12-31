use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_init_scaffolds_sdl3_project_and_compiles_main_out_of_the_box() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_init_e2e_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    // 1. Run `awarec init <dir>`
    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to execute awarec init");
    assert!(
        init_out.status.success(),
        "awarec init failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&init_out.stdout),
        String::from_utf8_lossy(&init_out.stderr)
    );

    // Verify all embedded SDL3 bridge files (including Windows MinGW SDK), manifest, spec, starter, and .gitignore exist
    for rel in [
        "os_bridge/sdl3_bridge.h",
        "os_bridge/sdl3_bridge.c",
        "os_bridge/sdl3.aware",
        "os_bridge/gfx3d.aware",
        "os_bridge/gfx3d_gl_bridge.h",
        "os_bridge/gfx3d_gl_bridge.c",
        "os_bridge/gfx3d_vk_bridge.h",
        "os_bridge/gfx3d_vk_bridge.c",
        "os_bridge/gfx3d_hud2d.h",
        "os_bridge/gfx3d_glb_loader.h",
        "os_bridge/gfx3d_glb_loader.c",
        "os_bridge/cgltf.h",
        "os_bridge/stb_image.h",
        "os_bridge/io.aware",
        "os_bridge/fs.aware",
        "os_bridge/proc.aware",
        "std/str.aware",
        "std/vec.aware",
        "std/fs.aware",
        "os_bridge/win32/include/SDL3/SDL.h",
        "os_bridge/win32/lib/libSDL3.dll.a",
        "os_bridge/win32/bin/SDL3.dll",
        "bridge.lock",
        "GEMINI.md",
        "main.aware",
        ".gitignore",
    ] {
        assert!(
            dir.join(rel).is_file(),
            "expected '{rel}' to be created by awarec init"
        );
    }

    // 2. Verify re-running without --force does not overwrite existing files
    let gemini_path = dir.join("GEMINI.md");
    fs::write(&gemini_path, "custom notes").unwrap();
    let rerun = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to re-run awarec init");
    assert!(rerun.status.success());
    assert_eq!(fs::read_to_string(&gemini_path).unwrap(), "custom notes");

    // 3. Verify --force restores the embedded GEMINI.md
    let forced = Command::new(bin)
        .args(["init", dir.to_str().unwrap(), "--force"])
        .output()
        .expect("failed to run awarec init --force");
    assert!(forced.status.success());
    assert!(
        fs::read_to_string(&gemini_path)
            .unwrap()
            .contains("Aware Programming Language Specification")
    );

    // 4. Run `awarec main.aware` inside the scaffolded directory and execute the output binary
    let build_out = Command::new(bin)
        .arg("main.aware")
        .current_dir(&dir)
        .output()
        .expect("failed to execute awarec main.aware");
    assert!(
        build_out.status.success(),
        "awarec main.aware failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build_out.stdout),
        String::from_utf8_lossy(&build_out.stderr)
    );

    let compiled_bin = dir.join("main");
    assert!(compiled_bin.is_file(), "expected compiled binary './main'");
    let run_out = Command::new(&compiled_bin)
        .current_dir(&dir)
        .output()
        .expect("failed to run compiled ./main");
    assert!(run_out.status.success());
    assert!(
        String::from_utf8_lossy(&run_out.stdout).contains("[aware] aware_ready_hp: 75"),
        "unexpected ./main stdout: {}",
        String::from_utf8_lossy(&run_out.stdout)
    );

    // 5. Cross-compile an SDL3 app using the scaffolded os_bridge/win32/ SDK
    let sdl_app = dir.join("win_sdl.aware");
    fs::write(
        &sdl_app,
        r#"
            import "os_bridge/sdl3.aware";

            const WIN_W: Int = 640;
            const WIN_H: Int = 480;
            const WIN_TITLE: String = "Aware Win32 Test";

            fn main() -> Int r [Input] w [Display] {
                let opened: Int = display_open(WIN_TITLE, WIN_W, WIN_H);
                if (opened == 0) {
                    return 1;
                }
                for frame in 0..3 {
                    if (input_poll() == 1) {
                        break;
                    }
                    if (frame == 1) {
                        continue;
                    }
                    display_clear(10, 20, 30);
                    display_present();
                }
                display_close();
                return 0;
            }
        "#,
    )
    .unwrap();

    let win_out = Command::new(bin)
        .args(["win_sdl.aware", "--target", "windows", "-o", "dist/game.exe"])
        .current_dir(&dir)
        .output()
        .expect("failed to cross-compile win_sdl.aware");
    assert!(
        win_out.status.success(),
        "Windows SDL3 cross-compile failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&win_out.stdout),
        String::from_utf8_lossy(&win_out.stderr)
    );
    assert!(dir.join("dist").join("game.exe").is_file());
    assert!(dir.join("dist").join("SDL3.dll").is_file());

    let _ = fs::remove_dir_all(&dir);
}
