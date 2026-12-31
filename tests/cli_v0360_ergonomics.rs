use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_v0360_bitwise_math_rng_and_conversions_compile_and_execute() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_v0360_ergo_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());
    assert!(
        dir.join("std/rng.aware").is_file(),
        "awarec init must scaffold std/rng.aware"
    );

    let app_path = dir.join("ergo.aware");
    fs::write(
        &app_path,
        r#"import "std/rng.aware";
import "std/str.aware";

fn approx(a: Float, b: Float) -> Bool r [] w [] {
    return abs(a - b) < 0.0001;
}

fn main() -> Int r [] w [OsConsole] {
    // 1. Bitwise operators (&, |, ^, ~, <<, >>) + shift-count masking safety
    let mask = (1 << 4) | (1 << 2);
    let cleared = mask & (~(1 << 2));
    let xored = mask ^ 20;
    let inv_zero = ~0;
    let inv_five = ~5;
    let shl_wrap = 1 << 64;
    let shl_neg = 1 << -63;
    let shr_wrap = 16 >> 66;
    let shr_logical = (-1) >> 63;
    let bit_ok = (mask == 20)
        && (cleared == 16)
        && (xored == 0)
        && (inv_zero == -1)
        && (inv_five == -6)
        && (shl_wrap == 1)
        && (shl_neg == 2)
        && (shr_wrap == 4)
        && (shr_logical == 1);
    if (!bit_ok) {
        os_log("bit_fail", 1);
        return 1;
    }

    // 2. Remaining 9 pure math intrinsics + to_float / to_int
    let math_ok = approx(ceil(2.1), 3.0)
        && approx(ceil(-2.9), -2.0)
        && approx(round(2.6), 3.0)
        && approx(round(-2.6), -3.0)
        && approx(trunc(2.9), 2.0)
        && approx(trunc(-2.9), -2.0)
        && approx(pow(2.0, 10.0), 1024.0)
        && approx(fmod(7.5, 2.0), 1.5)
        && approx(asin(1.0), 1.5707963)
        && approx(acos(0.0), 1.5707963)
        && approx(log(exp(2.5)), 2.5)
        && approx(to_float(42), 42.0)
        && (to_int(3.9) == 3)
        && (to_int(-3.9) == -3);
    if (!math_ok) {
        os_log("math_fail", 1);
        return 2;
    }

    // 3. std/rng.aware determinism, seed==0 safety, distinct seeds, range & float bounds
    let mut r1 = rng::rng_new(1337);
    let mut r2 = rng::rng_new(1337);
    let mut r3 = rng::rng_new(1338);
    let mut r0 = rng::rng_new(0);
    let mut diff_count = 0;
    for _ in 0..32 {
        let s1 = rng::rng_next_int(r1);
        let s2 = rng::rng_next_int(r2);
        let s3 = rng::rng_next_u64(r3);
        let s0 = rng::rng_next_int(r0);
        r1 = s1.rng;
        r2 = s2.rng;
        r3 = s3.rng;
        r0 = s0.rng;
        if (s1.value != s2.value) {
            os_log("rng_nondet", 1);
            return 3;
        }
        if (s0.value == 0) {
            os_log("rng_zero_stall", 1);
            return 4;
        }
        if (s1.value != s3.value) {
            diff_count += 1;
        }
    }
    if (diff_count < 28) {
        os_log("rng_diff_low", diff_count);
        return 5;
    }
    for _ in 0..64 {
        let rr = rng::rng_range(r1, -5, 10);
        r1 = rr.rng;
        if (rr.value < -5 || rr.value >= 10) {
            os_log("rng_range_oob", rr.value);
            return 6;
        }
        let rf = rng::rng_float(r1);
        r1 = rf.rng;
        if (rf.value < 0.0 || rf.value >= 1.0) {
            os_log("rng_float_oob", 1);
            return 7;
        }
    }
    let degenerate = rng::rng_range(r1, 7, 7);
    if (degenerate.value != 7 || degenerate.rng.state == 0) {
        os_log("rng_degen_fail", degenerate.value);
        return 8;
    }

    // 4. str::parse_int / str::parse_float valid, signed, zero, and malformed inputs
    let pi_pos = str::parse_int("+42");
    let pi_neg = str::parse_int("-99");
    let pi_zero = str::parse_int("0");
    let pi_bad1 = str::parse_int("12abc");
    let pi_bad2 = str::parse_int("");
    let pi_bad3 = str::parse_int("-");
    let pf_pos = str::parse_float("+3.5");
    let pf_neg = str::parse_float("-0.25");
    let pf_zero = str::parse_float("0.0");
    let pf_bad1 = str::parse_float("1.2.3");
    let pf_bad2 = str::parse_float(".");
    let pf_bad3 = str::parse_float("nan");
    let parse_ok = pi_pos.ok && pi_pos.value == 42
        && pi_neg.ok && pi_neg.value == -99
        && pi_zero.ok && pi_zero.value == 0
        && !pi_bad1.ok && !pi_bad2.ok && !pi_bad3.ok
        && pf_pos.ok && approx(pf_pos.value, 3.5)
        && pf_neg.ok && approx(pf_neg.value, -0.25)
        && pf_zero.ok && approx(pf_zero.value, 0.0)
        && !pf_bad1.ok && !pf_bad2.ok && !pf_bad3.ok;
    if (!parse_ok) {
        os_log("parse_fail", 1);
        return 9;
    }

    os_log("v0360_all_ok", 1);
    return 0;
}
"#,
    )
    .unwrap();

    let run_out = Command::new(bin)
        .args(["run", "ergo.aware"])
        .current_dir(&dir)
        .env("CCACHE_DISABLE", "1")
        .output()
        .expect("failed to execute awarec run ergo.aware");
    assert!(
        run_out.status.success(),
        "ergo.aware failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run_out.stdout).contains("[aware] v0360_all_ok: 1"),
        "unexpected stdout:\n{}",
        String::from_utf8_lossy(&run_out.stdout)
    );

    // 5. Type-error rejection for bitwise NOT on Float, binary bitwise on Float, and bad math args
    let bad_types = dir.join("bad_types.aware");
    fs::write(
        &bad_types,
        r#"fn main() -> Int r [] w [] {
    let a = ~3.5;
    let b = 1.0 & 2;
    let c = pow(2, 3.0);
    let d = ceil(5);
    let e = to_float(1.5);
    let f = to_int(7);
    if (a == 0 && b == 0 && c > 0.0 && d > 0.0 && e > 0.0 && f == 0) {
        return 1;
    }
    return 0;
}
"#,
    )
    .unwrap();
    let check_out = Command::new(bin)
        .args(["check", "--json", "bad_types.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on bad_types.aware");
    assert!(!check_out.status.success());
    let json = String::from_utf8_lossy(&check_out.stdout);
    assert!(
        json.contains("bitwise NOT '~' requires an 'Int' operand")
            && json.contains("bitwise operator requires 'Int' operands")
            && json.contains("type mismatch in 'pow(...)' argument 1: expected 'Float', found 'Int'")
            && json.contains("type mismatch in 'ceil(...)': expected 'Float', found 'Int'")
            && json.contains("type mismatch in 'to_float(...)': expected 'Int', found 'Float'")
            && json.contains("type mismatch in 'to_int(...)': expected 'Float', found 'Int'"),
        "expected all 6 type-safety diagnostics, got:\n{json}"
    );

    let _ = fs::remove_dir_all(&dir);
}
