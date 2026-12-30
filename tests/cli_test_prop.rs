use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_test_property_based_testing_shrinking_seed_replay_and_zero_prod_overhead() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_test_prop_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());
    let lock_before = fs::read_to_string(dir.join("bridge.lock")).unwrap();

    // 1. Passing property test over Int, Float, Bool composed with `mock (...)`
    let pass_file = dir.join("prop_pass.aware");
    fs::write(
        &pass_file,
        r#"
            import "os_bridge/fs.aware";

            comp PropStubState {
                checks: Int,
            }

            fn fake_exists(path: String) -> Bool r [PropStubState] w [PropStubState] {
                PropStubState[0].checks = PropStubState[0].checks + path.len();
                return true;
            }

            fn main() -> Int r [PropStubState, OsFs] w [PropStubState] {
                PropStubState[0].checks = 0;
                forall (a: Int, b: Int, f: Float, flag: Bool) runs = 120 {
                    assert(a + b == b + a, "addition must commute");
                    mock (fs_exists => fake_exists) {
                        if (flag && !fs_exists("ok")) {
                            return false;
                        }
                    }
                    return (f - f) == 0.0;
                }
                if (PropStubState[0].checks <= 0) {
                    return 1;
                }
                return 0;
            }
        "#,
    )
    .unwrap();

    let pass_run = Command::new(bin)
        .args(["test", "prop_pass.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to execute `awarec test prop_pass.aware`");
    assert!(
        pass_run.status.success(),
        "`awarec test prop_pass.aware` failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&pass_run.stdout),
        String::from_utf8_lossy(&pass_run.stderr)
    );

    // 2. Failing property confirms shrinking finds exact minimal counterexample
    // 3. Replaying with `--seed=<S>` reproduces the exact same counterexample and output
    let fail_file = dir.join("prop_fail.aware");
    fs::write(
        &fail_file,
        r#"
            fn main() -> Int r [] w [] {
                forall (x: Int, y: Int, flag: Bool) runs = 200 {
                    if (flag && x + y >= 100) {
                        fail "sum exceeded threshold";
                    }
                    return true;
                }
                return 0;
            }
        "#,
    )
    .unwrap();

    let fail_run_1 = Command::new(bin)
        .args(["test", "--seed=424242", "prop_fail.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to execute first failing `awarec test --seed=424242`");
    assert!(
        !fail_run_1.status.success(),
        "failing property test must exit non-zero"
    );
    let stderr1 = String::from_utf8_lossy(&fail_run_1.stderr);
    assert!(
        stderr1.contains("seed=424242")
            && stderr1.contains("reason:   sum exceeded threshold")
            && stderr1.contains("original: x = 97, y = 13, flag = true")
            && stderr1.contains("shrunk:   x = 87, y = 13, flag = true")
            && stderr1.contains("replay:   awarec test --seed=424242"),
        "expected deterministic Pareto-minimal shrunk counterexample (x=87, y=13, flag=true), got:\n{stderr1}"
    );

    let fail_run_2 = Command::new(bin)
        .args(["test", "prop_fail.aware", "--seed=424242"])
        .current_dir(&dir)
        .output()
        .expect("failed to replay failing property with --seed=424242");
    assert!(!fail_run_2.status.success());
    assert_eq!(
        fail_run_1.stderr, fail_run_2.stderr,
        "replaying with `--seed=424242` must reproduce the exact same failure report"
    );

    // 3b. Threshold property `x < 50` shrinks unrelated params to 0/false and x to exact 50
    let thresh_file = dir.join("prop_thresh.aware");
    fs::write(
        &thresh_file,
        r#"
            fn main() -> Int r [] w [] {
                forall (x: Int, y: Int, b: Bool) runs = 200 {
                    if (b && y == 99999999) {
                        return true;
                    }
                    return x < 50;
                }
                return 0;
            }
        "#,
    )
    .unwrap();
    let thresh_run = Command::new(bin)
        .args(["test", "--seed=9001", "prop_thresh.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to execute `awarec test --seed=9001 prop_thresh.aware`");
    assert!(!thresh_run.status.success());
    let thresh_stderr = String::from_utf8_lossy(&thresh_run.stderr);
    assert!(
        thresh_stderr.contains("seed=9001")
            && thresh_stderr.contains("reason:   returned false")
            && thresh_stderr.contains("shrunk:   x = 50, y = 0, b = false")
            && thresh_stderr.contains("replay:   awarec test --seed=9001"),
        "expected minimal shrunk counterexample (x=50, y=0, b=false), got:\n{thresh_stderr}"
    );

    // 4. Non-test builds (`awarec run` and `awarec build`) reject `forall (...)`
    for sub in ["run", "build"] {
        let non_test = Command::new(bin)
            .args([sub, "prop_pass.aware"])
            .current_dir(&dir)
            .output()
            .expect("failed to execute non-test awarec");
        assert!(
            !non_test.status.success(),
            "`awarec {sub}` must reject `forall (...)` in non-test builds"
        );
        let err = String::from_utf8_lossy(&non_test.stderr);
        assert!(
            err.contains("awarec test") && err.contains("--test"),
            "expected test-mode guidance for `awarec {sub}`, got:\n{err}"
        );
    }

    // Production build emits zero PRNG / shrinker code
    let prod_file = dir.join("prod_clean.aware");
    fs::write(
        &prod_file,
        r#"
            fn square(n: Int) -> Int r [] w [] {
                return n * n;
            }
            fn main() -> Int r [] w [] {
                return square(4) - 16;
            }
        "#,
    )
    .unwrap();
    let prod_build = Command::new(bin)
        .args(["build", "--emit-c", "prod_clean.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to build production file");
    assert!(
        prod_build.status.success(),
        "production build failed: {}",
        String::from_utf8_lossy(&prod_build.stderr)
    );
    let prod_c = fs::read_to_string(dir.join("prod_clean.c")).unwrap();
    assert!(
        !prod_c.contains("aware_prop_") && !prod_c.contains("splitmix64"),
        "production C11 must emit zero PRNG or shrinker code"
    );

    // 5. bridge.lock remains completely untouched
    let lock_after = fs::read_to_string(dir.join("bridge.lock")).unwrap();
    assert_eq!(lock_before, lock_after);

    let _ = fs::remove_dir_all(&dir);
}
