use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_add_scaffolds_embedded_lib_packs_respects_force_and_passes_check_json() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let root = env::temp_dir().join(format!("awarec_cli_add_e2e_{}", process::id()));
    let _ = fs::remove_dir_all(&root);

    // 0. Verify version is bumped to 0.43.0
    let ver_out = Command::new(bin)
        .arg("--version")
        .output()
        .expect("failed to run awarec --version");
    assert!(ver_out.status.success());
    assert_eq!(String::from_utf8_lossy(&ver_out.stdout), "awarec 0.43.0\n");

    // 1. Fresh `awarec init` directory stays lean (no `lib/` dumped by default) and prints `awarec add` tip
    let dir = root.join("proj1");
    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());
    let init_stdout = String::from_utf8_lossy(&init_out.stdout);
    assert!(
        init_stdout.contains("awarec add pool|arena|reduce|all"),
        "expected awarec init output to mention awarec add, got:\n{init_stdout}"
    );
    assert!(
        !dir.join("lib").exists(),
        "awarec init must stay lean and not create lib/ by default"
    );
    assert!(
        fs::read_to_string(dir.join("GEMINI.md"))
            .unwrap()
            .contains("awarec add pool|arena|reduce|all"),
        "expected generated GEMINI.md to mention awarec add"
    );

    // 2. `awarec add pool arena reduce` writes all three files cleanly
    let add_out = Command::new(bin)
        .args(["add", "pool", "arena", "reduce"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec add pool arena reduce");
    assert!(
        add_out.status.success(),
        "awarec add failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&add_out.stdout),
        String::from_utf8_lossy(&add_out.stderr)
    );
    let add_stdout = String::from_utf8_lossy(&add_out.stdout);
    assert!(
        add_stdout.contains("created: lib/pool/pool.aware")
            && add_stdout.contains("created: lib/arena/arena.aware")
            && add_stdout.contains("created: lib/reduce/reduce.aware"),
        "unexpected awarec add stdout:\n{add_stdout}"
    );
    for rel in [
        "lib/pool/pool.aware",
        "lib/arena/arena.aware",
        "lib/reduce/reduce.aware",
    ] {
        assert!(dir.join(rel).is_file(), "expected '{rel}' to exist");
    }

    // 3. `awarec add pool` skips overwriting an existing file; `--force` overwrites it
    let pool_path = dir.join("lib/pool/pool.aware");
    let custom_marker = "// custom local pool edits\n";
    fs::write(&pool_path, custom_marker).unwrap();

    let skip_out = Command::new(bin)
        .args(["add", "pool"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec add pool");
    assert!(skip_out.status.success());
    let skip_stdout = String::from_utf8_lossy(&skip_out.stdout);
    assert!(
        skip_stdout.contains("skipped: lib/pool/pool.aware"),
        "expected skipped message, got:\n{skip_stdout}"
    );
    assert_eq!(fs::read_to_string(&pool_path).unwrap(), custom_marker);

    let force_out = Command::new(bin)
        .args(["add", "pool", "--force"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec add pool --force");
    assert!(force_out.status.success());
    let force_stdout = String::from_utf8_lossy(&force_out.stdout);
    assert!(
        force_stdout.contains("overwrote: lib/pool/pool.aware"),
        "expected overwrote message, got:\n{force_stdout}"
    );
    let restored = fs::read_to_string(&pool_path).unwrap();
    assert!(
        restored.contains("POOL_MAX_CAP") && restored != custom_marker,
        "expected --force to restore embedded lib/pool/pool.aware"
    );

    // 4. `awarec check --json` passes with `[]` on the added modules (and runs cleanly)
    fs::write(
        dir.join("main.aware"),
        r#"import "lib/pool/pool.aware";
import "lib/arena/arena.aware";
import "lib/reduce/reduce.aware";

fn main() -> Int r [] w [OsConsole] {
    let mut p = pool::new(8);
    let sp = pool::spawn(p);
    let idx = pool::get_dense_idx(p, sp.handle);
    let h0 = pool::handle_at(p, 0);
    let kr = pool::kill(p, sp.handle);
    if (!sp.ok || sp.dense_idx != 0 || idx != 0 || h0.id != sp.handle.id || h0.gen != sp.handle.gen || !kr.ok || kr.dst_idx != kr.src_idx || pool::is_alive(p, sp.handle)) {
        return 1;
    }

    let mut a = arena::new(8);
    let mk = arena::save(a);
    let pr = arena::push(a, 7);
    let gr = arena::get(a, 0);
    if (!pr.ok || pr.index != 0 || !gr.ok || gr.value != 7 || !arena::set(a, 0, 9) || arena::remaining(a) != 7 || !arena::restore(a, mk)) {
        return 2;
    }
    arena::clear(a);

    let mut ra = arena::new_range(16);
    let rmk = arena::range_save(ra);
    let rr = arena::alloc_range(ra, 4);
    if (!rr.ok || rr.start != 0 || rr.count != 4 || arena::range_remaining(ra) != 12 || !arena::range_restore(ra, rmk)) {
        return 3;
    }
    arena::range_clear(ra);

    let mut ri = reduce::new(2);
    reduce::reset(ri, 1);
    if (reduce::slot_index(0) != 0 || !reduce::set(ri, 0, 3) || !reduce::add(ri, 1, 4)) {
        return 4;
    }
    let gi = reduce::get(ri, 1);
    let rmn = reduce::min_val(ri);
    let rmx = reduce::max_val(ri);
    if (reduce::sum(ri) != 8 || !gi.ok || gi.value != 5 || !rmn.ok || rmn.value != 3 || !rmx.ok || rmx.value != 5) {
        return 5;
    }

    let mut rf = reduce::new_float(2);
    reduce::reset_float(rf, 1.0);
    if (!reduce::set_float(rf, 0, 2.0) || !reduce::add_float(rf, 1, 3.0)) {
        return 6;
    }
    let gf = reduce::get_float(rf, 1);
    let fmn = reduce::min_val_float(rf);
    let fmx = reduce::max_val_float(rf);
    if (abs(reduce::sum_float(rf) - 6.0) > 0.001 || !gf.ok || abs(gf.value - 4.0) > 0.001 || !fmn.ok || abs(fmn.value - 2.0) > 0.001 || !fmx.ok || abs(fmx.value - 4.0) > 0.001) {
        return 7;
    }

    os_println("PASS: awarec add");
    return 0;
}
"#,
    )
    .unwrap();

    let check_out = Command::new(bin)
        .args(["check", "--json", "main.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json");
    assert!(
        check_out.status.success(),
        "check --json failed on added modules:\n{}",
        String::from_utf8_lossy(&check_out.stdout)
    );
    assert_eq!(String::from_utf8_lossy(&check_out.stdout), "[]\n");

    let run_out = Command::new(bin)
        .args(["run", "main.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run main.aware");
    assert!(
        run_out.status.success()
            && String::from_utf8_lossy(&run_out.stdout).contains("PASS: awarec add"),
        "run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );

    // 5. `awarec add all` in a second fresh directory writes all three, and unknown name fails cleanly
    let dir2 = root.join("proj2");
    fs::create_dir_all(&dir2).unwrap();
    let bad_out = Command::new(bin)
        .args(["add", "pool", "nonexistent_pack"])
        .current_dir(&dir2)
        .output()
        .expect("failed to run awarec add with unknown module");
    assert!(!bad_out.status.success());
    assert!(
        !dir2.join("lib/pool/pool.aware").exists(),
        "failed awarec add must not partially write files"
    );

    let all_out = Command::new(bin)
        .args(["add", "all"])
        .current_dir(&dir2)
        .output()
        .expect("failed to run awarec add all");
    assert!(all_out.status.success());
    for rel in [
        "lib/pool/pool.aware",
        "lib/arena/arena.aware",
        "lib/reduce/reduce.aware",
    ] {
        assert!(dir2.join(rel).is_file(), "expected '{rel}' from awarec add all");
    }

    let _ = fs::remove_dir_all(&root);
}
