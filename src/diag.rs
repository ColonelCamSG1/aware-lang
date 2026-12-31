use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use crate::audit::{audit_project_file_with_options, find_project_root_for};
use crate::lexer::{Lexer, Span};
use crate::parser::Parser;

/// A plain, structured compiler diagnostic (no ANSI escape codes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic<'a> {
    pub code: &'a str,
    pub message: &'a str,
    pub file: &'a str,
    pub span: Option<Span>,
    pub help: Option<&'a str>,
}

/// Formats a single diagnostic with stable error code, `file:line:col`,
/// offending source line with `^^^` caret underline, and optional `help:` lines.
pub fn format_diagnostic(diag: &Diagnostic<'_>, source: Option<&str>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "error[{}]: {}", diag.code, diag.message);

    match diag.span {
        Some(span) if span.line > 0 && span.col > 0 => {
            let _ = writeln!(out, " --> {}:{}:{}", diag.file, span.line, span.col);
            if let Some(src) = source {
                if let Some(snippet) = render_source_snippet(src, span) {
                    out.push_str(&snippet);
                }
            }
        }
        _ => {
            let _ = writeln!(out, " --> {}", diag.file);
        }
    }

    if let Some(help) = diag.help {
        let mut lines = help.lines();
        if let Some(first) = lines.next() {
            let _ = writeln!(out, " = help: {first}");
            for cont in lines {
                let _ = writeln!(out, "         {cont}");
            }
        }
    }

    out
}

fn render_source_snippet(source: &str, span: Span) -> Option<String> {
    let line_idx = span.line.checked_sub(1)?;
    let raw_line = source.lines().nth(line_idx)?;
    let line_text = raw_line.strip_suffix('\r').unwrap_or(raw_line);

    let line_num_str = span.line.to_string();
    let gutter = " ".repeat(line_num_str.len());

    let col_zero = span.col.saturating_sub(1);
    let mut prefix = String::new();
    let mut chars_seen = 0usize;
    let mut byte_at_col = line_text.len();
    for (byte_idx, ch) in line_text.char_indices() {
        if chars_seen == col_zero {
            byte_at_col = byte_idx;
            break;
        }
        if ch == '\t' {
            prefix.push('\t');
        } else {
            prefix.push(' ');
        }
        chars_seen += 1;
    }
    while chars_seen < col_zero {
        prefix.push(' ');
        chars_seen += 1;
    }

    let remaining_bytes = line_text.len().saturating_sub(byte_at_col);
    let raw_span_bytes = span.end.saturating_sub(span.start);
    let underline_bytes = if raw_span_bytes == 0 {
        1
    } else if remaining_bytes == 0 {
        1
    } else {
        raw_span_bytes.min(remaining_bytes)
    };

    let caret_len = if byte_at_col < line_text.len() {
        let end_byte = clamp_char_boundary(line_text, byte_at_col + underline_bytes);
        line_text[byte_at_col..end_byte].chars().count().max(1)
    } else {
        1
    };
    let carets = "^".repeat(caret_len);

    let mut out = String::new();
    let _ = writeln!(out, "{gutter} |");
    let _ = writeln!(out, "{line_num_str} | {line_text}");
    let _ = writeln!(out, "{gutter} | {prefix}{carets}");
    Some(out)
}

fn clamp_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Best-effort source loader for a diagnostic's file path, reusing the entry
/// file's in-memory text when it matches and falling back to project-root or
/// entry-directory lookup for imported modules.
pub fn load_source_for_file(
    diag_file: &str,
    entry_path: &str,
    entry_source: &str,
    project_root: Option<&Path>,
) -> Option<String> {
    let norm_diag = diag_file.replace('\\', "/");
    let norm_entry = entry_path.replace('\\', "/");
    if norm_diag == norm_entry
        || norm_diag.trim_start_matches('/') == norm_entry.trim_start_matches('/')
    {
        return Some(entry_source.to_string());
    }
    let diag_p = Path::new(diag_file);
    let entry_p = Path::new(entry_path);
    if let Some(root) = project_root {
        if let Ok(rel_entry) = entry_p.strip_prefix(root) {
            if norm_diag == rel_entry.to_string_lossy().replace('\\', "/") {
                return Some(entry_source.to_string());
            }
        }
    }
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(diag_p), fs::canonicalize(entry_p)) {
        if ca == cb {
            return Some(entry_source.to_string());
        }
    }
    if let Some(root) = project_root {
        let candidate = root.join(diag_p);
        if let Ok(text) = fs::read_to_string(&candidate) {
            return Some(text);
        }
    }
    if let Some(parent) = entry_p.parent() {
        let candidate = parent.join(diag_p);
        if let Ok(text) = fs::read_to_string(&candidate) {
            return Some(text);
        }
    }
    fs::read_to_string(diag_p).ok()
}

/// Optional contextual help hint for common lexer errors.
pub fn lex_error_help(message: &str) -> Option<&'static str> {
    if message.contains("unterminated string") {
        Some("add a closing '\"' before the end of the line")
    } else if message.contains("unterminated block comment") {
        Some("close the block comment with '*/'")
    } else {
        None
    }
}

/// Optional contextual help hint for common parser errors.
pub fn parse_error_help(message: &str) -> Option<&'static str> {
    if message.contains("mandatory else branch") {
        Some("lease handles may expire; add an 'else { ... }' branch after 'if alive(...)'")
    } else if message.contains("expected try policy") {
        Some("specify one of the built-in policies: 'try rollback', 'try clamp', 'try skip', or 'try halt'")
    } else if message.contains("expected ';'") {
        Some("add a trailing ';' at the end of the statement")
    } else {
        None
    }
}

/// A structured compiler diagnostic used by `awarec check --json` and `awarec lsp`.
/// All line/column fields are 1-based; `end_column` is exclusive when a span has width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredDiagnostic {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub severity: &'static str,
    pub code: String,
    pub message: String,
    pub help: Option<String>,
}

/// Output of running Stages 1-3 (Lexer, Parser, AI-Audit) without invoking codegen or `gcc`.
#[derive(Debug, Clone)]
pub struct CheckResult {
    pub diagnostics: Vec<StructuredDiagnostic>,
    pub has_errors: bool,
    pub token_count: usize,
    pub item_count: usize,
}

/// Computes 1-based `(line, column, end_line, end_column)` from an optional byte/line/col `Span`
/// and optional source text, falling back cleanly when span/source information is incomplete.
pub fn span_to_1based_range(span: Option<Span>, source: Option<&str>) -> (usize, usize, usize, usize) {
    let Some(s) = span else {
        return (1, 1, 1, 1);
    };
    if s.line == 0 || s.col == 0 {
        return (1, 1, 1, 1);
    }

    let start_line = s.line;
    let start_col = s.col;

    if let Some(src) = source {
        if s.start <= src.len() {
            let start = clamp_char_boundary(src, s.start);
            let end = clamp_char_boundary(src, s.end.min(src.len()));
            if end > start {
                let mut cur_line = start_line;
                let mut cur_col = start_col;
                for ch in src[start..end].chars() {
                    if ch == '\n' {
                        cur_line += 1;
                        cur_col = 1;
                    } else if ch != '\r' {
                        cur_col += 1;
                    }
                }
                return (start_line, start_col, cur_line, cur_col);
            }
            return (start_line, start_col, start_line, start_col);
        }
    }

    let width = s.end.saturating_sub(s.start);
    (start_line, start_col, start_line, start_col + width)
}

/// Runs Stages 1-3 (Lexer, Parser, AI-Audit) on an in-memory buffer while resolving
/// imports and `bridge.lock` relative to `path` on disk. Never invokes `gcc` or emits files.
pub fn check_source_in_memory(
    path: &Path,
    display_path: &str,
    source: &str,
    test_mode: bool,
) -> CheckResult {
    // Stage 1: Lexer
    let tokens = match Lexer::new(source).tokenize() {
        Ok(tokens) => tokens,
        Err(err) => {
            let (line, column, end_line, end_column) =
                span_to_1based_range(Some(err.span), Some(source));
            return CheckResult {
                diagnostics: vec![StructuredDiagnostic {
                    file: display_path.to_string(),
                    line,
                    column,
                    end_line,
                    end_column,
                    severity: "error",
                    code: "E0101".to_string(),
                    message: err.message.clone(),
                    help: lex_error_help(&err.message).map(str::to_string),
                }],
                has_errors: true,
                token_count: 0,
                item_count: 0,
            };
        }
    };
    let token_count = tokens.len().saturating_sub(1);

    // Stage 2: Parser
    let program = match Parser::new(tokens).parse_program() {
        Ok(program) => program,
        Err(err) => {
            let (line, column, end_line, end_column) =
                span_to_1based_range(Some(err.span), Some(source));
            return CheckResult {
                diagnostics: vec![StructuredDiagnostic {
                    file: display_path.to_string(),
                    line,
                    column,
                    end_line,
                    end_column,
                    severity: "error",
                    code: "E0201".to_string(),
                    message: err.message.clone(),
                    help: parse_error_help(&err.message).map(str::to_string),
                }],
                has_errors: true,
                token_count,
                item_count: 0,
            };
        }
    };
    let item_count = program.items.len();

    // Stage 3: Semantic & AI-Audit Pass
    match audit_project_file_with_options(path, &program, test_mode) {
        Ok(audited) => {
            let proj_root = audited.project_root.as_deref();
            let mut diagnostics = Vec::with_capacity(audited.warnings.len());
            for warn in &audited.warnings {
                let warn_src =
                    load_source_for_file(&warn.file, display_path, source, proj_root);
                let (line, column, end_line, end_column) =
                    span_to_1based_range(warn.span, warn_src.as_deref());
                diagnostics.push(StructuredDiagnostic {
                    file: warn.file.clone(),
                    line,
                    column,
                    end_line,
                    end_column,
                    severity: "warning",
                    code: "W0301".to_string(),
                    message: warn.message.clone(),
                    help: None,
                });
            }
            CheckResult {
                diagnostics,
                has_errors: false,
                token_count,
                item_count,
            }
        }
        Err(errors) => {
            let proj_root = find_project_root_for(path);
            let mut diagnostics = Vec::with_capacity(errors.len());
            for err in errors {
                let err_src = load_source_for_file(
                    &err.file,
                    display_path,
                    source,
                    proj_root.as_deref(),
                );
                let (line, column, end_line, end_column) =
                    span_to_1based_range(err.span, err_src.as_deref());
                diagnostics.push(StructuredDiagnostic {
                    file: err.file,
                    line,
                    column,
                    end_line,
                    end_column,
                    severity: "error",
                    code: err.rule.error_code().to_string(),
                    message: err.message,
                    help: err.help,
                });
            }
            CheckResult {
                diagnostics,
                has_errors: true,
                token_count,
                item_count,
            }
        }
    }
}

/// Escapes a string for JSON string literal emission (without surrounding quotes).
pub fn escape_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Formats a list of `StructuredDiagnostic` entries as a clean JSON array for `awarec check --json`.
pub fn format_diagnostics_json(diagnostics: &[StructuredDiagnostic]) -> String {
    if diagnostics.is_empty() {
        return "[]\n".to_string();
    }
    let mut out = String::from("[\n");
    for (idx, d) in diagnostics.iter().enumerate() {
        let _ = write!(
            out,
            "  {{\"file\":\"{}\",\"line\":{},\"column\":{},\"end_line\":{},\"end_column\":{},\"severity\":\"{}\",\"code\":\"{}\",\"message\":\"{}\"",
            escape_json_string(&d.file),
            d.line,
            d.column,
            d.end_line,
            d.end_column,
            escape_json_string(d.severity),
            escape_json_string(&d.code),
            escape_json_string(&d.message),
        );
        if let Some(hint) = &d.help {
            let _ = write!(out, ",\"hint\":\"{}\"", escape_json_string(hint));
        }
        out.push('}');
        if idx + 1 < diagnostics.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("]\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_code_location_source_caret_and_multiline_help() {
        let src = "fn main() -> Int r [] w [] {\n    let bad = 123;\n    return 0;\n}\n";
        let span = Span::new(37, 40, 2, 9);
        let formatted = format_diagnostic(
            &Diagnostic {
                code: "E0302",
                message: "unread variable 'bad' in function 'main'",
                file: "app.aware",
                span: Some(span),
                help: Some("read 'bad' in 'main', remove it, or prefix with '_bad'\nsecond help line"),
            },
            Some(src),
        );

        assert!(formatted.contains("error[E0302]: unread variable 'bad' in function 'main'\n"));
        assert!(formatted.contains(" --> app.aware:2:9\n"));
        assert!(formatted.contains("2 |     let bad = 123;\n"));
        assert!(formatted.contains("  |         ^^^\n"));
        assert!(formatted.contains(" = help: read 'bad' in 'main', remove it, or prefix with '_bad'\n"));
        assert!(formatted.contains("         second help line\n"));
    }

    #[test]
    fn formats_without_span_cleanly() {
        let formatted = format_diagnostic(
            &Diagnostic {
                code: "E0304",
                message: "SHA-256 mismatch against bridge.lock",
                file: "os_bridge/fs.aware",
                span: None,
                help: Some("run 'awarec lock' to update bridge.lock"),
            },
            None,
        );
        assert!(formatted.contains("error[E0304]: SHA-256 mismatch against bridge.lock\n"));
        assert!(formatted.contains(" --> os_bridge/fs.aware\n"));
        assert!(formatted.contains(" = help: run 'awarec lock' to update bridge.lock\n"));
    }
}
