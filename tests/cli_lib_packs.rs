use std::env;
use std::fs;
use std::path::Path;
use std::process::{self, Command};

fn copy_lib_packs_into(project_dir: &Path) {
    let repo_lib = Path::new(env!("CARGO_MANIFEST_DIR")).join("lib");
    for pack in ["math", "config", "ui", "log", "time", "str", "path", "json", "pool", "arena", "reduce"] {
        let src = repo_lib.join(pack).join(format!("{pack}.aware"));
        let dst_dir = project_dir.join("lib").join(pack);
        fs::create_dir_all(&dst_dir).unwrap();
        fs::copy(&src, dst_dir.join(format!("{pack}.aware"))).unwrap_or_else(|e| {
            panic!("failed to copy '{}': {e}", src.display());
        });
    }
}

#[test]
fn cli_baseline_lib_packs_audit_math_config_roundtrip_and_ui_cleanly() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_lib_packs_e2e_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    copy_lib_packs_into(&dir);

    // 1. Verify `awarec lock` keeps `bridge.lock` completely free of `lib/` entries
    let lock_out = Command::new(bin)
        .arg("lock")
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec lock");
    assert!(lock_out.status.success());
    let lock_txt = fs::read_to_string(dir.join("bridge.lock")).unwrap();
    assert!(
        !lock_txt.contains("lib/math")
            && !lock_txt.contains("lib/config")
            && !lock_txt.contains("lib/ui")
            && !lock_txt.contains("lib/log")
            && !lock_txt.contains("lib/time")
            && !lock_txt.contains("lib/str")
            && !lock_txt.contains("lib/path")
            && !lock_txt.contains("lib/json")
            && !lock_txt.contains("lib/pool")
            && !lock_txt.contains("lib/arena")
            && !lock_txt.contains("lib/reduce"),
        "bridge.lock must never contain lib/ modules:\n{lock_txt}"
    );

    // 2. Verify `lib/math/math.aware`: check --json == [], no unaudited note, runtime unit assertions
    fs::write(
        dir.join("test_math.aware"),
        r#"import "lib/math/math.aware";

fn approx(a: Float, b: Float) -> Bool r [] w [] {
    return abs(a - b) < 0.0001;
}

fn main() -> Int r [] w [OsConsole] {
    if (math::min_i(3, 7) != 3 || math::max_i(3, 7) != 7 || math::clamp_i(12, 0, 10) != 10) {
        return 1;
    }
    if (!approx(math::min_f(1.5, 2.5), 1.5)
        || !approx(math::max_f(1.5, 2.5), 2.5)
        || !approx(math::clamp_f(-2.0, 0.0, 1.0), 0.0))
    {
        return 2;
    }
    if (!approx(math::lerp(10.0, 20.0, 0.25), 12.5)
        || !approx(math::smoothstep(0.0, 10.0, 5.0), 0.5)
        || !approx(math::smoothstep(0.0, 10.0, -3.0), 0.0)
        || !approx(math::smoothstep(0.0, 10.0, 15.0), 1.0))
    {
        return 3;
    }

    let a2 = math::vec2(3.0, 4.0);
    let b2 = math::vec2(1.0, 2.0);
    let sum2 = math::vec2_add(a2, b2);
    let diff2 = math::vec2_sub(a2, b2);
    let sc2 = math::vec2_scale(b2, 2.0);
    let n2 = math::vec2_normalize(a2);
    if (!approx(sum2.x, 4.0) || !approx(sum2.y, 6.0)
        || !approx(diff2.x, 2.0) || !approx(diff2.y, 2.0)
        || !approx(sc2.x, 2.0) || !approx(sc2.y, 4.0)
        || !approx(math::vec2_dot(a2, b2), 11.0)
        || !approx(math::vec2_length(a2), 5.0)
        || !approx(n2.x, 0.6) || !approx(n2.y, 0.8))
    {
        return 4;
    }

    let a3 = math::vec3(0.0, 3.0, 4.0);
    let b3 = math::vec3(1.0, 2.0, 3.0);
    let sum3 = math::vec3_add(a3, b3);
    let diff3 = math::vec3_sub(a3, b3);
    let sc3 = math::vec3_scale(b3, 2.0);
    let n3 = math::vec3_normalize(a3);
    if (!approx(sum3.x, 1.0) || !approx(sum3.y, 5.0) || !approx(sum3.z, 7.0)
        || !approx(diff3.x, -1.0) || !approx(diff3.y, 1.0) || !approx(diff3.z, 1.0)
        || !approx(sc3.x, 2.0) || !approx(sc3.y, 4.0) || !approx(sc3.z, 6.0)
        || !approx(math::vec3_dot(a3, b3), 18.0)
        || !approx(math::vec3_length(a3), 5.0)
        || !approx(n3.x, 0.0) || !approx(n3.y, 0.6) || !approx(n3.z, 0.8))
    {
        return 5;
    }

    let box2_a = math::Aabb2 { min_x: 0.0, min_y: 0.0, max_x: 4.0, max_y: 4.0 };
    let box2_b = math::Aabb2 { min_x: 3.0, min_y: 3.0, max_x: 6.0, max_y: 6.0 };
    let box2_c = math::Aabb2 { min_x: 5.0, min_y: 5.0, max_x: 8.0, max_y: 8.0 };
    if (!math::aabb2_overlaps(box2_a, box2_b) || math::aabb2_overlaps(box2_a, box2_c)) {
        return 6;
    }

    let box3_a = math::Aabb3 { min_x: 0.0, min_y: 0.0, min_z: 0.0, max_x: 2.0, max_y: 2.0, max_z: 2.0 };
    let box3_b = math::Aabb3 { min_x: 1.5, min_y: 1.5, min_z: 1.5, max_x: 3.0, max_y: 3.0, max_z: 3.0 };
    let box3_c = math::Aabb3 { min_x: 3.0, min_y: 0.0, min_z: 0.0, max_x: 4.0, max_y: 1.0, max_z: 1.0 };
    if (!math::aabb3_overlaps(box3_a, box3_b) || math::aabb3_overlaps(box3_a, box3_c)) {
        return 7;
    }

    if (!math::circle_overlaps(math::vec2(0.0, 0.0), 2.0, math::vec2(3.0, 0.0), 1.5)
        || math::circle_overlaps(math::vec2(0.0, 0.0), 1.0, math::vec2(5.0, 0.0), 1.0))
    {
        return 8;
    }
    if (!math::sphere_overlaps(math::vec3(0.0, 0.0, 0.0), 2.0, math::vec3(0.0, 3.0, 0.0), 1.5)
        || math::sphere_overlaps(math::vec3(0.0, 0.0, 0.0), 1.0, math::vec3(0.0, 0.0, 5.0), 1.0))
    {
        return 9;
    }

    os_println("PASS: lib/math");
    return 0;
}
"#,
    )
    .unwrap();

    let math_check = Command::new(bin)
        .args(["check", "--json", "test_math.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_math.aware");
    assert!(
        math_check.status.success(),
        "test_math check --json failed:\n{}",
        String::from_utf8_lossy(&math_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&math_check.stdout), "[]\n");

    let math_run = Command::new(bin)
        .args(["run", "test_math.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_math.aware");
    assert!(
        math_run.status.success()
            && String::from_utf8_lossy(&math_run.stdout).contains("PASS: lib/math"),
        "test_math run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&math_run.stdout),
        String::from_utf8_lossy(&math_run.stderr)
    );
    assert!(!String::from_utf8_lossy(&math_run.stderr).contains("unaudited"));

    // 3. Verify `lib/config/config.aware`: check --json == [], parse/get/set/save/load round-trip
    fs::write(
        dir.join("test_config.aware"),
        r##"import "lib/config/config.aware" r [OsFs] w [OsFs];

fn main() -> Int r [OsFs] w [OsFs, OsConsole] {
    // Missing file cleanly returns an empty config with fallbacks
    let empty_cfg = config::load("does_not_exist.cfg");
    if (config::get_int(empty_cfg, "width", 1280) != 1280) {
        return 1;
    }

    // Parse raw text with comments and whitespace
    let mut cfg = config::parse("# settings\n player = Nova \nwidth=1920\nvolume = 0.75\nvsync = true\n");
    if (config::get_str(cfg, "player", "none") != "Nova") {
        return 2;
    }
    if (config::get_int(cfg, "width", 0) != 1920) {
        return 3;
    }
    if (abs(config::get_float(cfg, "volume", 0.0) - 0.75) > 0.001) {
        return 4;
    }
    if (!config::get_bool(cfg, "vsync", false)) {
        return 5;
    }
    if (config::get_str(cfg, "missing", "fallback_val") != "fallback_val") {
        return 6;
    }

    // Mutate existing and add new keys, then save and reload from disk
    if (!config::set(cfg, "player", "Vega")
        || !config::set_int(cfg, "width", 1600)
        || !config::set_float(cfg, "volume", 0.5)
        || !config::set_bool(cfg, "vsync", false))
    {
        return 7;
    }

    config::save("roundtrip.cfg", cfg);
    let loaded = config::load("roundtrip.cfg");
    if (config::get_str(loaded, "player", "") != "Vega") {
        return 8;
    }
    if (config::get_int(loaded, "width", 0) != 1600) {
        return 9;
    }
    if (abs(config::get_float(loaded, "volume", 0.0) - 0.5) > 0.001) {
        return 10;
    }
    if (config::get_bool(loaded, "vsync", true)) {
        return 11;
    }

    os_println("PASS: lib/config");
    return 0;
}
"##,
    )
    .unwrap();

    let cfg_check = Command::new(bin)
        .args(["check", "--json", "test_config.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_config.aware");
    assert!(
        cfg_check.status.success(),
        "test_config check --json failed:\n{}",
        String::from_utf8_lossy(&cfg_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&cfg_check.stdout), "[]\n");

    let cfg_run = Command::new(bin)
        .args(["run", "test_config.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_config.aware");
    assert!(
        cfg_run.status.success()
            && String::from_utf8_lossy(&cfg_run.stdout).contains("PASS: lib/config"),
        "test_config run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&cfg_run.stdout),
        String::from_utf8_lossy(&cfg_run.stderr)
    );
    assert!(!String::from_utf8_lossy(&cfg_run.stderr).contains("unaudited"));

    // 4. Verify `lib/ui/ui.aware`: check --json == [], builds cleanly with zero unaudited notice
    fs::write(
        dir.join("test_ui.aware"),
        r#"import "os_bridge/sdl3.aware";
import "lib/ui/ui.aware" r [Input] w [Display];

fn main() -> Int r [Input] w [Display] {
    if (display_open("UI Pack Smoke", 640, 480) == 0) {
        return 1;
    }
    let mut state = ui::ui_new();
    let mut vsync = false;
    let mut volume = 0.5;
    let mut clicks = 0;

    for _ in 0..2 {
        if (input_poll() == 1) {
            break;
        }
        ui::ui_begin(state);
        display_clear(14, 18, 26);

        ui::panel(20, 20, 300, 220, ui::ui_color(20, 26, 38), ui::ui_color(90, 120, 160));
        ui::label("Settings", 20, 32, 300, true, ui::ui_color(240, 245, 255));
        if (ui::button(state, "Apply", 40, 64, 260, 32)) {
            clicks += 1;
        }
        vsync = ui::checkbox(state, "VSync", 40, 108, 260, 32, vsync);
        volume = ui::slider(state, "Volume", 40, 152, 260, 44, volume);

        display_present();
    }

    display_close();
    if (clicks < 0 || volume < 0.0 || volume > 1.0) {
        return 2;
    }
    if (vsync) {
        return 0;
    }
    return 0;
}
"#,
    )
    .unwrap();

    let ui_check = Command::new(bin)
        .args(["check", "--json", "test_ui.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_ui.aware");
    assert!(
        ui_check.status.success(),
        "test_ui check --json failed:\n{}",
        String::from_utf8_lossy(&ui_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&ui_check.stdout), "[]\n");

    let ui_build = Command::new(bin)
        .args(["build", "test_ui.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to build test_ui.aware");
    assert!(
        ui_build.status.success(),
        "test_ui build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&ui_build.stdout),
        String::from_utf8_lossy(&ui_build.stderr)
    );
    let ui_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&ui_build.stdout),
        String::from_utf8_lossy(&ui_build.stderr)
    );
    assert!(
        !ui_combined.contains("unaudited native code")
            && !ui_combined.contains("linking user extension"),
        "lib/ui must NOT emit unaudited extension notice:\n{ui_combined}"
    );

    // 5. Verify `lib/log/log.aware`, `lib/time/time.aware`, `lib/str/str.aware`, `lib/path/path.aware`
    fs::write(
        dir.join("test_log.aware"),
        r#"import "lib/log/log.aware" r [OsFs] w [OsConsole, OsFs];

fn main() -> Int r [OsFs] w [OsConsole, OsFs] {
    let console_only = log::new(log::LEVEL_WARN);
    log::info(console_only, "filtered_console_info");
    log::warn(console_only, "visible_console_warn");

    let mut file_log = log::with_file(log::LEVEL_WARN, "app.log");
    log::info(file_log, "skipped_info");
    log::warn(file_log, "first_warn");
    log::set_level(file_log, log::LEVEL_INFO);
    log::info(file_log, "second_info");
    log::error(file_log, "third_error");

    loan {
        let raw = file_read("app.log");
        if (raw.contains("skipped_info")) {
            return 1;
        }
        if (!raw.contains("[WARN] first_warn")
            || !raw.contains("[INFO] second_info")
            || !raw.contains("[ERROR] third_error"))
        {
            return 2;
        }
    }

    os_println("PASS: lib/log");
    return 0;
}
"#,
    )
    .unwrap();

    let log_check = Command::new(bin)
        .args(["check", "--json", "test_log.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_log.aware");
    assert!(
        log_check.status.success(),
        "test_log check --json failed:\n{}",
        String::from_utf8_lossy(&log_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&log_check.stdout), "[]\n");

    let log_run = Command::new(bin)
        .args(["run", "test_log.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_log.aware");
    let log_stdout = String::from_utf8_lossy(&log_run.stdout);
    assert!(
        log_run.status.success()
            && !log_stdout.contains("filtered_console_info")
            && log_stdout.contains("[WARN] visible_console_warn")
            && log_stdout.contains("PASS: lib/log"),
        "test_log run failed:\nstdout: {}\nstderr: {}",
        log_stdout,
        String::from_utf8_lossy(&log_run.stderr)
    );
    assert!(!String::from_utf8_lossy(&log_run.stderr).contains("unaudited"));

    fs::write(
        dir.join("test_time.aware"),
        r#"import "lib/time/time.aware";

fn approx(a: Float, b: Float) -> Bool r [] w [] {
    return abs(a - b) < 0.001;
}

fn main() -> Int r [] w [OsConsole] {
    if (!approx(time::clamp_dt(-0.5, 0.1), 0.0) || !approx(time::clamp_dt(0.5, 0.1), 0.1)) {
        return 1;
    }

    let mut stepper = time::fixed_step_new(0.02, 0.1);
    time::fixed_step_push(stepper, 0.05);
    let mut steps = 0;
    while (time::fixed_step_consume(stepper)) {
        steps += 1;
    }
    if (steps != 2 || !approx(time::fixed_step_alpha(stepper), 0.5)) {
        return 2;
    }

    let mut cd = time::cooldown_new(0.5);
    if (!time::cooldown_ready(cd) || !time::cooldown_trigger(cd)) {
        return 3;
    }
    if (time::cooldown_ready(cd) || time::cooldown_trigger(cd)) {
        return 4;
    }
    time::cooldown_tick(cd, 0.25);
    if (time::cooldown_ready(cd)) {
        return 5;
    }
    time::cooldown_tick(cd, 0.30);
    if (!time::cooldown_ready(cd)) {
        return 6;
    }

    let mut sw = time::stopwatch_new();
    time::stopwatch_tick(sw, 1.0);
    if (!approx(time::stopwatch_elapsed(sw), 0.0)) {
        return 7;
    }
    time::stopwatch_start(sw);
    time::stopwatch_tick(sw, 1.25);
    time::stopwatch_stop(sw);
    time::stopwatch_tick(sw, 2.0);
    if (!approx(time::stopwatch_elapsed(sw), 1.25)) {
        return 8;
    }
    time::stopwatch_reset(sw);
    if (!approx(time::stopwatch_elapsed(sw), 0.0)) {
        return 9;
    }

    os_println("PASS: lib/time");
    return 0;
}
"#,
    )
    .unwrap();

    let time_check = Command::new(bin)
        .args(["check", "--json", "test_time.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_time.aware");
    assert!(
        time_check.status.success(),
        "test_time check --json failed:\n{}",
        String::from_utf8_lossy(&time_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&time_check.stdout), "[]\n");

    let time_run = Command::new(bin)
        .args(["run", "test_time.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_time.aware");
    assert!(
        time_run.status.success()
            && String::from_utf8_lossy(&time_run.stdout).contains("PASS: lib/time"),
        "test_time run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&time_run.stdout),
        String::from_utf8_lossy(&time_run.stderr)
    );
    assert!(!String::from_utf8_lossy(&time_run.stderr).contains("unaudited"));

    fs::write(
        dir.join("test_str.aware"),
        r#"import "lib/str/str.aware";

fn main() -> Int r [] w [OsConsole] {
    if (str::trim("  hello aware \t\n") != "hello aware") {
        return 1;
    }
    let parts = str::split("key=value=extra", "=");
    if (!parts.found || parts.left != "key" || parts.right != "value=extra") {
        return 2;
    }
    if (str::replace("a-b-c", "-", "::") != "a::b::c") {
        return 3;
    }
    if (!str::starts_with("aware_lang", "aware") || str::starts_with("aware", "rust")) {
        return 4;
    }
    if (!str::ends_with("main.aware", ".aware") || str::ends_with("main.aware", ".rs")) {
        return 5;
    }
    if (str::parse_int_or(" -42 ", 99) != -42 || str::parse_int_or("nope", 99) != 99) {
        return 6;
    }
    if (abs(str::parse_float_or(" 3.25 ", 1.0) - 3.25) > 0.001
        || abs(str::parse_float_or("bad", 7.5) - 7.5) > 0.001)
    {
        return 7;
    }

    os_println("PASS: lib/str");
    return 0;
}
"#,
    )
    .unwrap();

    let str_check = Command::new(bin)
        .args(["check", "--json", "test_str.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_str.aware");
    assert!(
        str_check.status.success(),
        "test_str check --json failed:\n{}",
        String::from_utf8_lossy(&str_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&str_check.stdout), "[]\n");

    let str_run = Command::new(bin)
        .args(["run", "test_str.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_str.aware");
    assert!(
        str_run.status.success()
            && String::from_utf8_lossy(&str_run.stdout).contains("PASS: lib/str"),
        "test_str run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&str_run.stdout),
        String::from_utf8_lossy(&str_run.stderr)
    );
    assert!(!String::from_utf8_lossy(&str_run.stderr).contains("unaudited"));

    fs::write(
        dir.join("test_path.aware"),
        r#"import "lib/path/path.aware";

fn main() -> Int r [] w [OsConsole] {
    if (path::join("assets/textures/", "/hero.png") != "assets/textures/hero.png") {
        return 1;
    }
    if (path::join("C:\\Games\\Aware\\", "save.dat") != "C:\\Games\\Aware\\save.dat") {
        return 2;
    }
    if (path::join("/", "etc") != "/etc") {
        return 3;
    }
    if (path::parent("a/b/c.txt") != "a/b"
        || path::parent("a\\b\\c.txt") != "a\\b"
        || path::parent("/root.txt") != "/"
        || path::parent("solo.txt") != "")
    {
        return 4;
    }
    if (path::filename("a/b/c.txt") != "c.txt"
        || path::filename("a\\b\\app.exe") != "app.exe"
        || path::filename("dir/sub/") != "sub")
    {
        return 5;
    }
    if (path::extension("a/b/main.aware") != "aware"
        || path::extension("archive.tar.gz") != "gz"
        || path::extension(".gitignore") != ""
        || path::extension("README") != "")
    {
        return 6;
    }

    os_println("PASS: lib/path");
    return 0;
}
"#,
    )
    .unwrap();

    let path_check = Command::new(bin)
        .args(["check", "--json", "test_path.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_path.aware");
    assert!(
        path_check.status.success(),
        "test_path check --json failed:\n{}",
        String::from_utf8_lossy(&path_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&path_check.stdout), "[]\n");

    let path_run = Command::new(bin)
        .args(["run", "test_path.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_path.aware");
    assert!(
        path_run.status.success()
            && String::from_utf8_lossy(&path_run.stdout).contains("PASS: lib/path"),
        "test_path run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&path_run.stdout),
        String::from_utf8_lossy(&path_run.stderr)
    );
    assert!(!String::from_utf8_lossy(&path_run.stderr).contains("unaudited"));

    // 6. Verify `lib/json/json.aware`: check --json == [], nested parse/serialize round-trip & builders
    fs::write(
        dir.join("test_json.aware"),
        r##"import "lib/json/json.aware";

fn main() -> Int r [] w [OsConsole] {
    // Parse flat + nested object, array, escaped string, int, float, bool, null
    let sample = "{\"name\":\"Nova\\n\\\"1\\\"\",\"hp\":100,\"speed\":4.5,\"alive\":true,\"tag\":null,\"inv\":[10,20,{\"id\":\"sword\"}],\"cfg\":{\"vsync\":false}}";
    let doc = json::parse(sample);
    if (!doc.ok) {
        return 1;
    }
    if (json::get_str(doc, doc.root, "name", "") != "Nova\n\"1\"") {
        return 2;
    }
    if (json::get_int(doc, doc.root, "hp", 0) != 100) {
        return 3;
    }
    if (abs(json::get_float(doc, doc.root, "speed", 0.0) - 4.5) > 0.001) {
        return 4;
    }
    if (!json::get_bool(doc, doc.root, "alive", false)) {
        return 5;
    }
    if (!json::is_null(doc, json::object_get(doc, doc.root, "tag"))) {
        return 6;
    }
    if (json::get_int(doc, doc.root, "missing_key", 77) != 77) {
        return 7;
    }

    let inv = json::object_get(doc, doc.root, "inv");
    if (json::array_len(doc, inv) != 3
        || json::as_int(doc, json::array_get(doc, inv, 0), 0) != 10
        || json::as_int(doc, json::array_get(doc, inv, 1), 0) != 20)
    {
        return 8;
    }
    let item_obj = json::array_get(doc, inv, 2);
    if (json::get_str(doc, item_obj, "id", "") != "sword") {
        return 9;
    }
    let cfg_obj = json::object_get(doc, doc.root, "cfg");
    if (json::get_bool(doc, cfg_obj, "vsync", true)) {
        return 10;
    }

    // Build a nested document programmatically, serialize, and re-parse round-trip
    let mut built = json::new_object();
    if (json::set_str(built, built.root, "title", "Aware\tGame") < 0
        || json::set_int(built, built.root, "level", 3) < 0
        || json::set_float(built, built.root, "gain", 0.75) < 0
        || json::set_bool(built, built.root, "hardcore", false) < 0
        || json::set_null(built, built.root, "note") < 0)
    {
        return 11;
    }
    // Overwrite an existing key in place
    if (json::set_int(built, built.root, "level", 5) < 0) {
        return 12;
    }
    let nested = json::add_object(built, built.root, "player");
    if (json::set_str(built, nested, "class", "ranger") < 0) {
        return 13;
    }
    let scores = json::add_array(built, nested, "scores");
    if (json::set_int(built, scores, "", 42) < 0 || json::set_int(built, scores, "", 99) < 0) {
        return 14;
    }

    let serialized = json::stringify(built);
    let mut rt_ok = false;
    brief {
        let rt_src = "" + serialized;
        let rt = json::parse(rt_src);
        let rt_player = json::object_get(rt, rt.root, "player");
        let rt_scores = json::object_get(rt, rt_player, "scores");
        if (rt.ok
            && json::get_str(rt, rt.root, "title", "") == "Aware\tGame"
            && json::get_int(rt, rt.root, "level", 0) == 5
            && abs(json::get_float(rt, rt.root, "gain", 0.0) - 0.75) < 0.001
            && !json::get_bool(rt, rt.root, "hardcore", true)
            && json::is_null(rt, json::object_get(rt, rt.root, "note"))
            && json::get_str(rt, rt_player, "class", "") == "ranger"
            && json::array_len(rt, rt_scores) == 2
            && json::as_int(rt, json::array_get(rt, rt_scores, 1), 0) == 99)
        {
            rt_ok = true;
        }
    }
    if (!rt_ok) {
        return 15;
    }

    // Root array builder + invalid JSON rejection
    let mut arr_doc = json::new_array();
    if (json::set_str(arr_doc, arr_doc.root, "", "ok") < 0
        || json::stringify(arr_doc) != "[\"ok\"]")
    {
        return 16;
    }
    let bad = json::parse("{\"unterminated\": 1");
    if (bad.ok) {
        return 17;
    }

    os_println("PASS: lib/json");
    return 0;
}
"##,
    )
    .unwrap();

    let json_check = Command::new(bin)
        .args(["check", "--json", "test_json.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_json.aware");
    assert!(
        json_check.status.success(),
        "test_json check --json failed:\n{}",
        String::from_utf8_lossy(&json_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&json_check.stdout), "[]\n");

    let json_run = Command::new(bin)
        .args(["run", "test_json.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_json.aware");
    assert!(
        json_run.status.success()
            && String::from_utf8_lossy(&json_run.stdout).contains("PASS: lib/json"),
        "test_json run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&json_run.stdout),
        String::from_utf8_lossy(&json_run.stderr)
    );
    assert!(!String::from_utf8_lossy(&json_run.stderr).contains("unaudited"));

    // 7. Verify `lib/pool/pool.aware`: spawn/kill, stale handles, swap-remove SoA sync, capacity limit
    fs::write(
        dir.join("test_pool.aware"),
        r#"import "lib/pool/pool.aware";

fn main() -> Int r [] w [OsConsole] {
    let mut p = pool::new(3);
    let mut hp: [Int; 3] = [0; 3];
    let mut tag: [Int; 3] = [0; 3];

    // 1. Spawn up to capacity (3) and populate caller-owned parallel SoA arrays
    let s0 = pool::spawn(p);
    let s1 = pool::spawn(p);
    let s2 = pool::spawn(p);
    if (!s0.ok || !s1.ok || !s2.ok) {
        return 1;
    }
    if (s0.dense_idx != 0 || s1.dense_idx != 1 || s2.dense_idx != 2 || p.live_count != 3) {
        return 2;
    }
    hp[s0.dense_idx] = 100;
    tag[s0.dense_idx] = 10;
    hp[s1.dense_idx] = 200;
    tag[s1.dense_idx] = 20;
    hp[s2.dense_idx] = 300;
    tag[s2.dense_idx] = 30;

    // 2. Hitting capacity fails cleanly without mutating live_count
    let full = pool::spawn(p);
    if (full.ok || full.dense_idx != pool::POOL_INVALID || pool::is_alive(p, full.handle) || p.live_count != 3) {
        return 3;
    }

    // 3. Kill first slot (dense 0) -> swap-removes last live slot (dense 2 -> dense 0)
    let k0 = pool::kill(p, s0.handle);
    if (!k0.ok || k0.dst_idx != 0 || k0.src_idx != 2 || p.live_count != 2) {
        return 4;
    }
    if (k0.dst_idx != k0.src_idx) {
        hp[k0.dst_idx] = hp[k0.src_idx];
        tag[k0.dst_idx] = tag[k0.src_idx];
    }

    // Dead handle is immediately rejected (including double-kill)
    if (pool::is_alive(p, s0.handle)
        || pool::get_dense_idx(p, s0.handle) != pool::POOL_INVALID
        || pool::kill(p, s0.handle).ok)
    {
        return 5;
    }

    // Swapped handle s2 now points to dense index 0 with its synced SoA data; s1 stays at dense index 1
    let idx2 = pool::get_dense_idx(p, s2.handle);
    let idx1 = pool::get_dense_idx(p, s1.handle);
    if (idx2 != 0 || idx1 != 1 || hp[idx2] != 300 || tag[idx2] != 30 || hp[idx1] != 200 || tag[idx1] != 20) {
        return 6;
    }
    let h_at_0 = pool::handle_at(p, 0);
    if (h_at_0.id != s2.handle.id || h_at_0.gen != s2.handle.gen) {
        return 7;
    }

    // 4. Spawn again -> recycles slot ID 0 with incremented generation; old handle s0 stays stale
    let s3 = pool::spawn(p);
    if (!s3.ok || s3.handle.id != s0.handle.id || s3.handle.gen <= s0.handle.gen || s3.dense_idx != 2) {
        return 8;
    }
    hp[s3.dense_idx] = 400;
    tag[s3.dense_idx] = 40;
    if (pool::is_alive(p, s0.handle) || pool::get_dense_idx(p, s0.handle) != pool::POOL_INVALID) {
        return 9;
    }
    if (!pool::is_alive(p, s3.handle) || pool::get_dense_idx(p, s3.handle) != 2 || hp[2] != 400 || tag[2] != 40) {
        return 10;
    }

    // 5. Killing the last live element reports dst_idx == src_idx (no swap copy needed)
    let k3 = pool::kill(p, s3.handle);
    if (!k3.ok || k3.dst_idx != 2 || k3.src_idx != 2 || p.live_count != 2) {
        return 11;
    }

    // Invalid / out-of-range handles are safely rejected
    let bogus = pool::Handle { id: 99, gen: 1 };
    if (pool::is_alive(p, bogus) || pool::get_dense_idx(p, bogus) != pool::POOL_INVALID) {
        return 12;
    }

    os_println("PASS: lib/pool");
    return 0;
}
"#,
    )
    .unwrap();

    let pool_check = Command::new(bin)
        .args(["check", "--json", "test_pool.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_pool.aware");
    assert!(
        pool_check.status.success(),
        "test_pool check --json failed:\n{}",
        String::from_utf8_lossy(&pool_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&pool_check.stdout), "[]\n");

    let pool_run = Command::new(bin)
        .args(["run", "test_pool.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_pool.aware");
    assert!(
        pool_run.status.success()
            && String::from_utf8_lossy(&pool_run.stdout).contains("PASS: lib/pool"),
        "test_pool run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&pool_run.stdout),
        String::from_utf8_lossy(&pool_run.stderr)
    );
    assert!(!String::from_utf8_lossy(&pool_run.stderr).contains("unaudited"));

    // 8. Verify `lib/arena/arena.aware`: nested save/restore, clear, invalid restore, bounds, capacity
    fs::write(
        dir.join("test_arena.aware"),
        r#"import "lib/arena/arena.aware";

fn main() -> Int r [] w [OsConsole] {
    let mut a = arena::new(4);
    let mut floats: [Float; 4] = [0.0; 4];

    // 1. Push and read/write with bounds checks
    let p0 = arena::push(a, 11);
    if (!p0.ok || p0.index != 0 || a.len != 1 || arena::remaining(a) != 3) {
        return 1;
    }
    let g0 = arena::get(a, 0);
    if (!g0.ok || g0.value != 11) {
        return 2;
    }
    if (!arena::set(a, 0, 22) || arena::get(a, 0).value != 22) {
        return 3;
    }
    // Out-of-bounds get/set fail cleanly
    if (arena::get(a, -1).ok || arena::get(a, 1).ok || arena::set(a, -1, 0) || arena::set(a, 1, 0)) {
        return 4;
    }

    // 2. Nested save/restore scopes + caller-owned typed array slice via alloc_range
    let outer_mark = arena::save(a);
    let r = arena::alloc_range(a, 2);
    if (!r.ok || r.start != 1 || r.count != 2 || a.len != 3) {
        return 5;
    }
    floats[r.start] = 1.5;
    floats[r.start + 1] = 2.5;
    if (abs(floats[1] + floats[2] - 4.0) > 0.001) {
        return 6;
    }

    let inner_mark = arena::save(a);
    let p3 = arena::push(a, 99);
    if (!p3.ok || p3.index != 3 || a.len != 4 || arena::remaining(a) != 0) {
        return 7;
    }

    // 3. Hitting capacity fails cleanly for both push and alloc_range
    let overflow_push = arena::push(a, 123);
    let overflow_range = arena::alloc_range(a, 1);
    let neg_range = arena::alloc_range(a, -1);
    if (overflow_push.ok
        || overflow_push.index != arena::ARENA_INVALID
        || overflow_range.ok
        || overflow_range.start != arena::ARENA_INVALID
        || overflow_range.count != 0
        || neg_range.ok)
    {
        return 8;
    }

    // 4. Inner restore rewinds cleanly; rewound slot becomes out-of-bounds
    if (!arena::restore(a, inner_mark) || a.len != 3 || arena::get(a, 3).ok) {
        return 9;
    }

    // 5. Invalid / forward restore is rejected and never grows len forward
    if (arena::restore(a, -1) || arena::restore(a, 4) || a.len != 3) {
        return 10;
    }

    // 6. Outer restore rewinds back to outer_mark (preserving slot 0)
    if (!arena::restore(a, outer_mark) || a.len != 1 || arena::get(a, 0).value != 22 || arena::get(a, 1).ok) {
        return 11;
    }

    // 7. clear() resets len to 0
    arena::clear(a);
    if (a.len != 0 || arena::remaining(a) != 4 || arena::get(a, 0).ok) {
        return 12;
    }

    os_println("PASS: lib/arena");
    return 0;
}
"#,
    )
    .unwrap();

    let arena_check = Command::new(bin)
        .args(["check", "--json", "test_arena.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_arena.aware");
    assert!(
        arena_check.status.success(),
        "test_arena check --json failed:\n{}",
        String::from_utf8_lossy(&arena_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&arena_check.stdout), "[]\n");

    let arena_run = Command::new(bin)
        .args(["run", "test_arena.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_arena.aware");
    assert!(
        arena_run.status.success()
            && String::from_utf8_lossy(&arena_run.stdout).contains("PASS: lib/arena"),
        "test_arena run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&arena_run.stdout),
        String::from_utf8_lossy(&arena_run.stderr)
    );
    assert!(!String::from_utf8_lossy(&arena_run.stderr).contains("unaudited"));

    // 9. Verify `lib/reduce/reduce.aware`: reset, set/add, OOB rejection, deterministic merges + parallel_for
    fs::write(
        dir.join("test_reduce.aware"),
        r#"import "lib/reduce/reduce.aware";

fn main() -> Int r [] w [OsConsole] {
    let mut r = reduce::new(4);
    if (r.worker_count != 4 || reduce::sum(r) != 0) {
        return 1;
    }

    // 1. reset sets all active worker slots
    reduce::reset(r, 10);
    let g3 = reduce::get(r, 3);
    if (reduce::sum(r) != 40 || !g3.ok || g3.value != 10) {
        return 2;
    }

    // 2. Per-worker set and add
    if (!reduce::set(r, 0, 5)
        || !reduce::add(r, 1, 15)
        || !reduce::set(r, 2, -4)
        || !reduce::add(r, 3, 2))
    {
        return 3;
    }
    // Slots: [5, 25, -4, 12] -> sum = 38, min = -4, max = 25
    let mn = reduce::min_val(r);
    let mx = reduce::max_val(r);
    if (reduce::sum(r) != 38 || !mn.ok || mn.value != -4 || !mx.ok || mx.value != 25) {
        return 4;
    }

    // 3. Out-of-range worker_id rejection
    let g_lo = reduce::get(r, -1);
    let g_hi = reduce::get(r, 4);
    if (reduce::set(r, -1, 1)
        || reduce::set(r, 4, 1)
        || reduce::add(r, -1, 1)
        || reduce::add(r, 4, 1)
        || g_lo.ok
        || g_hi.ok)
    {
        return 5;
    }

    // 4. Deterministic parallel_for worker-slot write + ordered merge
    reduce::reset(r, 0);
    parallel_for i in 0..4 {
        r.slots[i] = (i + 1) * 10;
    }
    // Slots: [10, 20, 30, 40] -> sum = 100, min = 10, max = 40
    let pmn = reduce::min_val(r);
    let pmx = reduce::max_val(r);
    if (reduce::sum(r) != 100 || !pmn.ok || pmn.value != 10 || !pmx.ok || pmx.value != 40) {
        return 6;
    }

    // 5. Capacity clamping (0 -> 1, 999 -> REDUCE_MAX_WORKERS)
    let r_lo = reduce::new(0);
    let r_hi = reduce::new(999);
    if (r_lo.worker_count != 1 || r_hi.worker_count != reduce::REDUCE_MAX_WORKERS) {
        return 7;
    }

    os_println("PASS: lib/reduce");
    return 0;
}
"#,
    )
    .unwrap();

    let reduce_check = Command::new(bin)
        .args(["check", "--json", "test_reduce.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check test_reduce.aware");
    assert!(
        reduce_check.status.success(),
        "test_reduce check --json failed:\n{}",
        String::from_utf8_lossy(&reduce_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&reduce_check.stdout), "[]\n");

    let reduce_run = Command::new(bin)
        .args(["run", "test_reduce.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_reduce.aware");
    assert!(
        reduce_run.status.success()
            && String::from_utf8_lossy(&reduce_run.stdout).contains("PASS: lib/reduce"),
        "test_reduce run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&reduce_run.stdout),
        String::from_utf8_lossy(&reduce_run.stderr)
    );
    assert!(!String::from_utf8_lossy(&reduce_run.stderr).contains("unaudited"));

    // 10. Verify all eleven baseline packs appear in `awarec api`
    let api_out = Command::new(bin)
        .arg("api")
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec api");
    assert!(api_out.status.success());
    let api_txt = String::from_utf8_lossy(&api_out.stdout);
    assert!(
        api_txt.contains("lib/math/math.aware")
            && api_txt.contains("lib/config/config.aware")
            && api_txt.contains("lib/ui/ui.aware")
            && api_txt.contains("lib/log/log.aware")
            && api_txt.contains("lib/time/time.aware")
            && api_txt.contains("lib/str/str.aware")
            && api_txt.contains("lib/path/path.aware")
            && api_txt.contains("lib/json/json.aware")
            && api_txt.contains("lib/pool/pool.aware")
            && api_txt.contains("lib/arena/arena.aware")
            && api_txt.contains("lib/reduce/reduce.aware"),
        "expected all eleven lib packs in awarec api:\n{api_txt}"
    );

    let _ = fs::remove_dir_all(&dir);
}
