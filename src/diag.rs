use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use crate::lexer::Span;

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
    if diag_file == entry_path {
        return Some(entry_source.to_string());
    }
    let diag_p = Path::new(diag_file);
    let entry_p = Path::new(entry_path);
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
