use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn awarec_bin() -> &'static str {
    env!("CARGO_BIN_EXE_awarec")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn make_temp_project(label: &str) -> PathBuf {
    let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("awarec_sym_{label}_{}_{id}", process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    let init = Command::new(awarec_bin())
        .arg("init")
        .arg(&dir)
        .output()
        .expect("run awarec init");
    assert!(
        init.status.success(),
        "awarec init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    dir
}

fn run_awarec(cwd: &Path, args: &[&str]) -> process::Output {
    Command::new(awarec_bin())
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("failed to execute awarec")
}

#[test]
fn cli_api_text_and_json_on_std_rng_and_multifile_project() {
    let root = repo_root();

    // 1. Compact text API dump on std/rng.aware
    let rng_text = run_awarec(&root, &["api", "std/rng.aware"]);
    assert!(
        rng_text.status.success(),
        "awarec api std/rng.aware failed: {}",
        String::from_utf8_lossy(&rng_text.stderr)
    );
    let txt = String::from_utf8_lossy(&rng_text.stdout);
    assert!(txt.contains("struct Rng { state: Int }"), "got:\n{txt}");
    assert!(
        txt.contains("fn rng_new(seed: Int) -> Rng r [] w []"),
        "got:\n{txt}"
    );
    assert!(
        txt.contains("fn rng_float(rng: Rng) -> RngFloat r [] w []"),
        "got:\n{txt}"
    );
    // Must not leak function bodies or comments
    assert!(!txt.contains("return "), "function body leaked:\n{txt}");
    assert!(!txt.contains("//"), "comment leaked on single-file api:\n{txt}");

    // 2. Structured JSON API dump on std/rng.aware
    let rng_json = run_awarec(&root, &["api", "--json", "std/rng.aware"]);
    assert!(
        rng_json.status.success(),
        "awarec api --json std/rng.aware failed: {}",
        String::from_utf8_lossy(&rng_json.stderr)
    );
    let jtxt = String::from_utf8_lossy(&rng_json.stdout);
    assert!(jtxt.trim_start().starts_with('['), "expected JSON array:\n{jtxt}");
    assert!(jtxt.trim_end().ends_with(']'), "expected JSON array:\n{jtxt}");
    assert!(jtxt.contains("\"kind\":\"struct\""), "got:\n{jtxt}");
    assert!(jtxt.contains("\"name\":\"Rng\""), "got:\n{jtxt}");
    assert!(jtxt.contains("\"kind\":\"fn\""), "got:\n{jtxt}");
    assert!(jtxt.contains("\"name\":\"rng_range\""), "got:\n{jtxt}");
    assert!(jtxt.contains("\"reads\":[]"), "got:\n{jtxt}");
    assert!(jtxt.contains("\"writes\":[]"), "got:\n{jtxt}");

    // 3. Bridge API dump omits internal aware_* raw externs
    let audio_text = run_awarec(&root, &["api", "os_bridge/audio.aware"]);
    assert!(
        audio_text.status.success(),
        "awarec api os_bridge/audio.aware failed: {}",
        String::from_utf8_lossy(&audio_text.stderr)
    );
    let atxt = String::from_utf8_lossy(&audio_text.stdout);
    assert!(
        atxt.contains("fn audio_play(handle: Int, volume: Float, looping: Bool) -> Int r [] w [Audio]"),
        "got:\n{atxt}"
    );
    assert!(
        !atxt.contains("aware_audio_"),
        "internal bridge externs should be filtered:\n{atxt}"
    );

    // 4. Multi-file project default workspace discovery (no paths passed)
    let dir = make_temp_project("api_multi");
    fs::write(
        dir.join("helper.aware"),
        r#"// helper module comment
struct Vec2 {
    x: Float,
    y: Float,
}

fn add_x(v: Vec2, dx: Float) -> Vec2 r [] w [] {
    let mut out = v;
    out.x += dx;
    return out;
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("main.aware"),
        r#"import "helper.aware";

comp Score {
    pts: Int,
}

fn main() -> Int r [Score] w [Score] {
    let v = helper::Vec2 { x: 1.0, y: 2.0 };
    let v2 = helper::add_x(v, 3.0);
    Score[0].pts = to_int(v2.x);
    return Score[0].pts;
}
"#,
    )
    .unwrap();

    let proj_api = run_awarec(&dir, &["api"]);
    assert!(
        proj_api.status.success(),
        "awarec api failed: {}",
        String::from_utf8_lossy(&proj_api.stderr)
    );
    let ptxt = String::from_utf8_lossy(&proj_api.stdout);
    assert!(ptxt.contains("struct Vec2 { x: Float, y: Float }"), "got:\n{ptxt}");
    assert!(
        ptxt.contains("fn add_x(v: Vec2, dx: Float) -> Vec2 r [] w []"),
        "got:\n{ptxt}"
    );
    assert!(ptxt.contains("comp Score { pts: Int }"), "got:\n{ptxt}");
    assert!(
        ptxt.contains("fn main() -> Int r [Score] w [Score]"),
        "got:\n{ptxt}"
    );
    assert!(!ptxt.contains("out.x += dx"), "body should not appear:\n{ptxt}");
    // Default workspace discovery must skip std/ and os_bridge/
    assert!(!ptxt.contains("rng_new"), "std/ should be skipped by default:\n{ptxt}");
    assert!(
        !ptxt.contains("gfx3d_open"),
        "os_bridge/ should be skipped by default:\n{ptxt}"
    );

    let proj_json = run_awarec(&dir, &["api", "--json"]);
    assert!(proj_json.status.success());
    let pj = String::from_utf8_lossy(&proj_json.stdout);
    assert!(pj.contains("\"name\":\"add_x\""), "got:\n{pj}");
    assert!(pj.contains("\"reads\":[\"Score\"]"), "got:\n{pj}");
    assert!(pj.contains("\"writes\":[\"Score\"]"), "got:\n{pj}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_rename_dry_run_real_multifile_and_rejections() {
    let dir = make_temp_project("rename_multi");

    let helper_src = r#"// helper note: old_calc computes doubled offset
struct Record {
    old_calc: Int,
}

fn existing_fn(v: Int) -> Int r [] w [] {
    return v + 1;
}

fn old_calc(x: Int) -> Int r [] w [] {
    let label = "old_calc";
    let rec = Record { old_calc: x + label.len() };
    return existing_fn(rec.old_calc);
}
"#;
    let main_src = r#"import "helper.aware";

// main calls helper::old_calc safely
fn main() -> Int r [] w [OsConsole] {
    let tag = "old_calc";
    let res = helper::old_calc(tag.len());
    os_log("result", res);
    return 0;
}
"#;
    fs::write(dir.join("helper.aware"), helper_src).unwrap();
    fs::write(dir.join("main.aware"), main_src).unwrap();

    // Sanity check before rename
    let pre_check = run_awarec(&dir, &["check", "--json", "main.aware"]);
    assert!(
        pre_check.status.success(),
        "pre-rename check failed: {}",
        String::from_utf8_lossy(&pre_check.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&pre_check.stdout).trim(), "[]");

    // 1. Dry-run JSON preview: must NOT modify files on disk
    let dry = run_awarec(
        &dir,
        &["rename", "--dry-run", "--json", "old_calc", "new_calc"],
    );
    assert!(
        dry.status.success(),
        "dry-run rename failed: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_json = String::from_utf8_lossy(&dry.stdout);
    assert!(dry_json.contains("\"file\":\"helper.aware\""), "got:\n{dry_json}");
    assert!(dry_json.contains("\"file\":\"main.aware\""), "got:\n{dry_json}");
    assert!(dry_json.contains("\"old\":\"old_calc\""), "got:\n{dry_json}");
    assert!(dry_json.contains("\"new\":\"new_calc\""), "got:\n{dry_json}");
    // Exactly 2 edits: fn old_calc decl in helper.aware and helper::old_calc call in main.aware
    assert_eq!(
        dry_json.matches("\"old\":\"old_calc\"").count(),
        2,
        "expected exactly 2 planned edits (not strings/comments/struct field), got:\n{dry_json}"
    );
    // Files on disk remain untouched after --dry-run
    assert_eq!(fs::read_to_string(dir.join("helper.aware")).unwrap(), helper_src);
    assert_eq!(fs::read_to_string(dir.join("main.aware")).unwrap(), main_src);

    // 2. Real rename across both files
    let real = run_awarec(&dir, &["rename", "old_calc", "new_calc"]);
    assert!(
        real.status.success(),
        "real rename failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&real.stdout),
        String::from_utf8_lossy(&real.stderr)
    );
    let real_out = String::from_utf8_lossy(&real.stdout);
    assert!(
        real_out.contains("applied 2 edit(s) across 2 file(s); check passed"),
        "got:\n{real_out}"
    );

    let helper_after = fs::read_to_string(dir.join("helper.aware")).unwrap();
    let main_after = fs::read_to_string(dir.join("main.aware")).unwrap();

    // Declaration and qualified call updated
    assert!(helper_after.contains("fn new_calc(x: Int) -> Int"), "got:\n{helper_after}");
    assert!(main_after.contains("helper::new_calc(tag.len())"), "got:\n{main_after}");

    // Comments, strings, and unrelated struct field untouched!
    assert!(
        helper_after.contains("// helper note: old_calc computes doubled offset"),
        "comment should stay untouched:\n{helper_after}"
    );
    assert!(
        helper_after.contains("let label = \"old_calc\";"),
        "string literal should stay untouched:\n{helper_after}"
    );
    assert!(
        helper_after.contains("old_calc: Int,"),
        "struct field decl should stay untouched:\n{helper_after}"
    );
    assert!(
        helper_after.contains("rec.old_calc"),
        "struct field access should stay untouched:\n{helper_after}"
    );
    assert!(
        main_after.contains("// main calls helper::old_calc safely"),
        "comment in main should stay untouched:\n{main_after}"
    );
    assert!(
        main_after.contains("let tag = \"old_calc\";"),
        "string in main should stay untouched:\n{main_after}"
    );

    // Renamed project passes `awarec check --json` with `[]`
    let post_check = run_awarec(&dir, &["check", "--json", "main.aware"]);
    assert!(
        post_check.status.success(),
        "post-rename check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&post_check.stdout),
        String::from_utf8_lossy(&post_check.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&post_check.stdout).trim(), "[]");

    // 3. Rejections: hard keyword, invalid identifier, collision, and missing symbol
    let kw_err = run_awarec(&dir, &["rename", "new_calc", "fn"]);
    assert!(!kw_err.status.success(), "renaming to keyword should fail");
    assert!(
        String::from_utf8_lossy(&kw_err.stderr).contains("reserved keyword"),
        "stderr: {}",
        String::from_utf8_lossy(&kw_err.stderr)
    );

    let bad_ident = run_awarec(&dir, &["rename", "new_calc", "123invalid"]);
    assert!(!bad_ident.status.success(), "invalid identifier should fail");
    assert!(
        String::from_utf8_lossy(&bad_ident.stderr).contains("invalid target identifier"),
        "stderr: {}",
        String::from_utf8_lossy(&bad_ident.stderr)
    );

    let collide = run_awarec(&dir, &["rename", "new_calc", "existing_fn"]);
    assert!(!collide.status.success(), "same-scope collision should fail");
    assert!(
        String::from_utf8_lossy(&collide.stderr).contains("name collision"),
        "stderr: {}",
        String::from_utf8_lossy(&collide.stderr)
    );

    let missing = run_awarec(&dir, &["rename", "does_not_exist", "other_name"]);
    assert!(!missing.status.success(), "missing symbol should fail");

    // Files remain intact after all rejected renames
    assert_eq!(fs::read_to_string(dir.join("helper.aware")).unwrap(), helper_after);
    assert_eq!(fs::read_to_string(dir.join("main.aware")).unwrap(), main_after);

    let _ = fs::remove_dir_all(&dir);
}
