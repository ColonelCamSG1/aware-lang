use std::env;
use std::fs;
use std::process::{self, Command};

fn awarec_bin() -> &'static str {
    env!("CARGO_BIN_EXE_awarec")
}

#[test]
fn cli_ext_dropin_mod_folder_run_build_lock_api_rename_and_audit() {
    let dir = env::temp_dir().join(format!("awarec_cli_ext_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");

    // 1. Scaffold project via `awarec init`.
    let init_out = Command::new(awarec_bin())
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("run awarec init");
    assert!(
        init_out.status.success(),
        "awarec init failed: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );

    // 2. Create drop-in extension `ext/greeter/` with `.aware`, `.h`, `.c`, `flags.txt`, and prebuilt `libextra.a`.
    let ext_dir = dir.join("ext").join("greeter");
    fs::create_dir_all(&ext_dir).expect("create ext/greeter");

    // Build a tiny prebuilt static library `ext/greeter/libextra.a` to verify static library auto-linking.
    let extra_c = dir.join("_extra_tmp.c");
    let extra_o = dir.join("_extra_tmp.o");
    let extra_a = ext_dir.join("libextra.a");
    fs::write(
        &extra_c,
        "#include <stdint.h>\nint64_t greeter_static_lib_add(int64_t x) { return x + 100; }\n",
    )
    .unwrap();
    let cc_obj = Command::new("gcc")
        .env("CCACHE_DISABLE", "1")
        .args(["-std=c11", "-O2", "-c"])
        .arg(&extra_c)
        .arg("-o")
        .arg(&extra_o)
        .output()
        .expect("compile static lib object");
    assert!(
        cc_obj.status.success(),
        "gcc -c failed: {}",
        String::from_utf8_lossy(&cc_obj.stderr)
    );
    let ar_out = Command::new("ar")
        .arg("rcs")
        .arg(&extra_a)
        .arg(&extra_o)
        .output()
        .expect("archive libextra.a");
    assert!(
        ar_out.status.success(),
        "ar rcs failed: {}",
        String::from_utf8_lossy(&ar_out.stderr)
    );
    let _ = fs::remove_file(&extra_c);
    let _ = fs::remove_file(&extra_o);

    fs::write(
        ext_dir.join("greeter.h"),
        r#"#ifndef GREETER_H
#define GREETER_H

#include <stddef.h>
#include <stdint.h>

#ifndef AWARE_STRING_DEFINED
#define AWARE_STRING_DEFINED
typedef struct {
    const char *ptr;
    size_t len;
} AwareString;
#endif

AwareString greeter_c_message(AwareString name);
int64_t greeter_c_score(int64_t base);

#endif
"#,
    )
    .unwrap();

    fs::write(
        ext_dir.join("greeter.c"),
        r#"#include "greeter.h"
#include <stdio.h>
#include <string.h>

#ifndef GREETER_BONUS
#define GREETER_BONUS 0
#endif

extern int64_t greeter_static_lib_add(int64_t x);

static char g_greeting_buf[128];

AwareString greeter_c_message(AwareString name) {
    int n = snprintf(
        g_greeting_buf,
        sizeof(g_greeting_buf),
        "hello_from_ext:%.*s",
        (int)name.len,
        name.ptr != NULL ? name.ptr : ""
    );
    if (n < 0) {
        n = 0;
    }
    if ((size_t)n >= sizeof(g_greeting_buf)) {
        n = (int)(sizeof(g_greeting_buf) - 1u);
    }
    AwareString out;
    out.ptr = g_greeting_buf;
    out.len = (size_t)n;
    return out;
}

int64_t greeter_c_score(int64_t base) {
    return greeter_static_lib_add(base) + (int64_t)GREETER_BONUS;
}
"#,
    )
    .unwrap();

    fs::write(
        ext_dir.join("flags.txt"),
        "# Extension build flags\n\n-DGREETER_BONUS=7 # inline comment\n",
    )
    .unwrap();

    let greeter_aware = r#"// Drop-in user extension: ext/greeter/greeter.aware
extern fn greeter_c_message(name: String) -> String r [] w [];
extern fn greeter_c_score(base: Int) -> Int r [] w [Greeter];

fn greeter_message(name: String) -> String r [] w [] {
    let msg: String = greeter_c_message(name);
    return msg;
}

fn greeter_score(base: Int) -> Int r [] w [Greeter] {
    let total: Int = greeter_c_score(base);
    return total;
}
"#;
    fs::write(ext_dir.join("greeter.aware"), greeter_aware).unwrap();

    // 3. Write main.aware importing `ext/greeter/greeter.aware`.
    fs::write(
        dir.join("main.aware"),
        r#"import "ext/greeter/greeter.aware";

fn main() -> Int r [] w [Greeter, OsConsole] {
    let msg = greeter_message("aware");
    let score = greeter_score(35);
    os_println(msg);
    os_log("ext_score", score);
    return 0;
}
"#,
    )
    .unwrap();

    // 4. `awarec run` compiles and runs seamlessly (drop-in!) and emits the exact build note.
    let run_out = Command::new(awarec_bin())
        .args(["run", "main.aware"])
        .current_dir(&dir)
        .env("CCACHE_DISABLE", "1")
        .output()
        .expect("run awarec run main.aware");
    let run_stdout = String::from_utf8_lossy(&run_out.stdout);
    let run_stderr = String::from_utf8_lossy(&run_out.stderr);
    assert!(
        run_out.status.success(),
        "awarec run failed:\nstdout:\n{run_stdout}\nstderr:\n{run_stderr}"
    );
    assert!(
        run_stdout.contains("hello_from_ext:aware"),
        "expected greeting from C, got:\n{run_stdout}"
    );
    // 35 + 100 (libextra.a) + 7 (flags.txt -DGREETER_BONUS=7) = 142
    assert!(
        run_stdout.contains("ext_score") && run_stdout.contains("142"),
        "expected score 142 from C + libextra.a + flags.txt, got:\n{run_stdout}"
    );
    assert!(
        run_stderr.contains("note: linking user extension ext/greeter (unaudited native code)"),
        "expected extension linking note on stderr, got:\n{run_stderr}"
    );

    // 5. `awarec build` also emits the note cleanly and builds a working binary.
    let build_out = Command::new(awarec_bin())
        .args(["build", "main.aware", "-o", "app_ext"])
        .current_dir(&dir)
        .env("CCACHE_DISABLE", "1")
        .output()
        .expect("run awarec build");
    let build_stdout = String::from_utf8_lossy(&build_out.stdout);
    assert!(
        build_out.status.success(),
        "awarec build failed:\nstdout:\n{build_stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&build_out.stderr)
    );
    assert!(
        build_stdout.contains("note: linking user extension ext/greeter (unaudited native code)"),
        "expected extension linking note on stdout, got:\n{build_stdout}"
    );

    // 6. `awarec lock` records `ext/greeter/greeter.aware` and its Aware exports (filtering raw externs).
    let lock_out = Command::new(awarec_bin())
        .args(["lock"])
        .current_dir(&dir)
        .output()
        .expect("run awarec lock");
    assert!(
        lock_out.status.success(),
        "awarec lock failed: {}",
        String::from_utf8_lossy(&lock_out.stderr)
    );
    let lock_txt = fs::read_to_string(dir.join("bridge.lock")).unwrap();
    assert!(
        lock_txt.contains("file ext/greeter/greeter.aware sha256="),
        "bridge.lock missing ext file:\n{lock_txt}"
    );
    assert!(
        lock_txt.contains("export greeter_message from ext/greeter/greeter.aware r=[] w=[]"),
        "bridge.lock missing greeter_message export:\n{lock_txt}"
    );
    assert!(
        lock_txt.contains("export greeter_score from ext/greeter/greeter.aware r=[] w=[Greeter]"),
        "bridge.lock missing greeter_score export:\n{lock_txt}"
    );
    assert!(
        !lock_txt.contains("greeter_c_message") && !lock_txt.contains("greeter_c_score"),
        "raw internal externs should not be exported in bridge.lock:\n{lock_txt}"
    );

    // Re-running after `awarec lock` still passes SHA-256 verification and runs cleanly.
    let run_locked = Command::new(awarec_bin())
        .args(["run", "main.aware"])
        .current_dir(&dir)
        .env("CCACHE_DISABLE", "1")
        .output()
        .expect("run locked project");
    assert!(
        run_locked.status.success(),
        "awarec run after lock failed:\n{}",
        String::from_utf8_lossy(&run_locked.stderr)
    );

    // 7. `awarec api` exposes ext signatures (both default workspace and explicit path) without raw externs.
    let api_ws = Command::new(awarec_bin())
        .args(["api"])
        .current_dir(&dir)
        .output()
        .expect("run awarec api");
    let api_ws_txt = String::from_utf8_lossy(&api_ws.stdout);
    assert!(api_ws.status.success());
    assert!(
        api_ws_txt.contains("fn greeter_message(name: String) -> String r [] w []"),
        "awarec api missing greeter_message:\n{api_ws_txt}"
    );
    assert!(
        api_ws_txt.contains("fn greeter_score(base: Int) -> Int r [] w [Greeter]"),
        "awarec api missing greeter_score:\n{api_ws_txt}"
    );
    assert!(
        !api_ws_txt.contains("greeter_c_message") && !api_ws_txt.contains("greeter_c_score"),
        "raw internal externs should be filtered from awarec api:\n{api_ws_txt}"
    );

    // 8. `awarec rename` must NEVER touch or rename files inside `ext/`.
    let rename_ext = Command::new(awarec_bin())
        .args(["rename", "greeter_message", "renamed_message"])
        .current_dir(&dir)
        .output()
        .expect("run awarec rename on ext symbol");
    assert!(
        !rename_ext.status.success(),
        "awarec rename should not rename symbols declared inside ext/"
    );
    assert_eq!(
        fs::read_to_string(ext_dir.join("greeter.aware")).unwrap(),
        greeter_aware,
        "ext/greeter/greeter.aware must remain untouched by awarec rename"
    );

    // 9. Rule 4 still enforces explicit `w [Greeter]` on callers AND rejects `extern fn` in regular files.
    fs::write(
        dir.join("bad_contract.aware"),
        r#"import "ext/greeter/greeter.aware";

fn main() -> Int r [] w [] {
    let s = greeter_score(1);
    return s;
}
"#,
    )
    .unwrap();
    let bad_contract = Command::new(awarec_bin())
        .args(["check", "--json", "bad_contract.aware"])
        .current_dir(&dir)
        .output()
        .expect("check bad contract");
    assert!(!bad_contract.status.success());
    let bad_json = String::from_utf8_lossy(&bad_contract.stdout);
    assert!(
        bad_json.contains("E0304") && bad_json.contains("Greeter"),
        "expected E0304 Greeter contract error, got:\n{bad_json}"
    );

    fs::write(
        ext_dir.join("sneaky.aware"),
        "extern fn sneaky_c() -> Int r [] w [];\nfn main() -> Int r [] w [] { return sneaky_c(); }\n",
    )
    .unwrap();
    let bad_ext_name = Command::new(awarec_bin())
        .args(["check", "--json", "ext/greeter/sneaky.aware"])
        .current_dir(&dir)
        .output()
        .expect("check non-matching ext filename");
    assert!(
        !bad_ext_name.status.success(),
        "ext/<name>/sneaky.aware must not be allowed to declare extern fn"
    );

    let _ = fs::remove_dir_all(&dir);
}
