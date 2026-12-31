use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::process::{self, Command, Stdio};

fn lsp_frame(body: &str) -> String {
    format!("Content-Length: {}\r\n\r\n{}", body.len(), body)
}

fn read_frame<R: BufRead>(reader: &mut R) -> Option<String> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    let mut saw_header = false;
    loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("read header line");
        if n == 0 {
            if !saw_header {
                return None;
            }
            panic!("unexpected EOF inside LSP headers");
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            if saw_header {
                break;
            }
            continue;
        }
        saw_header = true;
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = Some(v.trim().parse::<usize>().expect("valid Content-Length"));
            }
        }
    }
    let len = content_length.expect("missing Content-Length header");
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).expect("read LSP body");
    Some(String::from_utf8(buf).expect("UTF-8 LSP body"))
}

#[test]
fn cli_check_json_emits_structured_diagnostics_and_clean_exit() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_check_json_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    // 1. Clean file: exit 0, stdout is `[]\n`, stderr is empty, no binary emitted
    let clean_out = Command::new(bin)
        .args(["check", "--json", "main.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on clean file");
    assert!(
        clean_out.status.success(),
        "expected exit 0 for clean main.aware, stderr={}",
        String::from_utf8_lossy(&clean_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&clean_out.stdout), "[]\n");
    assert!(
        clean_out.stderr.is_empty(),
        "expected empty stderr, got: {}",
        String::from_utf8_lossy(&clean_out.stderr)
    );
    assert!(
        !dir.join("main").exists() && !dir.join("main.exe").exists(),
        "awarec check must not emit a binary"
    );

    // 2. Human-readable `awarec check` on clean file also succeeds without emitting a binary
    let human_out = Command::new(bin)
        .args(["check", "main.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check");
    assert!(human_out.status.success());
    assert!(String::from_utf8_lossy(&human_out.stdout).contains("passed Stages 1-3 cleanly"));

    // 3. Real E0302 audit error: non-zero exit, structured JSON array with all required fields
    let bad_e0302 = dir.join("bad_e0302.aware");
    fs::write(
        &bad_e0302,
        "fn main() -> Int r [] w [] {\n    let unused_val = 42;\n    return 0;\n}\n",
    )
    .unwrap();
    let e0302_out = Command::new(bin)
        .args(["check", "--json", "bad_e0302.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on E0302 file");
    assert!(!e0302_out.status.success(), "expected non-zero exit on E0302");
    assert!(
        e0302_out.stderr.is_empty(),
        "expected empty stderr for --json mode, got: {}",
        String::from_utf8_lossy(&e0302_out.stderr)
    );
    let e0302_stdout = String::from_utf8_lossy(&e0302_out.stdout);
    assert!(
        e0302_stdout.starts_with("[\n")
            && e0302_stdout.ends_with("]\n")
            && e0302_stdout.contains(r#""file":"bad_e0302.aware""#)
            && e0302_stdout.contains(r#""line":2"#)
            && e0302_stdout.contains(r#""column":5"#)
            && e0302_stdout.contains(r#""end_line":2"#)
            && e0302_stdout.contains(r#""end_column":25"#)
            && e0302_stdout.contains(r#""severity":"error""#)
            && e0302_stdout.contains(r#""code":"E0302""#)
            && e0302_stdout.contains(r#""message":"unread variable 'unused_val' in function 'main'""#),
        "unexpected E0302 JSON diagnostic:\n{e0302_stdout}"
    );

    // 4. Parse error (E0201): non-zero exit, structured JSON diagnostic
    let bad_parse = dir.join("bad_parse.aware");
    fs::write(
        &bad_parse,
        "fn main() -> Int r [] w [] {\n    return 0\n}\n",
    )
    .unwrap();
    let parse_out = Command::new(bin)
        .args(["check", "--json", "bad_parse.aware"])
        .current_dir(&dir)
        .output()
        .expect("failed to run awarec check --json on parse error file");
    assert!(!parse_out.status.success(), "expected non-zero exit on E0201");
    let parse_stdout = String::from_utf8_lossy(&parse_out.stdout);
    assert!(
        parse_stdout.contains(r#""file":"bad_parse.aware""#)
            && parse_stdout.contains(r#""line":3"#)
            && parse_stdout.contains(r#""column":1"#)
            && parse_stdout.contains(r#""end_line":3"#)
            && parse_stdout.contains(r#""end_column":2"#)
            && parse_stdout.contains(r#""severity":"error""#)
            && parse_stdout.contains(r#""code":"E0201""#),
        "unexpected E0201 JSON diagnostic:\n{parse_stdout}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_lsp_stdio_smoke_initialize_open_change_shutdown_exit() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_lsp_smoke_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    let doc_path = dir.join("main.aware");
    let doc_uri = format!("file://{}", doc_path.display().to_string().replace('\\', "/"));

    let bad_src = "fn main() -> Int r [] w [] {\n    let unused_val = 42;\n    return 0;\n}\n";
    let fixed_src = "fn main() -> Int r [] w [] {\n    let used_val = 42;\n    return used_val - 42;\n}\n";

    let mut script = String::new();
    script.push_str(&lsp_frame(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":null,"capabilities":{}}}"#,
    ));
    script.push_str(&lsp_frame(
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
    ));
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{doc_uri}","languageId":"aware","version":1,"text":"{}"}}}}}}"#,
        bad_src.replace('\n', "\\n"),
    )));
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{doc_uri}","version":2}},"contentChanges":[{{"text":"{}"}}]}}}}"#,
        fixed_src.replace('\n', "\\n"),
    )));
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didSave","params":{{"textDocument":{{"uri":"{doc_uri}"}},"text":"{}"}}}}"#,
        fixed_src.replace('\n', "\\n"),
    )));
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didClose","params":{{"textDocument":{{"uri":"{doc_uri}"}}}}}}"#
    )));
    script.push_str(&lsp_frame(
        r#"{"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}"#,
    ));
    script.push_str(&lsp_frame(
        r#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
    ));

    let mut child = Command::new(bin)
        .arg("lsp")
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn awarec lsp");

    {
        let mut stdin = child.stdin.take().expect("stdin pipe");
        stdin
            .write_all(script.as_bytes())
            .expect("write LSP session script");
    }

    let output = child.wait_with_output().expect("wait for awarec lsp");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "expected awarec lsp exit code 0, got {:?}, stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "expected clean stderr from awarec lsp, got:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut reader = BufReader::new(Cursor::new(output.stdout));
    let mut frames = Vec::new();
    while let Some(body) = read_frame(&mut reader) {
        frames.push(body);
    }

    // 1. initialize response
    // 2. didOpen publishDiagnostics (E0302)
    // 3. didChange publishDiagnostics (empty)
    // 4. didSave publishDiagnostics (empty)
    // 5. didClose publishDiagnostics (empty)
    // 6. shutdown response
    assert_eq!(frames.len(), 6, "expected 6 LSP frames, got:\n{frames:#?}");

    assert!(
        frames[0].contains(r#""id":1"#)
            && frames[0].contains(r#""textDocumentSync":1"#)
            && frames[0].contains(r#""diagnosticProvider""#)
            && frames[0].contains(r#""name":"awarec-lsp""#),
        "unexpected initialize response:\n{}",
        frames[0]
    );

    assert!(
        frames[1].contains(r#""method":"textDocument/publishDiagnostics""#)
            && frames[1].contains(&format!(r#""uri":"{doc_uri}""#))
            && frames[1].contains(r#""code":"E0302""#)
            && frames[1].contains(r#""severity":1"#)
            && frames[1].contains(r#""source":"awarec""#)
            && frames[1].contains(r#""start":{"line":1,"character":4}"#)
            && frames[1].contains(r#""end":{"line":1,"character":24}"#)
            && frames[1].contains("unused_val"),
        "unexpected didOpen diagnostics payload:\n{}",
        frames[1]
    );

    assert!(
        frames[2].contains(r#""method":"textDocument/publishDiagnostics""#)
            && frames[2].contains(&format!(r#""uri":"{doc_uri}""#))
            && frames[2].contains(r#""diagnostics":[]"#),
        "expected empty diagnostics after didChange fix:\n{}",
        frames[2]
    );

    assert!(
        frames[3].contains(r#""method":"textDocument/publishDiagnostics""#)
            && frames[3].contains(r#""diagnostics":[]"#),
        "expected empty diagnostics after didSave:\n{}",
        frames[3]
    );

    assert!(
        frames[4].contains(r#""method":"textDocument/publishDiagnostics""#)
            && frames[4].contains(r#""diagnostics":[]"#),
        "expected empty diagnostics after didClose:\n{}",
        frames[4]
    );

    assert!(
        frames[5].contains(r#""id":2"#) && frames[5].contains(r#""result":null"#),
        "unexpected shutdown response:\n{}",
        frames[5]
    );
}

#[test]
fn cli_lsp_hover_completion_rename_and_invalid_rename() {
    let bin = env!("CARGO_BIN_EXE_awarec");
    let dir = env::temp_dir().join(format!("awarec_cli_lsp_symbols_{}", process::id()));
    let _ = fs::remove_dir_all(&dir);

    let init_out = Command::new(bin)
        .args(["init", dir.to_str().unwrap()])
        .output()
        .expect("failed to run awarec init");
    assert!(init_out.status.success());

    let helper_path = dir.join("helper.aware");
    let main_path = dir.join("main.aware");
    let helper_uri = format!("file://{}", helper_path.display().to_string().replace('\\', "/"));
    let main_uri = format!("file://{}", main_path.display().to_string().replace('\\', "/"));

    let helper_src = concat!(
        "// comment mentioning old_calc\n",
        "fn existing_fn(v: Int) -> Int r [] w [] {\n",
        "    return v + 1;\n",
        "}\n",
        "fn old_calc(x: Int) -> Int r [] w [] {\n",
        "    let tag = \"old_calc\";\n",
        "    return existing_fn(x + tag.len());\n",
        "}\n",
    );
    let main_src = concat!(
        "import \"helper.aware\";\n",
        "import \"std/rng.aware\";\n",
        "import \"os_bridge/audio.aware\";\n",
        "const MAX_PTS: Int = 100;\n",
        "comp Score {\n",
        "    total: Int,\n",
        "}\n",
        "struct Stats {\n",
        "    pts: Int,\n",
        "}\n",
        "enum Mode {\n",
        "    Idle,\n",
        "    Active(Int),\n",
        "}\n",
        "fn main() -> Int r [Score] w [Score, Audio] {\n",
        "    let r0 = rng::rng_new(42);\n",
        "    let v = helper::old_calc(r0.state);\n",
        "    let st = Stats { pts: v + MAX_PTS };\n",
        "    let m = Mode::Active(st.pts);\n",
        "    let snd = audio_play(0, 1.0, false);\n",
        "    match m {\n",
        "        Mode::Idle => { Score[0].total = snd; },\n",
        "        Mode::Active(n) => { Score[0].total = n + snd; },\n",
        "    }\n",
        "    return Score[0].total;\n",
        "}\n",
    );

    // Write helper.aware & main.aware to disk so import resolution finds them
    fs::write(&helper_path, helper_src).unwrap();
    fs::write(&main_path, main_src).unwrap();

    let esc = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
    };

    let mut script = String::new();
    // id=1: initialize
    script.push_str(&lsp_frame(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":null,"capabilities":{}}}"#,
    ));
    script.push_str(&lsp_frame(
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
    ));
    // didOpen helper.aware and main.aware (each emits publishDiagnostics)
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{helper_uri}","languageId":"aware","version":1,"text":"{}"}}}}}}"#,
        esc(helper_src),
    )));
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{main_uri}","languageId":"aware","version":1,"text":"{}"}}}}}}"#,
        esc(main_src),
    )));
    // id=2: hover on `old_calc` in `let v = helper::old_calc(r0.state);` (line 16, col 22)
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":16,"character":22}}}}}}"#,
    )));
    // id=3: hover on `audio_play` (line 19, col 16)
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":3,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":19,"character":16}}}}}}"#,
    )));
    // id=4: hover on `Stats` (line 17, col 14)
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":4,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":17,"character":14}}}}}}"#,
    )));
    // id=5: hover on `Mode` (line 10, col 6)
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":5,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":10,"character":6}}}}}}"#,
    )));
    // id=6: hover on whitespace (line 15, col 0) -> null
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":6,"method":"textDocument/hover","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":15,"character":0}}}}}}"#,
    )));
    // id=7: general completion (line 15, col 4)
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":7,"method":"textDocument/completion","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":15,"character":4}}}}}}"#,
    )));
    // id=8: qualified `rng::` completion (line 15, col 18 = right after `rng::`)
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":8,"method":"textDocument/completion","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":15,"character":18}}}}}}"#,
    )));
    // id=9: dot `.` field completion (line 18, col 28 = right after `st.`)
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":9,"method":"textDocument/completion","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":18,"character":28}}}}}}"#,
    )));
    // id=10: valid rename of `old_calc` -> `new_calc` at line 16, col 22 in main.aware
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":10,"method":"textDocument/rename","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":16,"character":22}},"newName":"new_calc"}}}}"#,
    )));
    // id=11: invalid rename to keyword `fn`
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":11,"method":"textDocument/rename","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":16,"character":22}},"newName":"fn"}}}}"#,
    )));
    // id=12: invalid rename colliding with `existing_fn` in helper.aware
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":12,"method":"textDocument/rename","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":16,"character":22}},"newName":"existing_fn"}}}}"#,
    )));
    // id=13: invalid rename with malformed identifier `9bad`
    script.push_str(&lsp_frame(&format!(
        r#"{{"jsonrpc":"2.0","id":13,"method":"textDocument/rename","params":{{"textDocument":{{"uri":"{main_uri}"}},"position":{{"line":16,"character":22}},"newName":"9bad"}}}}"#,
    )));
    // id=14: shutdown + exit
    script.push_str(&lsp_frame(
        r#"{"jsonrpc":"2.0","id":14,"method":"shutdown","params":null}"#,
    ));
    script.push_str(&lsp_frame(
        r#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
    ));

    let mut child = Command::new(bin)
        .arg("lsp")
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn awarec lsp");

    {
        let mut stdin = child.stdin.take().expect("stdin pipe");
        stdin
            .write_all(script.as_bytes())
            .expect("write LSP session script");
    }

    let output = child.wait_with_output().expect("wait for awarec lsp");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "awarec lsp exited with {:?}, stderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "expected empty stderr, got:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut reader = BufReader::new(Cursor::new(output.stdout));
    let mut frames = Vec::new();
    while let Some(body) = read_frame(&mut reader) {
        frames.push(body);
    }

    let by_id = |id: u32| -> &str {
        let needle = format!(r#""id":{id},"#);
        frames
            .iter()
            .find(|f| f.contains(&needle))
            .map(String::as_str)
            .unwrap_or_else(|| panic!("missing response for id={id} in frames:\n{frames:#?}"))
    };

    // 1. Capabilities advertised on initialize
    let init_resp = by_id(1);
    assert!(
        init_resp.contains(r#""hoverProvider":true"#)
            && init_resp.contains(r#""renameProvider":true"#)
            && init_resp.contains(r#""completionProvider":{"triggerCharacters":[".",":"]}"#),
        "missing expected capabilities in initialize response:\n{init_resp}"
    );

    // 2. Hover responses
    let hover_calc = by_id(2);
    assert!(
        hover_calc.contains(r#""kind":"markdown""#)
            && hover_calc.contains("fn old_calc(x: Int) -> Int r [] w []"),
        "unexpected hover for helper::old_calc:\n{hover_calc}"
    );
    let hover_audio = by_id(3);
    assert!(
        hover_audio.contains("fn audio_play(handle: Int, volume: Float, looping: Bool) -> Int r [] w [Audio]"),
        "unexpected hover for audio_play:\n{hover_audio}"
    );
    let hover_struct = by_id(4);
    assert!(
        hover_struct.contains("struct Stats { pts: Int }"),
        "unexpected hover for Stats:\n{hover_struct}"
    );
    let hover_enum = by_id(5);
    assert!(
        hover_enum.contains("enum Mode { Idle, Active(Int) }"),
        "unexpected hover for Mode:\n{hover_enum}"
    );
    let hover_none = by_id(6);
    assert!(
        hover_none.contains(r#""result":null"#),
        "expected null hover on whitespace:\n{hover_none}"
    );

    // 3. Completion responses
    let comp_general = by_id(7);
    assert!(
        comp_general.contains(r#""label":"Stats""#)
            && comp_general.contains(r#""label":"Score""#)
            && comp_general.contains(r#""label":"Mode""#)
            && comp_general.contains(r#""label":"MAX_PTS""#)
            && comp_general.contains(r#""label":"pts""#)
            && comp_general.contains(r#""label":"audio_play""#)
            && comp_general.contains(r#""label":"helper::old_calc""#)
            && comp_general.contains(r#""label":"rng::rng_new""#)
            && comp_general.contains(r#""insertText":"#)
            && comp_general.contains(r#""detail":"#),
        "missing expected general completions:\n{comp_general}"
    );
    let comp_rng = by_id(8);
    assert!(
        comp_rng.contains(r#""label":"rng_new""#)
            && comp_rng.contains(r#""label":"rng_float""#)
            && comp_rng.contains(r#""label":"Rng""#)
            && !comp_rng.contains(r#""label":"rng::rng_new""#),
        "unexpected rng:: completions:\n{comp_rng}"
    );
    let comp_dot = by_id(9);
    assert!(
        comp_dot.contains(r#""label":"pts""#)
            && comp_dot.contains(r#""detail":"Stats.pts: Int""#),
        "unexpected dot completions:\n{comp_dot}"
    );

    // 4. Valid WorkspaceEdit rename across both files
    let rename_ok = by_id(10);
    assert!(
        rename_ok.contains(r#""changes":{"#)
            && rename_ok.contains(&format!(r#""{helper_uri}":"#))
            && rename_ok.contains(&format!(r#""{main_uri}":"#))
            && rename_ok.contains(r#""newText":"new_calc""#)
            && rename_ok.contains(r#""start":{"line":4,"character":3},"end":{"line":4,"character":11}"#)
            && rename_ok.contains(r#""start":{"line":16,"character":20},"end":{"line":16,"character":28}"#),
        "unexpected WorkspaceEdit for rename:\n{rename_ok}"
    );
    assert_eq!(
        rename_ok.matches(r#""newText":"new_calc""#).count(),
        2,
        "expected exactly 2 TextEdits (decl + call), not comments/strings:\n{rename_ok}"
    );

    // 5. Invalid rename rejections return clean LSP errors
    let rename_kw = by_id(11);
    assert!(
        rename_kw.contains(r#""error":{"code":-32602"#) && rename_kw.contains("reserved keyword"),
        "expected keyword error:\n{rename_kw}"
    );
    let rename_col = by_id(12);
    assert!(
        rename_col.contains(r#""error":{"code":-32602"#) && rename_col.contains("name collision"),
        "expected collision error:\n{rename_col}"
    );
    let rename_bad = by_id(13);
    assert!(
        rename_bad.contains(r#""error":{"code":-32602"#)
            && rename_bad.contains("invalid target identifier"),
        "expected invalid identifier error:\n{rename_bad}"
    );

    // 6. Clean shutdown
    let shutdown_resp = by_id(14);
    assert!(
        shutdown_resp.contains(r#""result":null"#),
        "unexpected shutdown response:\n{shutdown_resp}"
    );
}
