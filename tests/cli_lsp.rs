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
