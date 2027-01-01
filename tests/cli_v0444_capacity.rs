use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_v0444_compile_time_capacity_overrides_and_guardrails() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_v0444_cap_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    // 1. Default capacities remain unchanged:
    //    - `comp` defaults to 1024 (index 1023 ok, index 1024 skipped in `try skip`)
    //    - `lease comp` defaults to 256 (256 spawns ok, 257th returns invalid handle)
    //    - `lib/pool/pool.aware` defaults to POOL_MAX_CAP = 1024
    fs::write(
        dir.join("defaults_cap.aware"),
        r#"import "lib/pool/pool.aware";

comp DefComp {
    v: Int,
}

lease comp DefLease {
    ttl: Int,
}

fn main() -> Int r [DefComp, DefLease] w [DefComp, DefLease] {
    if (pool::POOL_MAX_CAP != 1024) {
        return 1;
    }
    let mut p = pool::new(5000);
    if (p.cap != 1024) {
        return 2;
    }
    let sp0 = pool::spawn(p);
    if (!sp0.ok || sp0.dense_idx != 0) {
        return 3;
    }

    // Default comp capacity = 1024: index 1023 succeeds, index 1024 triggers `try skip`.
    DefComp[0].v = 11;
    DefComp[1023].v = 77;
    if (DefComp[1023].v != 77) {
        return 4;
    }
    try skip (DefComp) {
        DefComp[1024].v = 99;
        DefComp[0].v = 22;
    }
    if (DefComp[0].v != 11) {
        return 5;
    }

    // Default lease comp capacity = 256: 256 spawns succeed, 257th fails.
    for _ in 0..256 {
        let h = DefLease.spawn(10);
        if alive(h) {
            h.ttl = 1;
            if (h.ttl != 1) {
                return 6;
            }
        } else {
            return 7;
        }
    }
    let extra = DefLease.spawn(10);
    if alive(extra) {
        extra.ttl = 2;
        return 8;
    } else {
        return 0;
    }
}
"#,
    )
    .unwrap();
    let def_chk = Command::new(bin)
        .args(["check", "--json", "defaults_cap.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check defaults_cap.aware");
    assert!(
        def_chk.status.success() && String::from_utf8_lossy(&def_chk.stdout).trim() == "[]",
        "defaults_cap.aware check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&def_chk.stdout),
        String::from_utf8_lossy(&def_chk.stderr)
    );
    let def_run = Command::new(bin)
        .args(["run", "defaults_cap.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run defaults_cap.aware");
    assert!(
        def_run.status.success(),
        "defaults_cap.aware failed with {:?}:\nstderr: {}",
        def_run.status.code(),
        String::from_utf8_lossy(&def_run.stderr)
    );

    // 2. Scale `comp`, `lease comp`, and `lib/pool` to 10,000 entities cleanly with zero sharding.
    fs::write(
        dir.join("scale_10k.aware"),
        r#"const BIG_CAP: Int = 10000;

import "lib/pool/pool.aware" with (POOL_MAX_CAP = BIG_CAP);

comp Pos<BIG_CAP> {
    x: Float,
    y: Float,
}

lease comp Spark<2048> {
    energy: Int,
}

fn main() -> Int r [Pos, Spark] w [Pos, Spark] {
    if (pool::POOL_MAX_CAP != 10000) {
        return 1;
    }

    let mut p = pool::new(BIG_CAP);
    if (p.cap != 10000) {
        return 2;
    }

    let mut first_handle = pool::Handle { id: -1, gen: 0 };
    let mut mid_handle = pool::Handle { id: -1, gen: 0 };
    for i in 0..BIG_CAP {
        let sp = pool::spawn(p);
        if (!sp.ok || sp.dense_idx != i) {
            return 3;
        }
        if (i == 0) {
            first_handle = sp.handle;
        }
        if (i == 5000) {
            mid_handle = sp.handle;
        }
        Pos[sp.dense_idx].x = (i as Float) * 0.5;
        Pos[sp.dense_idx].y = (i as Float) * 1.5;
    }

    // 10,001st spawn cleanly fails at compile-time capacity cap (no dynamic resize).
    let over = pool::spawn(p);
    if (over.ok) {
        return 4;
    }

    // Verify endpoints and `try skip (Pos)` honors the 10,000 capacity.
    if (Pos[9999].x != 4999.5 || Pos[9999].y != 14998.5) {
        return 5;
    }
    try skip (Pos) {
        Pos[10000].x = -1.0;
        Pos[0].x = -999.0;
    }
    if (Pos[0].x != 0.0) {
        return 6;
    }

    // Kill and swap-remove entity 5000 cleanly in the 10,000-slot pool.
    let kr = pool::kill(p, mid_handle);
    if (!kr.ok || kr.dst_idx != 5000 || kr.src_idx != 9999 || pool::is_alive(p, mid_handle)) {
        return 7;
    }
    Pos[kr.dst_idx].x = Pos[kr.src_idx].x;
    Pos[kr.dst_idx].y = Pos[kr.src_idx].y;
    if (Pos[5000].x != 4999.5 || !pool::is_alive(p, first_handle)) {
        return 8;
    }

    // Spawn 1,500 leases (> default 256) in `lease comp Spark<2048>`.
    for k in 0..1500 {
        let s = Spark.spawn(5);
        if alive(s) {
            s.energy = k + 1;
            if (s.energy != k + 1) {
                return 9;
            }
        } else {
            return 10;
        }
    }

    return 0;
}
"#,
    )
    .unwrap();
    let scale_chk = Command::new(bin)
        .args(["check", "--json", "scale_10k.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check scale_10k.aware");
    assert!(
        scale_chk.status.success() && String::from_utf8_lossy(&scale_chk.stdout).trim() == "[]",
        "scale_10k.aware check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&scale_chk.stdout),
        String::from_utf8_lossy(&scale_chk.stderr)
    );
    let scale_run = Command::new(bin)
        .args(["run", "scale_10k.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run scale_10k.aware");
    assert!(
        scale_run.status.success(),
        "scale_10k.aware failed with {:?}:\nstderr: {}",
        scale_run.status.code(),
        String::from_utf8_lossy(&scale_run.stderr)
    );

    // Verify `awarec api` displays component capacities and library constants cleanly.
    let api_out = Command::new(bin)
        .args(["api", "scale_10k.aware", "lib/pool/pool.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec api");
    assert!(api_out.status.success());
    let api_txt = String::from_utf8_lossy(&api_out.stdout);
    assert!(
        api_txt.contains("comp Pos<BIG_CAP>")
            && api_txt.contains("lease comp Spark<2048>")
            && api_txt.contains("const POOL_MAX_CAP: Int = 1024"),
        "expected awarec api to show component capacities and POOL_MAX_CAP:\n{api_txt}"
    );

    // 3. Guardrails remain strictly enforced on larger capacities:
    //    3a. Missing r/w contract on `comp Pos<10000>` -> E0303.
    fs::write(
        dir.join("bad_rw_10k.aware"),
        r#"comp Pos<10000> {
    x: Float,
}

fn main() -> Int r [] w [] {
    Pos[9999].x = 1.0;
    return (Pos[9999].x as Int);
}
"#,
    )
    .unwrap();
    let bad_rw = Command::new(bin)
        .args(["check", "--json", "bad_rw_10k.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check bad_rw_10k.aware");
    assert!(!bad_rw.status.success());
    let bad_rw_json = String::from_utf8_lossy(&bad_rw.stdout);
    assert!(
        bad_rw_json.contains(r#""code":"E0303""#),
        "expected E0303 for missing r/w contract on Pos<10000>, got:\n{bad_rw_json}"
    );

    //    3b. Invalid compile-time capacity (`const ZERO = 0`) and parallel_for comp access -> E0307.
    fs::write(
        dir.join("bad_cap_zero.aware"),
        r#"const ZERO_CAP: Int = 0;
import "lib/pool/pool.aware" with (POOL_MAX_CAP = ZERO_CAP);

fn main() -> Int r [] w [] {
    let p = pool::new(1);
    return p.cap;
}
"#,
    )
    .unwrap();
    let bad_cap = Command::new(bin)
        .args(["check", "--json", "bad_cap_zero.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check bad_cap_zero.aware");
    assert!(!bad_cap.status.success());
    let bad_cap_json = String::from_utf8_lossy(&bad_cap.stdout);
    assert!(
        bad_cap_json.contains(r#""code":"E0307""#),
        "expected E0307 for POOL_MAX_CAP = ZERO_CAP, got:\n{bad_cap_json}"
    );

    fs::write(
        dir.join("bad_par_10k.aware"),
        r#"comp Pos<10000> {
    x: Float,
}

fn main() -> Int r [Pos] w [Pos] {
    parallel_for i in 0..10000 {
        Pos[i].x = (i as Float);
    }
    return (Pos[0].x as Int);
}
"#,
    )
    .unwrap();
    let bad_par = Command::new(bin)
        .args(["check", "--json", "bad_par_10k.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check bad_par_10k.aware");
    assert!(!bad_par.status.success());
    let bad_par_json = String::from_utf8_lossy(&bad_par.stdout);
    assert!(
        bad_par_json.contains(r#""code":"E0307""#),
        "expected E0307 for comp access inside parallel_for on Pos<10000>, got:\n{bad_par_json}"
    );

    let _ = fs::remove_dir_all(&dir);
}
