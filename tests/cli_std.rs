use std::env;
use std::fs;
use std::process::{self, Command};

#[test]
fn cli_std_modules_work_with_mock_forall_ceilings_and_nested_subdir_imports() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_std_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());
    let lock_before = fs::read_to_string(dir.join("bridge.lock")).unwrap();

    // 1. std/str.aware unit + forall property tests
    let str_test = dir.join("test_std_str.aware");
    fs::write(
        &str_test,
        r#"
            import "std/str.aware";

            fn main() -> Int r [] w [] {
                assert(str::str_len("hello") == 5);
                assert(str::str_eq("abc", "abc") && !str::str_eq("abc", "abd"));
                assert(str::str_contains("aware_std", "std") && !str::str_contains("aware", "xyz"));
                assert(str::str_starts_with("std/str", "std/"));
                assert(str::str_find("abc_def", "def") == 4);
                assert(str::str_find("abc", "z") == -1);
                assert(str::str_find_from("ab_ab_ab", "ab", 0) == 0);
                assert(str::str_find_from("ab_ab_ab", "ab", 1) == 3);
                assert(str::str_find_from("ab_ab_ab", "ab", 4) == 6);
                assert(str::str_find_from("ab_ab_ab", "ab", 7) == -1);
                assert(str::str_find_from("ab_ab_ab", "ab", 8) == -1);
                assert(str::str_find_from("ab_ab_ab", "ab", -1) == -1);
                assert(str::str_find_from("ab_ab_ab", "ab", 99) == -1);
                // O(n) forward scan loop using str_find_from
                let mut scan_pos = 0;
                let mut scan_hits = 0;
                while (scan_pos >= 0) {
                    let hit = str::str_find_from("x,y,z,w", ",", scan_pos);
                    if (hit < 0) {
                        break;
                    }
                    scan_hits += 1;
                    scan_pos = hit + 1;
                }
                assert(scan_hits == 3);
                assert(str::str_is_space(32) && str::str_is_space(9) && !str::str_is_space(65));

                assert(str::str_eq(str::str_trim("  \t hello \r\n "), "hello"));
                assert(str::str_eq(str::str_trim("   \t\n  "), ""));
                assert(str::str_eq(str::str_trim("clean"), "clean"));

                let s_ok = str::str_slice("abcdef", 1, 4);
                assert(s_ok.ok && str::str_eq(s_ok.value, "bcd"));
                let s_bad1 = str::str_slice("abc", -1, 2);
                assert(!s_bad1.ok && str::str_eq(s_bad1.value, ""));
                let s_bad2 = str::str_slice("abc", 2, 1);
                assert(!s_bad2.ok && str::str_eq(s_bad2.value, ""));
                let s_bad3 = str::str_slice("abc", 0, 9);
                assert(!s_bad3.ok && str::str_eq(s_bad3.value, ""));

                let sp1 = str::str_split_first("key=val=extra", "=");
                assert(sp1.found && str::str_eq(sp1.left, "key") && str::str_eq(sp1.right, "val=extra"));
                let sp_miss = str::str_split_first("plain", ":");
                assert(!sp_miss.found && str::str_eq(sp_miss.left, "plain") && str::str_eq(sp_miss.right, ""));
                let sp_empty = str::str_split_first("plain", "");
                assert(!sp_empty.found && str::str_eq(sp_empty.left, "plain") && str::str_eq(sp_empty.right, ""));

                let sa_ok = str::str_split_at("hello", 2);
                assert(sa_ok.found && str::str_eq(sa_ok.left, "he") && str::str_eq(sa_ok.right, "llo"));
                let sa_bad = str::str_split_at("hello", 9);
                assert(!sa_bad.found && str::str_eq(sa_bad.left, "") && str::str_eq(sa_bad.right, ""));

                let pi1 = str::str_parse_int("42");
                assert(pi1.ok && pi1.value == 42);
                let pi2 = str::str_parse_int("-12345");
                assert(pi2.ok && pi2.value == -12345);
                let pi3 = str::str_parse_int("+7");
                assert(pi3.ok && pi3.value == 7);
                let pi_bad1 = str::str_parse_int("");
                assert(!pi_bad1.ok && pi_bad1.value == 0);
                let pi_bad2 = str::str_parse_int("-");
                assert(!pi_bad2.ok && pi_bad2.value == 0);
                let pi_bad3 = str::str_parse_int("12x");
                assert(!pi_bad3.ok && pi_bad3.value == 0);
                let pi_ovf = str::str_parse_int("99999999999999999999");
                assert(!pi_ovf.ok && pi_ovf.value == 0);

                let pf1 = str::str_parse_float("3.25");
                assert(pf1.ok && abs(pf1.value - 3.25) < 0.0001);
                let pf2 = str::str_parse_float("-0.5");
                assert(pf2.ok && abs(pf2.value + 0.5) < 0.0001);
                let pf3 = str::str_parse_float("+12");
                assert(pf3.ok && abs(pf3.value - 12.0) < 0.0001);
                let pf_bad1 = str::str_parse_float("");
                assert(!pf_bad1.ok && pf_bad1.value == 0.0);
                let pf_bad2 = str::str_parse_float(".");
                assert(!pf_bad2.ok && pf_bad2.value == 0.0);
                let pf_bad3 = str::str_parse_float("1.2.3");
                assert(!pf_bad3.ok && pf_bad3.value == 0.0);
                let pf_bad4 = str::str_parse_float("1.5a");
                assert(!pf_bad4.ok && pf_bad4.value == 0.0);

                // Property tests: slice bounds + trim idempotence + int round-trip
                forall (a: Int, b: Int, pad: Bool) runs = 150, seed = 3030 {
                    let sample = "aware_stdlib";
                    let n = str::str_len(sample);
                    let r = str::str_slice(sample, a, b);
                    let expected_ok = a >= 0 && b >= a && b <= n;
                    assert(r.ok == expected_ok);
                    if (r.ok) {
                        assert(str::str_len(r.value) == b - a);
                    } else {
                        assert(str::str_len(r.value) == 0);
                    }

                    brief {
                        let s_num = int_to_str(a);
                        let raw = if_pad(s_num, pad);
                        let t1 = str::str_trim(raw);
                        let t2 = str::str_trim(t1);
                        assert(str::str_eq(t1, t2));
                        assert(str::str_len(t1) <= str::str_len(raw));
                        let parsed = str::str_parse_int(t1);
                        assert(parsed.ok && parsed.value == a);
                    }
                    return true;
                }
                return 0;
            }

            fn if_pad(s: String, pad: Bool) -> String r [] w [] {
                if (pad) {
                    return "  \t" + s + "\r\n ";
                }
                return s;
            }
        "#,
    )
    .unwrap();

    let str_out = Command::new(bin)
        .args(["test", "test_std_str.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_std_str.aware");
    assert!(
        str_out.status.success(),
        "`awarec test test_std_str.aware` failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&str_out.stdout),
        String::from_utf8_lossy(&str_out.stderr)
    );

    // 2. std/vec.aware unit + capacity overflow + forall property tests
    let vec_test = dir.join("test_std_vec.aware");
    fs::write(
        &vec_test,
        r#"
            import "std/vec.aware";

            fn main() -> Int r [] w [] {
                let mut iv = vec::vec_int_new(3);
                assert(vec::vec_int_cap(iv) == 3);
                assert(vec::vec_int_len(iv) == 0);

                assert(vec::vec_int_push(iv, 10));
                assert(vec::vec_int_push(iv, 20));
                assert(vec::vec_int_push(iv, 30));
                // Explicit capacity-overflow rejection (no hidden reallocation)
                assert(!vec::vec_int_push(iv, 40));
                assert(vec::vec_int_len(iv) == 3);
                assert(vec::vec_int_contains(iv, 10));
                assert(vec::vec_int_contains(iv, 20));
                assert(vec::vec_int_contains(iv, 30));
                assert(!vec::vec_int_contains(iv, 40));

                let g1 = vec::vec_int_get(iv, 1);
                assert(g1.ok && g1.value == 20);
                let g_oob = vec::vec_int_get(iv, 3);
                assert(!g_oob.ok && g_oob.value == 0);

                assert(vec::vec_int_set(iv, 1, 99));
                assert(!vec::vec_int_set(iv, -1, 5));
                assert(!vec::vec_int_set(iv, 3, 5));
                assert(vec::vec_int_contains(iv, 99) && !vec::vec_int_contains(iv, 20));
                let g1_after = vec::vec_int_get(iv, 1);
                assert(g1_after.ok && g1_after.value == 99);

                let p1 = vec::vec_int_pop(iv);
                assert(p1.ok && p1.value == 30 && vec::vec_int_len(iv) == 2);
                assert(!vec::vec_int_contains(iv, 30));
                vec::vec_int_clear(iv);
                assert(vec::vec_int_len(iv) == 0);
                assert(!vec::vec_int_contains(iv, 10));
                let p_empty = vec::vec_int_pop(iv);
                assert(!p_empty.ok && p_empty.value == 0);

                // FloatVec coverage
                let mut fv = vec::vec_float_new(2);
                assert(vec::vec_float_cap(fv) == 2);
                assert(vec::vec_float_push(fv, 1.5));
                assert(vec::vec_float_push(fv, 2.5));
                assert(!vec::vec_float_push(fv, 3.5));
                assert(vec::vec_float_set(fv, 0, 7.25));
                let fg = vec::vec_float_get(fv, 0);
                assert(fg.ok && abs(fg.value - 7.25) < 0.0001);
                let fp = vec::vec_float_pop(fv);
                assert(fp.ok && abs(fp.value - 2.5) < 0.0001 && vec::vec_float_len(fv) == 1);
                vec::vec_float_clear(fv);
                assert(vec::vec_float_len(fv) == 0);

                // StrVec coverage: persistent Str<64> items, brief-safe push, bounds & item-cap checks
                let mut sv = vec::vec_str_new(3);
                assert(vec::vec_str_cap(sv) == 3);
                assert(vec::vec_str_len(sv) == 0);
                assert(!vec::vec_str_contains(sv, "host"));
                brief {
                    let k1 = "ho" + "st";
                    let k2 = "po" + "rt";
                    assert(vec::vec_str_push(sv, k1));
                    assert(vec::vec_str_push(sv, k2));
                }
                // Oversized item (> STR_VEC_ITEM_CAP = 64 bytes) cleanly returns false instead of crashing
                assert(!vec::vec_str_push(sv, "01234567890123456789012345678901234567890123456789012345678901234"));
                assert(vec::vec_str_len(sv) == 2);
                assert(vec::vec_str_push(sv, "mode"));
                assert(!vec::vec_str_push(sv, "extra"));
                assert(vec::vec_str_len(sv) == 3);
                assert(vec::vec_str_contains(sv, "host"));
                assert(vec::vec_str_contains(sv, "port"));
                assert(vec::vec_str_contains(sv, "mode"));
                assert(!vec::vec_str_contains(sv, "missing"));

                let sg0 = vec::vec_str_get(sv, 0);
                assert(sg0.ok && sg0.value == "host");
                let sg_oob = vec::vec_str_get(sv, 3);
                assert(!sg_oob.ok && sg_oob.value == "");

                assert(vec::vec_str_set(sv, 1, "timeout"));
                assert(!vec::vec_str_set(sv, -1, "bad"));
                assert(!vec::vec_str_set(sv, 0, "01234567890123456789012345678901234567890123456789012345678901234"));
                assert(vec::vec_str_contains(sv, "timeout") && !vec::vec_str_contains(sv, "port"));

                let sp = vec::vec_str_pop(sv);
                assert(sp.ok && sp.value == "mode" && vec::vec_str_len(sv) == 2);
                assert(!vec::vec_str_contains(sv, "mode"));
                vec::vec_str_clear(sv);
                assert(vec::vec_str_len(sv) == 0);
                assert(!vec::vec_str_contains(sv, "host"));
                let sp_empty = vec::vec_str_pop(sv);
                assert(!sp_empty.ok && sp_empty.value == "");

                // Property check: StrVec push/contains/pop with generated Strings
                forall (a: String, b: String) runs = 100, seed = 3300 {
                    let mut ks = vec::vec_str_new(2);
                    assert(vec::vec_str_cap(ks) == 2);
                    assert(vec::vec_str_push(ks, a));
                    assert(vec::vec_str_contains(ks, a));
                    assert(vec::vec_str_push(ks, b));
                    assert(vec::vec_str_contains(ks, b));
                    let popped = vec::vec_str_pop(ks);
                    assert(popped.ok && popped.value == b);
                    let first = vec::vec_str_get(ks, 0);
                    assert(first.ok && first.value == a);
                    return true;
                }

                // Property check: bounded capacity clamp & LIFO push/pop invariant
                forall (cap_req: Int, x: Int, y: Int) runs = 100, seed = 77 {
                    let mut v = vec::vec_int_new(cap_req);
                    let c = vec::vec_int_cap(v);
                    assert(c >= 0 && c <= vec::VEC_MAX_CAP);
                    let ok1 = vec::vec_int_push(v, x);
                    assert(ok1 == (c >= 1));
                    let ok2 = vec::vec_int_push(v, y);
                    assert(ok2 == (c >= 2));
                    if (ok2) {
                        let top = vec::vec_int_pop(v);
                        let prev = vec::vec_int_pop(v);
                        assert(top.ok && top.value == y);
                        assert(prev.ok && prev.value == x);
                    }
                    return true;
                }
                return 0;
            }
        "#,
    )
    .unwrap();

    let vec_out = Command::new(bin)
        .args(["test", "test_std_vec.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_std_vec.aware");
    assert!(
        vec_out.status.success(),
        "`awarec test test_std_vec.aware` failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&vec_out.stdout),
        String::from_utf8_lossy(&vec_out.stderr)
    );

    // 3. std/fs.aware deterministic tests using `mock (...)` (zero disk I/O!)
    //    placed in a nested subdirectory to also verify root-relative `std/` imports!
    let nested_dir = dir.join("examples/std_demo");
    fs::create_dir_all(&nested_dir).unwrap();
    let fs_test = nested_dir.join("test_std_fs.aware");
    fs::write(
        &fs_test,
        r#"
            import "std/fs.aware" r [OsFs] w [OsFs];
            import "std/str.aware";

            comp MockDisk {
                writes: Int,
            }

            fn fake_exists(path: String) -> Bool r [] w [] {
                return path == "virtual.txt";
            }

            fn fake_read(path: String) -> String r [] w [] {
                if (path == "virtual.txt") {
                    return "alpha=10\r\nbeta=20\ngamma=30";
                }
                return "";
            }

            fn fake_write(path: String, content: String) -> Bool r [MockDisk] w [MockDisk] {
                MockDisk[0].writes = MockDisk[0].writes + path.len() + content.len();
                return true;
            }

            fn main() -> Int r [MockDisk, OsFs] w [MockDisk, OsFs] {
                MockDisk[0].writes = 0;
                mock (fs_exists => fake_exists, fs_read => fake_read, fs_write => fake_write) {
                    assert(fs::exists("virtual.txt"));
                    assert(!fs::exists("missing.txt"));

                    let miss = fs::read_text("missing.txt");
                    assert(!miss.ok && str::str_eq(miss.content, ""));

                    let got = fs::read_text("virtual.txt");
                    assert(got.ok);
                    assert(fs::count_lines(got.content) == 3);
                    assert(fs::count_lines("") == 0);

                    let l0 = fs::next_line(got.content);
                    assert(l0.found && str::str_eq(l0.line, "alpha=10"));
                    let l1 = fs::next_line(l0.rest);
                    assert(l1.found && str::str_eq(l1.line, "beta=20"));
                    let l2 = fs::next_line(l1.rest);
                    assert(l2.found && str::str_eq(l2.line, "gamma=30") && str::str_eq(l2.rest, ""));
                    let l3 = fs::next_line(l2.rest);
                    assert(!l3.found && str::str_eq(l3.line, "") && str::str_eq(l3.rest, ""));

                    let at1 = fs::line_at(got.content, 1);
                    assert(at1.found && str::str_eq(at1.line, "beta=20") && str::str_eq(at1.rest, "gamma=30"));
                    let at_oob = fs::line_at(got.content, 5);
                    assert(!at_oob.found && str::str_eq(at_oob.line, "") && str::str_eq(at_oob.rest, ""));

                    // Index-based cursor `next_line_from`: empty, single line, LF, CRLF, trailing newline, O(n) brief loop
                    let emp = fs::next_line_from("", 0);
                    assert(!emp.found && str::str_eq(emp.line, "") && emp.next_pos == 0);
                    let neg_p = fs::next_line_from("hi", -1);
                    assert(!neg_p.found && str::str_eq(neg_p.line, "") && neg_p.next_pos == 2);

                    let solo = fs::next_line_from("single_line", 0);
                    assert(solo.found && str::str_eq(solo.line, "single_line") && solo.next_pos == 11);
                    let solo_end = fs::next_line_from("single_line", solo.next_pos);
                    assert(!solo_end.found && str::str_eq(solo_end.line, "") && solo_end.next_pos == 11);

                    // LF + trailing newline
                    let lf_text = "one\ntwo\n";
                    let lf0 = fs::next_line_from(lf_text, 0);
                    assert(lf0.found && str::str_eq(lf0.line, "one") && lf0.next_pos == 4);
                    let lf1 = fs::next_line_from(lf_text, lf0.next_pos);
                    assert(lf1.found && str::str_eq(lf1.line, "two") && lf1.next_pos == 8);
                    let lf2 = fs::next_line_from(lf_text, lf1.next_pos);
                    assert(!lf2.found && str::str_eq(lf2.line, "") && lf2.next_pos == 8);

                    // CRLF + empty lines inside a brief loop (O(n) scratch usage)
                    let crlf_text = "first\r\n\r\nthird\r\n";
                    let mut cursor = 0;
                    let mut seen_lines = 0;
                    let mut total_chars = 0;
                    while (cursor < crlf_text.len()) {
                        brief {
                            let cur = fs::next_line_from(crlf_text, cursor);
                            if (!cur.found) {
                                break;
                            }
                            if (seen_lines == 0) {
                                assert(str::str_eq(cur.line, "first"));
                            } else if (seen_lines == 1) {
                                assert(str::str_eq(cur.line, ""));
                            } else if (seen_lines == 2) {
                                assert(str::str_eq(cur.line, "third"));
                            }
                            total_chars += cur.line.len();
                            seen_lines += 1;
                            cursor = cur.next_pos;
                        }
                    }
                    assert(seen_lines == 3 && total_chars == 10);

                    let wrote = fs::write_text("out.txt", "saved");
                    assert(wrote && MockDisk[0].writes == 12);
                }
                return 0;
            }
        "#,
    )
    .unwrap();

    let fs_out = Command::new(bin)
        .args(["test", "test_std_fs.aware"])
        .current_dir(&nested_dir)
        .output()
        .expect("failed to run nested test_std_fs.aware");
    assert!(
        fs_out.status.success(),
        "`awarec test test_std_fs.aware` from nested subdir failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&fs_out.stdout),
        String::from_utf8_lossy(&fs_out.stderr)
    );

    // 4. Capability ceiling enforcement on `std/fs.aware`:
    //    `import "std/fs.aware" r [OsFs] w [];` allows `read_text` and rejects `write_text`.
    let ro_ok = dir.join("fs_ro_ok.aware");
    fs::write(
        &ro_ok,
        r#"
            import "std/fs.aware" r [OsFs] w [];

            fn main() -> Int r [OsFs] w [] {
                if (fs::exists("/nonexistent_aware_ro_check")) {
                    return 1;
                }
                return 0;
            }
        "#,
    )
    .unwrap();
    let ro_build = Command::new(bin)
        .args(["build", "--emit-c", "fs_ro_ok.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to build fs_ro_ok.aware");
    assert!(
        ro_build.status.success(),
        "read-only std/fs ceiling should allow fs::exists:\nstderr: {}",
        String::from_utf8_lossy(&ro_build.stderr)
    );
    // Tree-shaking check: unused `write_text` / `line_at` are not emitted in C11
    let ro_c = fs::read_to_string(dir.join("fs_ro_ok.c")).unwrap();
    assert!(
        !ro_c.contains("write_text") && !ro_c.contains("line_at"),
        "unused std/fs functions should be tree-shaken out of generated C11"
    );

    let ro_bad = dir.join("fs_ro_bad.aware");
    fs::write(
        &ro_bad,
        r#"
            import "std/fs.aware" r [OsFs] w [];

            fn main() -> Int r [OsFs] w [OsFs] {
                if (fs::write_text("blocked.txt", "no")) {
                    return 0;
                }
                return 1;
            }
        "#,
    )
    .unwrap();
    let ro_bad_out = Command::new(bin)
        .args(["build", "fs_ro_bad.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to check fs_ro_bad.aware");
    assert!(
        !ro_bad_out.status.success(),
        "calling fs::write_text under r [OsFs] w [] ceiling must be rejected"
    );
    let ro_bad_err = String::from_utf8_lossy(&ro_bad_out.stderr);
    assert!(
        ro_bad_err.contains("exceeds the import ceiling w []"),
        "expected import ceiling violation on stderr, got:\n{ro_bad_err}"
    );

    // 5. bridge.lock remains completely untouched
    let lock_after = fs::read_to_string(dir.join("bridge.lock")).unwrap();
    assert_eq!(lock_before, lock_after);

    // 6. v0.34.0 E2E: StrVec with only vec_str_len (no vec_str_get), brief outer assign, and nested `for _ in 0..N`
    let v034_test = dir.join("test_v034_ergonomics.aware");
    fs::write(
        &v034_test,
        r#"
            import "std/vec.aware";

            fn main() -> Int r [] w [] {
                let mut sv = vec::vec_str_new(4);
                assert(vec::vec_str_push(sv, "target_a"));
                let mut computed = 0;
                brief {
                    let tag = "hit_" + int_to_str(vec::vec_str_len(sv));
                    computed = tag.len();
                }
                assert(computed == 5);

                let mut ticks = 0;
                for _ in 0..5 {
                    for _ in 0..3 {
                        ticks += 1;
                    }
                }
                assert(ticks == 15);
                return 0;
            }
        "#,
    )
    .unwrap();
    let v034_out = Command::new(bin)
        .args(["test", "test_v034_ergonomics.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run test_v034_ergonomics.aware");
    assert!(
        v034_out.status.success(),
        "`awarec test test_v034_ergonomics.aware` failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&v034_out.stdout),
        String::from_utf8_lossy(&v034_out.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}
