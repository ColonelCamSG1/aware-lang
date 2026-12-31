use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::audit::find_project_root_for;
use crate::diag::{check_source_in_memory, escape_json_string, StructuredDiagnostic};
use crate::symbols::{
    collect_aware_files, is_ext_path, is_flat_boundary_path, FileIndex, WorkspaceIndex,
};

/// Minimal JSON value representation (zero external dependencies) for JSON-RPC 2.0 / LSP.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub fn as_usize(&self) -> Option<usize> {
        match self {
            JsonValue::Int(i) if *i >= 0 => usize::try_from(*i).ok(),
            JsonValue::Number(n) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as usize),
            _ => None,
        }
    }

    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    fn write_json(&self, out: &mut String) {
        match self {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JsonValue::Int(i) => out.push_str(&i.to_string()),
            JsonValue::Number(n) => {
                if n.is_finite() {
                    out.push_str(&n.to_string());
                } else {
                    out.push_str("null");
                }
            }
            JsonValue::String(s) => {
                out.push('"');
                out.push_str(&escape_json_string(s));
                out.push('"');
            }
            JsonValue::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_json(out);
                }
                out.push(']');
            }
            JsonValue::Object(entries) => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('"');
                    out.push_str(&escape_json_string(k));
                    out.push_str("\":");
                    v.write_json(out);
                }
                out.push('}');
            }
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err("unexpected end of JSON input".to_string());
        };
        match b {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(JsonValue::String),
            b't' => self.expect_literal(b"true", JsonValue::Bool(true)),
            b'f' => self.expect_literal(b"false", JsonValue::Bool(false)),
            b'n' => self.expect_literal(b"null", JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(format!("unexpected byte '{}' at offset {}", b as char, self.pos)),
        }
    }

    fn expect_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("invalid JSON literal at offset {}", self.pos))
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(format!("expected JSON object key string at offset {}", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' after object key at offset {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(entries));
                }
                _ => {
                    return Err(format!(
                        "expected ',' or '}}' in JSON object at offset {}",
                        self.pos
                    ))
                }
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value()?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => {
                    return Err(format!(
                        "expected ',' or ']' in JSON array at offset {}",
                        self.pos
                    ))
                }
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let Some(esc) = self.peek() else {
                    return Err("unterminated JSON string escape".to_string());
                };
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.pos + 6 <= self.bytes.len()
                                && self.bytes[self.pos] == b'\\'
                                && self.bytes[self.pos + 1] == b'u'
                            {
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000
                                        + (((code as u32 - 0xD800) << 10)
                                            | (low as u32 - 0xDC00));
                                    if let Some(ch) = char::from_u32(combined) {
                                        out.push(ch);
                                    } else {
                                        out.push(char::REPLACEMENT_CHARACTER);
                                    }
                                } else {
                                    out.push(char::REPLACEMENT_CHARACTER);
                                }
                            } else {
                                out.push(char::REPLACEMENT_CHARACTER);
                            }
                        } else if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        } else {
                            out.push(char::REPLACEMENT_CHARACTER);
                        }
                    }
                    other => {
                        return Err(format!("invalid JSON escape '\\{}'", other as char));
                    }
                }
            } else if b < 0x20 {
                return Err(format!("unescaped control character in JSON string at offset {}", self.pos));
            } else {
                // Decode valid UTF-8 sequence directly from the underlying &str slice
                let rest = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|e| format!("invalid UTF-8 in JSON string: {e}"))?;
                let ch = rest.chars().next().ok_or_else(|| "unexpected EOF".to_string())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated \\uXXXX escape".to_string());
        }
        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "invalid \\uXXXX escape".to_string())?;
        let val = u16::from_str_radix(hex, 16)
            .map_err(|_| format!("invalid hex digits '{hex}' in \\uXXXX escape"))?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut is_float = false;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number slice".to_string())?;
        if !is_float {
            if let Ok(i) = slice.parse::<i64>() {
                return Ok(JsonValue::Int(i));
            }
        }
        let f = slice
            .parse::<f64>()
            .map_err(|_| format!("invalid JSON number '{slice}'"))?;
        Ok(JsonValue::Number(f))
    }
}

pub fn parse_json(input: &str) -> Result<JsonValue, String> {
    let mut parser = JsonParser::new(input);
    let val = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(format!("trailing garbage in JSON at offset {}", parser.pos));
    }
    Ok(val)
}

/// Converts a `file://` URI into a local filesystem path (percent-decoding `%XX` sequences).
pub fn uri_to_path(uri: &str) -> PathBuf {
    let Some(rest) = uri.strip_prefix("file://") else {
        return PathBuf::from(uri);
    };
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(rest);
    // On Windows file URIs look like `/C:/path/file.aware`.
    if cfg!(windows) {
        let bytes = decoded.as_bytes();
        if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
            return PathBuf::from(&decoded[1..]);
        }
    }
    PathBuf::from(decoded)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Converts a local filesystem path into a standard `file://` URI (percent-encoding reserved bytes).
pub fn path_to_uri(path: &Path) -> String {
    let norm = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    if !norm.starts_with('/') {
        out.push('/');
    }
    for (idx, b) in norm.bytes().enumerate() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~')
            || (b == b':' && idx == 1 && norm.as_bytes()[0].is_ascii_alphabetic());
        if keep {
            out.push(b as char);
        } else {
            out.push('%');
            let hi = b"0123456789ABCDEF"[(b >> 4) as usize] as char;
            let lo = b"0123456789ABCDEF"[(b & 0x0F) as usize] as char;
            out.push(hi);
            out.push(lo);
        }
    }
    out
}

/// Converts a 0-based LSP `(line, utf16_character)` position into a byte offset inside `source`.
pub fn lsp_position_to_byte_offset(
    source: &str,
    target_line: usize,
    target_utf16_col: usize,
) -> Option<usize> {
    let mut line_start = 0usize;
    for (line_idx, raw_line) in source.split('\n').enumerate() {
        let line_text = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line_idx == target_line {
            let mut utf16_col = 0usize;
            for (rel_byte, ch) in line_text.char_indices() {
                if utf16_col >= target_utf16_col {
                    return Some(line_start + rel_byte);
                }
                utf16_col += ch.len_utf16();
            }
            return Some(line_start + line_text.len());
        }
        line_start += raw_line.len() + 1;
    }
    None
}

/// Converts a byte offset inside `source` into a 0-based LSP `(line, utf16_character)` position.
pub fn byte_offset_to_lsp_position(source: &str, byte_offset: usize) -> (usize, usize) {
    let mut clamped = byte_offset.min(source.len());
    while clamped > 0 && !source.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let mut line = 0usize;
    let mut utf16_col = 0usize;
    for ch in source[..clamped].chars() {
        if ch == '\n' {
            line += 1;
            utf16_col = 0;
        } else if ch != '\r' {
            utf16_col += ch.len_utf16();
        }
    }
    (line, utf16_col)
}

fn build_open_doc_overrides(open_docs: &HashMap<String, String>) -> HashMap<PathBuf, String> {
    let mut map = HashMap::new();
    for (uri, text) in open_docs {
        let p = uri_to_path(uri);
        let canon = fs::canonicalize(&p).unwrap_or(p);
        map.insert(canon, text.clone());
    }
    map
}

fn resolve_uri_for_path(abs_path: &Path, open_docs: &HashMap<String, String>) -> String {
    let canon = fs::canonicalize(abs_path).unwrap_or_else(|_| abs_path.to_path_buf());
    for uri in open_docs.keys() {
        let p = uri_to_path(uri);
        let p_canon = fs::canonicalize(&p).unwrap_or(p);
        if p_canon == canon {
            return uri.clone();
        }
    }
    path_to_uri(&canon)
}

fn load_document_text(uri: &str, open_docs: &HashMap<String, String>) -> Option<String> {
    open_docs
        .get(uri)
        .cloned()
        .or_else(|| fs::read_to_string(uri_to_path(uri)).ok())
}

fn extract_uri_and_position(params: Option<&JsonValue>) -> Option<(&str, usize, usize)> {
    let p = params?;
    let uri = p
        .get("textDocument")
        .and_then(|td| td.get("uri"))
        .and_then(JsonValue::as_str)?;
    let pos = p.get("position")?;
    let line = pos.get("line").and_then(JsonValue::as_usize)?;
    let character = pos.get("character").and_then(JsonValue::as_usize)?;
    Some((uri, line, character))
}

fn handle_hover(
    uri: &str,
    line: usize,
    character: usize,
    open_docs: &HashMap<String, String>,
) -> String {
    let Some(source) = load_document_text(uri, open_docs) else {
        return "null".to_string();
    };
    let Some(byte_offset) = lsp_position_to_byte_offset(&source, line, character) else {
        return "null".to_string();
    };
    let doc_path = uri_to_path(uri);
    let doc_abs = fs::canonicalize(&doc_path).unwrap_or(doc_path);
    let mut overrides = build_open_doc_overrides(open_docs);
    overrides.insert(doc_abs.clone(), source.clone());

    let Ok(ws) = WorkspaceIndex::build_with_overrides(&[doc_abs.clone()], true, true, &overrides, true) else {
        return "null".to_string();
    };
    let Some((markdown, span)) = ws.lookup_hover_markdown(&doc_abs, byte_offset) else {
        return "null".to_string();
    };
    let (sl, sc) = byte_offset_to_lsp_position(&source, span.start);
    let (el, ec) = byte_offset_to_lsp_position(&source, span.end);
    format!(
        "{{\"contents\":{{\"kind\":\"markdown\",\"value\":\"{}\"}},\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}}}}",
        escape_json_string(&markdown),
        sl,
        sc,
        el,
        ec,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompletionEntry {
    label: String,
    kind: u8,
    detail: String,
    insert_text: String,
}

fn push_file_symbol_completions(
    file: &FileIndex,
    prefix: Option<&str>,
    include_fields: bool,
    out: &mut Vec<CompletionEntry>,
) {
    let qual = |name: &str| match prefix {
        Some(p) => format!("{p}::{name}"),
        None => name.to_string(),
    };
    for f in &file.functions {
        if file.is_hidden_internal_extern(f) {
            continue;
        }
        let label = qual(&f.name);
        out.push(CompletionEntry {
            insert_text: label.clone(),
            label,
            kind: 3, // Function
            detail: f.format_compact(),
        });
    }
    for s in &file.structs {
        let label = qual(&s.name);
        out.push(CompletionEntry {
            insert_text: label.clone(),
            label,
            kind: 22, // Struct
            detail: s.format_compact(),
        });
        if include_fields {
            for fld in &s.fields {
                out.push(CompletionEntry {
                    label: fld.name.clone(),
                    kind: 5, // Field
                    detail: format!("{}.{}: {}", s.name, fld.name, fld.ty),
                    insert_text: fld.name.clone(),
                });
            }
        }
    }
    for c in &file.components {
        let label = qual(&c.name);
        out.push(CompletionEntry {
            insert_text: label.clone(),
            label,
            kind: 22, // Struct / Comp
            detail: c.format_compact(),
        });
        if include_fields {
            for fld in &c.fields {
                out.push(CompletionEntry {
                    label: fld.name.clone(),
                    kind: 5, // Field
                    detail: format!("{}.{}: {}", c.name, fld.name, fld.ty),
                    insert_text: fld.name.clone(),
                });
            }
        }
    }
    for e in &file.enums {
        let label = qual(&e.name);
        out.push(CompletionEntry {
            insert_text: label.clone(),
            label,
            kind: 13, // Enum
            detail: e.format_compact(),
        });
    }
    for c in &file.consts {
        let label = qual(&c.name);
        out.push(CompletionEntry {
            insert_text: label.clone(),
            label,
            kind: 21, // Constant
            detail: c.format_compact(),
        });
    }
}

fn push_enum_variant_completions(
    file: &FileIndex,
    enum_name: &str,
    out: &mut Vec<CompletionEntry>,
) {
    if let Some(e) = file.enums.iter().find(|e| e.name == enum_name) {
        for (vname, payload) in &e.variants {
            let detail = match payload {
                Some(ty) => format!("{}::{vname}({ty})", e.name),
                None => format!("{}::{vname}", e.name),
            };
            out.push(CompletionEntry {
                label: vname.clone(),
                kind: 20, // EnumMember
                detail,
                insert_text: vname.clone(),
            });
        }
    }
}

fn trailing_ident(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut start = bytes.len();
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        start -= 1;
    }
    &s[start..]
}

fn handle_completion(
    uri: &str,
    line: usize,
    character: usize,
    open_docs: &HashMap<String, String>,
) -> String {
    let Some(source) = load_document_text(uri, open_docs) else {
        return "{\"isIncomplete\":false,\"items\":[]}".to_string();
    };
    let byte_offset = lsp_position_to_byte_offset(&source, line, character).unwrap_or(source.len());
    let doc_path = uri_to_path(uri);
    let doc_abs = fs::canonicalize(&doc_path).unwrap_or(doc_path);
    let mut overrides = build_open_doc_overrides(open_docs);
    overrides.insert(doc_abs.clone(), source.clone());

    let Ok(ws) = WorkspaceIndex::build_with_overrides(&[doc_abs.clone()], true, true, &overrides, true) else {
        return "{\"isIncomplete\":false,\"items\":[]}".to_string();
    };
    let Some(doc) = ws.find_file(&doc_abs) else {
        return "{\"isIncomplete\":false,\"items\":[]}".to_string();
    };

    // Inspect the line prefix before cursor to detect `mod::` / `Enum::` or `.` member context.
    let prefix_slice = &source[..byte_offset.min(source.len())];
    let line_prefix = prefix_slice
        .rsplit_once('\n')
        .map(|(_, tail)| tail)
        .unwrap_or(prefix_slice);
    let ident_part = trailing_ident(line_prefix);
    let before_ident = &line_prefix[..line_prefix.len() - ident_part.len()];

    let mut entries: Vec<CompletionEntry> = Vec::new();
    let project_root = find_project_root_for(&doc.abs_path);

    if let Some(before_cc) = before_ident.strip_suffix("::") {
        let qualifier = trailing_ident(before_cc);
        if !qualifier.is_empty() {
            // 1. Check local or imported enum variants (`Enum::`)
            push_enum_variant_completions(doc, qualifier, &mut entries);
            // 2. Check imported module (`mod::`)
            for imp in &doc.imports {
                if imp.module_stem == qualifier {
                    if let Some(tf) = imp
                        .resolved_path
                        .as_deref()
                        .and_then(|p| ws.find_file(p))
                        .or_else(|| ws.files.iter().find(|f| f.module_stem == qualifier))
                    {
                        push_file_symbol_completions(tf, None, false, &mut entries);
                    }
                }
            }
            // 3. Check `mod::Enum::`
            if entries.is_empty() {
                if let Some(before_prev_cc) = before_cc
                    [..before_cc.len() - qualifier.len()]
                    .strip_suffix("::")
                {
                    let mod_q = trailing_ident(before_prev_cc);
                    for imp in &doc.imports {
                        if imp.module_stem == mod_q {
                            if let Some(tf) = imp
                                .resolved_path
                                .as_deref()
                                .and_then(|p| ws.find_file(p))
                            {
                                push_enum_variant_completions(tf, qualifier, &mut entries);
                            }
                        }
                    }
                }
            }
        }
    } else if let Some(before_dot) = before_ident.strip_suffix('.') {
        let recv = trailing_ident(before_dot);
        if !recv.is_empty() {
            push_enum_variant_completions(doc, recv, &mut entries);
        }
        // Emit fields from current document and imported modules
        for f in std::iter::once(doc).chain(ws.files.iter().filter(|f| f.abs_path != doc.abs_path))
        {
            for s in &f.structs {
                for fld in &s.fields {
                    entries.push(CompletionEntry {
                        label: fld.name.clone(),
                        kind: 5,
                        detail: format!("{}.{}: {}", s.name, fld.name, fld.ty),
                        insert_text: fld.name.clone(),
                    });
                }
            }
            for c in &f.components {
                for fld in &c.fields {
                    entries.push(CompletionEntry {
                        label: fld.name.clone(),
                        kind: 5,
                        detail: format!("{}.{}: {}", c.name, fld.name, fld.ty),
                        insert_text: fld.name.clone(),
                    });
                }
            }
        }
    } else {
        // General scope: current doc symbols + fields + imported modules (flat for os_bridge/, qualified for std/ & local).
        push_file_symbol_completions(doc, None, true, &mut entries);
        for imp in &doc.imports {
            let Some(target_abs) = &imp.resolved_path else {
                continue;
            };
            let Some(tf) = ws.find_file(target_abs) else {
                continue;
            };
            if is_flat_boundary_path(target_abs, project_root.as_deref()) {
                push_file_symbol_completions(tf, None, true, &mut entries);
            } else {
                push_file_symbol_completions(tf, Some(&imp.module_stem), true, &mut entries);
            }
        }
    }

    // Deduplicate deterministically while preserving useful ordering.
    entries.sort_by(|a, b| {
        a.label
            .cmp(&b.label)
            .then(a.kind.cmp(&b.kind))
            .then(a.detail.cmp(&b.detail))
    });
    let mut seen: HashSet<(String, u8, String)> = HashSet::new();
    let mut json_items: Vec<String> = Vec::new();
    for item in entries {
        if !seen.insert((item.label.clone(), item.kind, item.detail.clone())) {
            continue;
        }
        json_items.push(format!(
            "{{\"label\":\"{}\",\"kind\":{},\"detail\":\"{}\",\"insertText\":\"{}\"}}",
            escape_json_string(&item.label),
            item.kind,
            escape_json_string(&item.detail),
            escape_json_string(&item.insert_text),
        ));
    }

    format!(
        "{{\"isIncomplete\":false,\"items\":[{}]}}",
        json_items.join(",")
    )
}

fn handle_rename(
    uri: &str,
    line: usize,
    character: usize,
    new_name: &str,
    open_docs: &HashMap<String, String>,
) -> Result<String, String> {
    let source = load_document_text(uri, open_docs)
        .ok_or_else(|| format!("unable to read document '{uri}'"))?;
    let byte_offset = lsp_position_to_byte_offset(&source, line, character)
        .ok_or_else(|| "cursor position is out of document bounds".to_string())?;
    let doc_path = uri_to_path(uri);
    let doc_abs = fs::canonicalize(&doc_path).unwrap_or(doc_path);
    let mut overrides = build_open_doc_overrides(open_docs);
    overrides.insert(doc_abs.clone(), source);

    // Refuse to rename files living inside `ext/`.
    let doc_root = find_project_root_for(&doc_abs);
    if is_ext_path(&doc_abs, doc_root.as_deref()) {
        return Err("renaming files under 'ext/' is not permitted".to_string());
    }

    // Gather the active document, all other open local documents, and local workspace `.aware` files
    // so cross-file renames update both open and unopened local project files (never `ext/`, `std/`, `os_bridge/`).
    let mut entry_paths: Vec<PathBuf> = vec![doc_abs.clone()];
    for open_uri in open_docs.keys() {
        let p = uri_to_path(open_uri);
        let canon = fs::canonicalize(&p).unwrap_or(p);
        if is_ext_path(&canon, doc_root.as_deref()) {
            continue;
        }
        if !entry_paths.contains(&canon) {
            entry_paths.push(canon);
        }
    }
    let scan_root = doc_root.or_else(|| doc_abs.parent().map(Path::to_path_buf));
    if let Some(root) = scan_root {
        if let Ok(local_files) = collect_aware_files(&[root.to_string_lossy().into_owned()], false) {
            let root_ref = Some(root.as_path());
            for lf in local_files {
                let canon = fs::canonicalize(&lf).unwrap_or(lf);
                // Keep `std/`, `os_bridge/`, and `ext/` out of workspace rename.
                let rel = canon.strip_prefix(&root).unwrap_or(&canon);
                let rel_s = rel.to_string_lossy().replace('\\', "/");
                if (rel_s.starts_with("std/")
                    || rel_s.starts_with("os_bridge/")
                    || rel_s.starts_with("ext/"))
                    && !is_flat_boundary_path(&doc_abs, root_ref)
                    && canon != doc_abs
                {
                    continue;
                }
                if is_ext_path(&canon, root_ref) {
                    continue;
                }
                if !entry_paths.contains(&canon) {
                    entry_paths.push(canon);
                }
            }
        }
    }

    let ws = WorkspaceIndex::build_with_overrides(&entry_paths, true, false, &overrides, true)?;
    let edits = ws.plan_rename_at_offset(&doc_abs, byte_offset, new_name)?;

    // Group edits by canonical path -> URI -> TextEdit[]
    let mut by_uri: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for e in edits {
        let target_uri = resolve_uri_for_path(&e.abs_path, open_docs);
        let file_src = ws
            .find_file(&e.abs_path)
            .map(|f| f.source.as_str())
            .unwrap_or("");
        let (sl, sc) = byte_offset_to_lsp_position(file_src, e.start);
        let (el, ec) = byte_offset_to_lsp_position(file_src, e.end);
        let text_edit = format!(
            "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"newText\":\"{}\"}}",
            sl,
            sc,
            el,
            ec,
            escape_json_string(&e.new),
        );
        by_uri.entry(target_uri).or_default().push(text_edit);
    }

    let changes_entries: Vec<String> = by_uri
        .into_iter()
        .map(|(file_uri, list)| {
            format!(
                "\"{}\":[{}]",
                escape_json_string(&file_uri),
                list.join(",")
            )
        })
        .collect();

    Ok(format!("{{\"changes\":{{{}}}}}", changes_entries.join(",")))
}

/// Reads a single Content-Length framed LSP JSON-RPC message.
/// Returns `Ok(None)` on clean EOF.
pub fn read_lsp_message<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    let mut saw_header = false;

    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            if !saw_header {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "EOF while reading LSP headers",
            ));
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            if saw_header {
                break;
            }
            continue;
        }
        saw_header = true;
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                let len = value.trim().parse::<usize>().map_err(|err| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid Content-Length header: {err}"),
                    )
                })?;
                content_length = Some(len);
            }
        }
    }

    let len = content_length.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length header")
    })?;
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let text = String::from_utf8(body).map_err(|err| {
        io::Error::new(io::ErrorKind::InvalidData, format!("invalid UTF-8 body: {err}"))
    })?;
    Ok(Some(text))
}

/// Writes a single Content-Length framed LSP JSON-RPC message.
pub fn write_lsp_message<W: Write>(writer: &mut W, payload: &str) -> io::Result<()> {
    write!(writer, "Content-Length: {}\r\n\r\n{}", payload.len(), payload)?;
    writer.flush()
}

fn normalize_slashes(s: &str) -> String {
    s.replace('\\', "/")
}

fn diagnostic_matches_document(diag_file: &str, doc_path: &Path, display_path: &str) -> bool {
    let norm_diag = normalize_slashes(diag_file);
    let norm_display = normalize_slashes(display_path);
    if norm_diag == norm_display
        || norm_diag.trim_start_matches('/') == norm_display.trim_start_matches('/')
    {
        return true;
    }
    if let Some(root) = find_project_root_for(doc_path) {
        if let Ok(rel) = doc_path.strip_prefix(&root) {
            if norm_diag == normalize_slashes(&rel.to_string_lossy()) {
                return true;
            }
        }
        let diag_full = root.join(diag_file);
        if let (Ok(a), Ok(b)) = (fs::canonicalize(&diag_full), fs::canonicalize(doc_path)) {
            if a == b {
                return true;
            }
        }
    }
    if let (Ok(a), Ok(b)) = (fs::canonicalize(diag_file), fs::canonicalize(doc_path)) {
        if a == b {
            return true;
        }
    }
    false
}

fn to_lsp_diagnostic_json(
    d: &StructuredDiagnostic,
    doc_path: &Path,
    display_path: &str,
) -> String {
    let matches = diagnostic_matches_document(&d.file, doc_path, display_path);
    let (start_line, start_char, end_line, end_char, base_msg) = if matches {
        (
            d.line.saturating_sub(1),
            d.column.saturating_sub(1),
            d.end_line.saturating_sub(1),
            d.end_column.saturating_sub(1),
            d.message.clone(),
        )
    } else {
        (
            0,
            0,
            0,
            0,
            format!("[{}:{}:{}] {}", d.file, d.line, d.column, d.message),
        )
    };

    let full_msg = match &d.help {
        Some(h) if !h.is_empty() => format!("{base_msg}\nhelp: {h}"),
        _ => base_msg,
    };
    let severity = match d.severity {
        "warning" => 2,
        _ => 1,
    };

    format!(
        "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"severity\":{},\"code\":\"{}\",\"source\":\"awarec\",\"message\":\"{}\"}}",
        start_line,
        start_char,
        end_line,
        end_char,
        severity,
        escape_json_string(&d.code),
        escape_json_string(&full_msg),
    )
}

fn build_publish_diagnostics_notification(uri: &str, lsp_items: &[String]) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{{\"uri\":\"{}\",\"diagnostics\":[{}]}}}}",
        escape_json_string(uri),
        lsp_items.join(","),
    )
}

fn is_test_aware_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with("_test.aware"))
}

fn compute_lsp_diagnostics(uri: &str, source: &str) -> Vec<String> {
    let doc_path = uri_to_path(uri);
    let display_path = doc_path.to_string_lossy().into_owned();
    let test_mode = is_test_aware_path(&doc_path);
    let result = check_source_in_memory(&doc_path, &display_path, source, test_mode);
    result
        .diagnostics
        .iter()
        .map(|d| to_lsp_diagnostic_json(d, &doc_path, &display_path))
        .collect()
}

/// Runs the minimal stdio LSP loop on arbitrary reader/writer streams (testable in-process).
/// Returns the desired process exit code (0 after clean shutdown+exit, 1 on exit without shutdown).
pub fn run_lsp_loop<R: BufRead, W: Write>(reader: &mut R, writer: &mut W) -> io::Result<i32> {
    let mut open_docs: HashMap<String, String> = HashMap::new();
    let mut shutdown_requested = false;

    while let Some(raw_msg) = read_lsp_message(reader)? {
        let msg = match parse_json(&raw_msg) {
            Ok(v) => v,
            Err(err) => {
                eprintln!("awarec lsp: ignoring malformed JSON-RPC payload: {err}");
                continue;
            }
        };

        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(JsonValue::as_str).unwrap_or("");
        let params = msg.get("params");

        match method {
            "initialize" => {
                if let Some(req_id) = id {
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"capabilities\":{{\"textDocumentSync\":1,\"hoverProvider\":true,\"renameProvider\":true,\"completionProvider\":{{\"triggerCharacters\":[\".\",\":\"]}},\"diagnosticProvider\":{{\"interFileDependencies\":true,\"workspaceDiagnostics\":false}}}},\"serverInfo\":{{\"name\":\"awarec-lsp\",\"version\":\"{}\"}}}}}}",
                        req_id.to_json_string(),
                        escape_json_string(env!("CARGO_PKG_VERSION")),
                    );
                    write_lsp_message(writer, &resp)?;
                }
            }
            "initialized" => {}
            "shutdown" => {
                shutdown_requested = true;
                if let Some(req_id) = id {
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                        req_id.to_json_string()
                    );
                    write_lsp_message(writer, &resp)?;
                }
            }
            "exit" => {
                return Ok(if shutdown_requested { 0 } else { 1 });
            }
            "textDocument/didOpen" => {
                if let Some(td) = params.and_then(|p| p.get("textDocument")) {
                    if let (Some(uri), Some(text)) = (
                        td.get("uri").and_then(JsonValue::as_str),
                        td.get("text").and_then(JsonValue::as_str),
                    ) {
                        open_docs.insert(uri.to_string(), text.to_string());
                        let items = compute_lsp_diagnostics(uri, text);
                        let notif = build_publish_diagnostics_notification(uri, &items);
                        write_lsp_message(writer, &notif)?;
                    }
                }
            }
            "textDocument/didChange" => {
                let uri = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|td| td.get("uri"))
                    .and_then(JsonValue::as_str);
                let new_text = params
                    .and_then(|p| p.get("contentChanges"))
                    .and_then(JsonValue::as_array)
                    .and_then(|arr| arr.last())
                    .and_then(|chg| chg.get("text"))
                    .and_then(JsonValue::as_str);
                if let (Some(uri), Some(text)) = (uri, new_text) {
                    open_docs.insert(uri.to_string(), text.to_string());
                    let items = compute_lsp_diagnostics(uri, text);
                    let notif = build_publish_diagnostics_notification(uri, &items);
                    write_lsp_message(writer, &notif)?;
                }
            }
            "textDocument/didSave" => {
                let uri = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|td| td.get("uri"))
                    .and_then(JsonValue::as_str);
                if let Some(uri) = uri {
                    let saved_text = params
                        .and_then(|p| p.get("text"))
                        .and_then(JsonValue::as_str)
                        .map(str::to_string)
                        .or_else(|| open_docs.get(uri).cloned())
                        .or_else(|| fs::read_to_string(uri_to_path(uri)).ok());
                    if let Some(text) = saved_text {
                        open_docs.insert(uri.to_string(), text.clone());
                        let items = compute_lsp_diagnostics(uri, &text);
                        let notif = build_publish_diagnostics_notification(uri, &items);
                        write_lsp_message(writer, &notif)?;
                    }
                }
            }
            "textDocument/didClose" => {
                let uri = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|td| td.get("uri"))
                    .and_then(JsonValue::as_str);
                if let Some(uri) = uri {
                    open_docs.remove(uri);
                    let notif = build_publish_diagnostics_notification(uri, &[]);
                    write_lsp_message(writer, &notif)?;
                }
            }
            "textDocument/hover" => {
                if let Some(req_id) = id {
                    let result_json =
                        if let Some((uri, line, character)) = extract_uri_and_position(params) {
                            handle_hover(uri, line, character, &open_docs)
                        } else {
                            "null".to_string()
                        };
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                        req_id.to_json_string(),
                        result_json,
                    );
                    write_lsp_message(writer, &resp)?;
                }
            }
            "textDocument/completion" => {
                if let Some(req_id) = id {
                    let result_json =
                        if let Some((uri, line, character)) = extract_uri_and_position(params) {
                            handle_completion(uri, line, character, &open_docs)
                        } else {
                            "{\"isIncomplete\":false,\"items\":[]}".to_string()
                        };
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                        req_id.to_json_string(),
                        result_json,
                    );
                    write_lsp_message(writer, &resp)?;
                }
            }
            "textDocument/rename" => {
                if let Some(req_id) = id {
                    let new_name = params
                        .and_then(|p| p.get("newName"))
                        .and_then(JsonValue::as_str);
                    let resp = match (extract_uri_and_position(params), new_name) {
                        (Some((uri, line, character)), Some(nn)) => {
                            match handle_rename(uri, line, character, nn, &open_docs) {
                                Ok(edit_json) => format!(
                                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                                    req_id.to_json_string(),
                                    edit_json,
                                ),
                                Err(err_msg) => format!(
                                    "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":-32602,\"message\":\"{}\"}}}}",
                                    req_id.to_json_string(),
                                    escape_json_string(&err_msg),
                                ),
                            }
                        }
                        _ => format!(
                            "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":-32602,\"message\":\"missing textDocument, position, or newName parameter\"}}}}",
                            req_id.to_json_string(),
                        ),
                    };
                    write_lsp_message(writer, &resp)?;
                }
            }
            "textDocument/diagnostic" => {
                if let Some(req_id) = id {
                    let uri = params
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|td| td.get("uri"))
                        .and_then(JsonValue::as_str);
                    let items = if let Some(uri) = uri {
                        let text = open_docs
                            .get(uri)
                            .cloned()
                            .or_else(|| fs::read_to_string(uri_to_path(uri)).ok())
                            .unwrap_or_default();
                        compute_lsp_diagnostics(uri, &text)
                    } else {
                        Vec::new()
                    };
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"kind\":\"full\",\"items\":[{}]}}}}",
                        req_id.to_json_string(),
                        items.join(","),
                    );
                    write_lsp_message(writer, &resp)?;
                }
            }
            _ => {
                if let Some(req_id) = id {
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":-32601,\"message\":\"method not found: {}\"}}}}",
                        req_id.to_json_string(),
                        escape_json_string(method),
                    );
                    write_lsp_message(writer, &resp)?;
                }
            }
        }
    }

    Ok(if shutdown_requested { 0 } else { 0 })
}

/// Stdio entrypoint for `awarec lsp`.
pub fn run_stdio_lsp() -> i32 {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());
    match run_lsp_loop(&mut reader, &mut writer) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("awarec lsp: transport error: {err}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame(body: &str) -> String {
        format!("Content-Length: {}\r\n\r\n{}", body.len(), body)
    }

    #[test]
    fn json_parser_handles_nested_objects_arrays_and_escapes() {
        let raw = r#"{"jsonrpc":"2.0","id":7,"method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///tmp/a%20b.aware","text":"fn main() -> Int r [] w [] {\n\treturn 0;\n}\n","version":1},"flag":true,"empty":null}}"#;
        let parsed = parse_json(raw).expect("valid JSON should parse");
        assert_eq!(parsed.get("id"), Some(&JsonValue::Int(7)));
        assert_eq!(
            parsed.get("method").and_then(JsonValue::as_str),
            Some("textDocument/didOpen")
        );
        let td = parsed
            .get("params")
            .and_then(|p| p.get("textDocument"))
            .unwrap();
        assert_eq!(
            td.get("text").and_then(JsonValue::as_str),
            Some("fn main() -> Int r [] w [] {\n\treturn 0;\n}\n")
        );
        assert_eq!(
            uri_to_path("file:///tmp/a%20b.aware"),
            PathBuf::from("/tmp/a b.aware")
        );
    }

    #[test]
    fn lsp_loop_handles_initialize_open_change_shutdown_exit() {
        let dir = std::env::temp_dir().join(format!("awarec_lsp_unit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.aware");
        let uri = format!("file://{}", file.display());

        let bad_src = "fn main() -> Int r [] w [] {\n    let unused_val = 42;\n    return 0;\n}\n";
        let good_src = "fn main() -> Int r [] w [] {\n    let used_val = 42;\n    return used_val - 42;\n}\n";

        let mut input = String::new();
        input.push_str(&frame(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":null,"capabilities":{}}}"#,
        ));
        input.push_str(&frame(
            r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        ));
        input.push_str(&frame(&format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{{"uri":"{}","languageId":"aware","version":1,"text":"{}"}}}}}}"#,
            escape_json_string(&uri),
            escape_json_string(bad_src),
        )));
        input.push_str(&frame(&format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"textDocument":{{"uri":"{}","version":2}},"contentChanges":[{{"text":"{}"}}]}}}}"#,
            escape_json_string(&uri),
            escape_json_string(good_src),
        )));
        input.push_str(&frame(
            r#"{"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}"#,
        ));
        input.push_str(&frame(
            r#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
        ));

        let mut reader = Cursor::new(input.into_bytes());
        let mut output: Vec<u8> = Vec::new();
        let exit_code = run_lsp_loop(&mut reader, &mut output).expect("lsp loop should succeed");
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(exit_code, 0);

        let mut out_reader = Cursor::new(output);
        let mut messages = Vec::new();
        while let Some(msg) = read_lsp_message(&mut out_reader).unwrap() {
            messages.push(parse_json(&msg).expect("every LSP response must be valid JSON"));
        }

        // Expect: initialize response, didOpen publishDiagnostics (E0302), didChange publishDiagnostics ([]), shutdown response
        assert_eq!(messages.len(), 4, "expected 4 LSP messages, got: {messages:?}");
        assert_eq!(messages[0].get("id"), Some(&JsonValue::Int(1)));
        assert_eq!(
            messages[0]
                .get("result")
                .and_then(|r| r.get("capabilities"))
                .and_then(|c| c.get("textDocumentSync")),
            Some(&JsonValue::Int(1))
        );

        assert_eq!(
            messages[1].get("method").and_then(JsonValue::as_str),
            Some("textDocument/publishDiagnostics")
        );
        let bad_diags = messages[1]
            .get("params")
            .and_then(|p| p.get("diagnostics"))
            .and_then(JsonValue::as_array)
            .unwrap();
        assert_eq!(bad_diags.len(), 1);
        assert_eq!(
            bad_diags[0].get("code").and_then(JsonValue::as_str),
            Some("E0302")
        );
        assert_eq!(
            bad_diags[0]
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get("line")),
            Some(&JsonValue::Int(1))
        );

        assert_eq!(
            messages[2].get("method").and_then(JsonValue::as_str),
            Some("textDocument/publishDiagnostics")
        );
        let good_diags = messages[2]
            .get("params")
            .and_then(|p| p.get("diagnostics"))
            .and_then(JsonValue::as_array)
            .unwrap();
        assert!(good_diags.is_empty(), "expected clean diagnostics after fix");

        assert_eq!(messages[3].get("id"), Some(&JsonValue::Int(2)));
        assert_eq!(messages[3].get("result"), Some(&JsonValue::Null));
    }

    #[test]
    fn utf16_lsp_position_roundtrip_handles_ascii_and_astral_chars() {
        // '😀' is 4 UTF-8 bytes and 2 UTF-16 code units.
        let src = "let s = \"😀\";\nlet x = 1;\n";
        // Line 0: `let s = "` = 9 UTF-16 units; `😀` = +2 -> `";` starts at UTF-16 col 11.
        let off = lsp_position_to_byte_offset(src, 0, 11).unwrap();
        assert_eq!(&src[off..off + 2], "\";");
        assert_eq!(byte_offset_to_lsp_position(src, off), (0, 11));

        let line1_x = lsp_position_to_byte_offset(src, 1, 4).unwrap();
        assert_eq!(&src[line1_x..line1_x + 1], "x");
        assert_eq!(byte_offset_to_lsp_position(src, line1_x), (1, 4));
    }
}
