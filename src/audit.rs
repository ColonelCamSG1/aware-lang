use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::path::{Component as PathComponent, Path, PathBuf};

use crate::lexer::{Lexer, Span};
use crate::parser::{
    ArrayLen, AssignOp, BinaryOp, Block, ElseBranch, EnumDecl, Expr, ExternFnDecl, FnDecl,
    ForallParam, Item, MockBinding, ParamMode, Parser, Program, Stmt, StructDecl, TryPolicy, Type,
    UnaryOp,
};

/// The AI-Audit hard compile error rules enforced in Stage 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditRule {
    OrphanFunction,
    UnreadOrDeadWrite,
    ReadsWritesContract,
    OsBridge,
    TryCatchPurity,
    MandatoryAliveGuard,
    TypeSafety,
}

impl AuditRule {
    pub fn code(self) -> &'static str {
        match self {
            AuditRule::OrphanFunction => "Rule 1: Orphan Function",
            AuditRule::UnreadOrDeadWrite => "Rule 2: Unread Variable / Dead-End Write",
            AuditRule::ReadsWritesContract => "Rule 3: r/w Contract",
            AuditRule::OsBridge => "Rule 4: Two-Zone OS Bridge",
            AuditRule::TryCatchPurity => "Rule 5: Component-Scoped Try Policy",
            AuditRule::MandatoryAliveGuard => "Rule 6: Mandatory alive() Guard",
            AuditRule::TypeSafety => "Type Safety",
        }
    }

    pub fn error_code(self) -> &'static str {
        match self {
            AuditRule::OrphanFunction => "E0301",
            AuditRule::UnreadOrDeadWrite => "E0302",
            AuditRule::ReadsWritesContract => "E0303",
            AuditRule::OsBridge => "E0304",
            AuditRule::TryCatchPurity => "E0305",
            AuditRule::MandatoryAliveGuard => "E0306",
            AuditRule::TypeSafety => "E0307",
        }
    }
}

/// A hard compile error produced by Stage 3 semantic & AI-Audit analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditError {
    pub rule: AuditRule,
    pub file: String,
    pub span: Option<Span>,
    pub message: String,
    pub help: Option<String>,
}

impl fmt::Display for AuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.span {
            Some(span) => write!(
                f,
                "audit error [{}] at {}:{}:{}: {}",
                self.rule.code(),
                self.file,
                span.line,
                span.col,
                self.message
            ),
            None => write!(
                f,
                "audit error [{}] in {}: {}",
                self.rule.code(),
                self.file,
                self.message
            ),
        }
    }
}

impl std::error::Error for AuditError {}

/// A non-blocking compiler warning produced by Stage 3 analysis (prints to stderr
/// without halting compilation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditWarning {
    pub file: String,
    pub span: Option<Span>,
    pub message: String,
}

impl fmt::Display for AuditWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.span {
            Some(span) => write!(
                f,
                "warning: {}:{}:{}: {}",
                self.file, span.line, span.col, self.message
            ),
            None => write!(f, "warning: {}: {}", self.file, self.message),
        }
    }
}

/// A locked `/os_bridge/` source file recorded in `bridge.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedBridgeFile {
    pub path: String,
    pub sha256: String,
}

/// An approved OS bridge function exported by `/os_bridge/` and pinned in `bridge.lock`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeExport {
    pub name: String,
    pub source_file: String,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
}

/// Parsed representation of the project root `bridge.lock` manifest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BridgeLock {
    pub files: Vec<LockedBridgeFile>,
    pub exports: HashMap<String, BridgeExport>,
}

impl BridgeLock {
    /// Parses the line-oriented `bridge.lock` manifest format:
    ///   `file os_bridge/io.aware sha256=<64-hex>`
    ///   `export os_log from os_bridge/io.aware r=[...] w=[...]`
    pub fn parse(content: &str) -> Result<Self, String> {
        let mut files = Vec::new();
        let mut locked_paths = HashSet::new();
        let mut exports = HashMap::new();

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx + 1;
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            if let Some(rest) = line.strip_prefix("file ") {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() != 2 {
                    return Err(format!(
                        "bridge.lock:{line_no}: expected 'file <path> sha256=<hex>'"
                    ));
                }
                let path = normalize_rel_path(parts[0]);
                if !is_under_os_bridge(&path) && ext_name_from_aware_path(&path).is_none() {
                    return Err(format!(
                        "bridge.lock:{line_no}: locked file '{path}' must live under 'os_bridge/' or 'ext/<name>/<name>.aware'"
                    ));
                }
                let Some(hash) = parts[1].strip_prefix("sha256=") else {
                    return Err(format!(
                        "bridge.lock:{line_no}: expected 'sha256=<hex>' after '{path}'"
                    ));
                };
                if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(format!(
                        "bridge.lock:{line_no}: invalid sha256 digest '{hash}'"
                    ));
                }
                locked_paths.insert(path.clone());
                files.push(LockedBridgeFile {
                    path,
                    sha256: hash.to_ascii_lowercase(),
                });
            } else if let Some(rest) = line.strip_prefix("export ") {
                let parsed = parse_export_line(rest, line_no)?;
                if !locked_paths.contains(&parsed.source_file) {
                    return Err(format!(
                        "bridge.lock:{line_no}: export '{}' references unlocked file '{}'",
                        parsed.name, parsed.source_file
                    ));
                }
                if exports.insert(parsed.name.clone(), parsed).is_some() {
                    return Err(format!("bridge.lock:{line_no}: duplicate export symbol"));
                }
            } else {
                return Err(format!(
                    "bridge.lock:{line_no}: unrecognized directive '{line}'"
                ));
            }
        }

        Ok(Self { files, exports })
    }

    pub fn is_locked_file(&self, rel_path: &str) -> bool {
        let norm = normalize_rel_path(rel_path);
        (is_under_os_bridge(&norm) || ext_name_from_aware_path(&norm).is_some())
            && self.files.iter().any(|f| f.path == norm)
    }

    pub fn exports_for_file(&self, rel_path: &str) -> Vec<String> {
        let norm = normalize_rel_path(rel_path);
        self.exports
            .values()
            .filter(|e| e.source_file == norm)
            .map(|e| e.name.clone())
            .collect()
    }
}

fn parse_export_line(rest: &str, line_no: usize) -> Result<BridgeExport, String> {
    let Some((name_part, after_from)) = rest.split_once(" from ") else {
        return Err(format!(
            "bridge.lock:{line_no}: expected 'export <name> from <path> r=[...] w=[...]'"
        ));
    };
    let name = name_part.trim();
    if name.is_empty() {
        return Err(format!("bridge.lock:{line_no}: missing export symbol name"));
    }

    let Some((path_part, perms_part)) = after_from.split_once(" r=[") else {
        return Err(format!(
            "bridge.lock:{line_no}: expected 'r=[...]' in export '{name}'"
        ));
    };
    let source_file = normalize_rel_path(path_part.trim());
    if !is_under_os_bridge(&source_file) && ext_name_from_aware_path(&source_file).is_none() {
        return Err(format!(
            "bridge.lock:{line_no}: export '{name}' file '{source_file}' must live under 'os_bridge/' or 'ext/<name>/<name>.aware'"
        ));
    }

    let Some((reads_inner, after_reads)) = perms_part.split_once(']') else {
        return Err(format!(
            "bridge.lock:{line_no}: missing ']' closing r=[...] for export '{name}'"
        ));
    };
    let Some(writes_rest) = after_reads.trim_start().strip_prefix("w=[") else {
        return Err(format!(
            "bridge.lock:{line_no}: expected 'w=[...]' after r=[...] for export '{name}'"
        ));
    };
    let Some((writes_inner, trailing)) = writes_rest.split_once(']') else {
        return Err(format!(
            "bridge.lock:{line_no}: missing ']' closing w=[...] for export '{name}'"
        ));
    };
    if !trailing.trim().is_empty() {
        return Err(format!(
            "bridge.lock:{line_no}: unexpected trailing tokens '{trailing}' in export '{name}'"
        ));
    }

    Ok(BridgeExport {
        name: name.to_string(),
        source_file,
        reads: parse_ident_csv(reads_inner),
        writes: parse_ident_csv(writes_inner),
    })
}

fn parse_ident_csv(inner: &str) -> Vec<String> {
    inner
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Scans `<project_dir>/os_bridge/*.aware`, recomputes their FIPS 180-4 SHA-256
/// hashes, discovers exported functions, preserves existing `bridge.lock`
/// permissions (falling back to standard defaults for `io.aware` / `fs.aware`),
/// and writes `<project_dir>/bridge.lock`.
pub fn generate_bridge_lock(project_dir: &Path) -> Result<BridgeLock, String> {
    let bridge_dir = project_dir.join("os_bridge");
    if !bridge_dir.is_dir() {
        return Err(format!(
            "bridge directory '{}' does not exist",
            bridge_dir.display()
        ));
    }

    let lock_path = project_dir.join("bridge.lock");
    let existing_exports: HashMap<String, BridgeExport> = fs::read_to_string(&lock_path)
        .ok()
        .and_then(|txt| BridgeLock::parse(&txt).ok())
        .map(|lock| lock.exports)
        .unwrap_or_default();

    let mut aware_files: Vec<(String, PathBuf)> = Vec::new();
    let entries = fs::read_dir(&bridge_dir).map_err(|err| {
        format!(
            "failed to read bridge directory '{}': {err}",
            bridge_dir.display()
        )
    })?;

    for entry in entries {
        let entry = entry.map_err(|err| format!("failed to read directory entry: {err}"))?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("aware") {
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| format!("non-UTF-8 bridge filename '{}'", path.display()))?;
            aware_files.push((format!("os_bridge/{file_name}"), path));
        }
    }

    // Also scan drop-in user extensions under `<project_dir>/ext/<name>/<name>.aware`.
    let ext_root = project_dir.join("ext");
    if ext_root.is_dir() {
        let ext_entries = fs::read_dir(&ext_root).map_err(|err| {
            format!(
                "failed to read extensions directory '{}': {err}",
                ext_root.display()
            )
        })?;
        for entry in ext_entries {
            let entry = entry.map_err(|err| format!("failed to read ext directory entry: {err}"))?;
            let sub = entry.path();
            if !sub.is_dir() {
                continue;
            }
            let Some(ext_name) = sub.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_valid_module_prefix(ext_name) {
                continue;
            }
            let aware_path = sub.join(format!("{ext_name}.aware"));
            if aware_path.is_file() {
                aware_files.push((format!("ext/{ext_name}/{ext_name}.aware"), aware_path));
            }
        }
    }
    aware_files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut locked_files = Vec::new();
    let mut export_entries: Vec<BridgeExport> = Vec::new();

    for (rel_path, abs_path) in aware_files {
        let bytes = fs::read(&abs_path)
            .map_err(|err| format!("failed to read '{}': {err}", abs_path.display()))?;
        let digest = sha256_hex(&bytes);
        let source = String::from_utf8(bytes)
            .map_err(|err| format!("'{}' is not valid UTF-8: {err}", rel_path))?;

        let tokens = Lexer::new(&source)
            .tokenize()
            .map_err(|err| format!("failed to lex '{rel_path}': {err}"))?;
        let program = Parser::new(tokens)
            .parse_program()
            .map_err(|err| format!("failed to parse '{rel_path}': {err}"))?;

        locked_files.push(LockedBridgeFile {
            path: rel_path.clone(),
            sha256: digest,
        });

        let is_ext = ext_name_from_aware_path(&rel_path).is_some();
        let file_exports = extract_boundary_exports(&rel_path, &program, is_ext, &existing_exports)?;
        export_entries.extend(file_exports);
    }

    export_entries.sort_by(|a, b| a.name.cmp(&b.name));

    let mut content = String::new();
    content.push_str("# Aware OS Bridge Manifest (bridge.lock)\n");
    content.push_str("# Generated by `awarec lock` — recompute with `awarec lock` after editing os_bridge/ or ext/.\n");
    content.push_str("# Format:\n");
    content.push_str("#   file <os_bridge/path.aware | ext/<name>/<name>.aware> sha256=<64-hex-sha256>\n");
    content.push_str("#   export <symbol> from <path> r=[...] w=[...]\n\n");

    for lf in &locked_files {
        content.push_str(&format!("file {} sha256={}\n", lf.path, lf.sha256));
    }
    if !export_entries.is_empty() {
        content.push('\n');
    }
    for exp in &export_entries {
        content.push_str(&format!(
            "export {} from {} r=[{}] w=[{}]\n",
            exp.name,
            exp.source_file,
            exp.reads.join(", "),
            exp.writes.join(", ")
        ));
    }

    let lock = BridgeLock::parse(&content)?;
    fs::write(&lock_path, content)
        .map_err(|err| format!("failed to write '{}': {err}", lock_path.display()))?;
    Ok(lock)
}

fn collect_called_names_in_expr(expr: &Expr, out: &mut HashSet<String>) {
    match expr {
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident(name, _) = callee.as_ref() {
                out.insert(name.clone());
            }
            collect_called_names_in_expr(callee, out);
            for a in args {
                collect_called_names_in_expr(a, out);
            }
        }
        Expr::FieldAccess { object, .. } | Expr::Unary { operand: object, .. }
        | Expr::Cast { expr: object, .. } | Expr::Alive { target: object, .. } => {
            collect_called_names_in_expr(object, out);
        }
        Expr::Index { object, index, .. } => {
            collect_called_names_in_expr(object, out);
            collect_called_names_in_expr(index, out);
        }
        Expr::Binary { left, right, .. } => {
            collect_called_names_in_expr(left, out);
            collect_called_names_in_expr(right, out);
        }
        Expr::StructLit { fields, .. } => {
            for (_, v, _) in fields {
                collect_called_names_in_expr(v, out);
            }
        }
        Expr::ArrayLit { elements, .. } => {
            for e in elements {
                collect_called_names_in_expr(e, out);
            }
        }
        Expr::ArrayRepeat { value, .. } | Expr::StrFrom { value, .. } => {
            collect_called_names_in_expr(value, out);
        }
        _ => {}
    }
}

fn collect_called_names_in_stmt(stmt: &Stmt, out: &mut HashSet<String>) {
    match stmt {
        Stmt::Let { value, .. } | Stmt::Expr { expr: value, .. } => {
            collect_called_names_in_expr(value, out);
        }
        Stmt::Assign { target, value, .. } => {
            collect_called_names_in_expr(target, out);
            collect_called_names_in_expr(value, out);
        }
        Stmt::IfAlive {
            target,
            then_branch,
            else_branch,
            ..
        } => {
            collect_called_names_in_expr(target, out);
            collect_called_names_in_block(then_branch, out);
            collect_called_names_in_block(else_branch, out);
        }
        Stmt::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            collect_called_names_in_expr(condition, out);
            collect_called_names_in_block(then_branch, out);
            if let Some(eb) = else_branch {
                match eb {
                    ElseBranch::Block(b) => collect_called_names_in_block(b, out),
                    ElseBranch::If(nested) => collect_called_names_in_stmt(nested, out),
                }
            }
        }
        Stmt::While { condition, body, .. } => {
            collect_called_names_in_expr(condition, out);
            collect_called_names_in_block(body, out);
        }
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParallelFor {
            start, end, body, ..
        } => {
            collect_called_names_in_expr(start, out);
            collect_called_names_in_expr(end, out);
            collect_called_names_in_block(body, out);
        }
        Stmt::Match { scrutinee, arms, .. } => {
            collect_called_names_in_expr(scrutinee, out);
            for arm in arms {
                collect_called_names_in_block(&arm.body, out);
            }
        }
        Stmt::TryCatch {
            try_block,
            catch_block,
            ..
        } => {
            collect_called_names_in_block(try_block, out);
            if let Some(cb) = catch_block {
                collect_called_names_in_block(cb, out);
            }
        }
        Stmt::Brief { body, .. }
        | Stmt::Loan { body, .. }
        | Stmt::Mock { body, .. }
        | Stmt::Forall { body, .. } => collect_called_names_in_block(body, out),
        Stmt::Return { value: Some(v), .. } | Stmt::Fail { message: Some(v), .. } => {
            collect_called_names_in_expr(v, out);
        }
        Stmt::Return { value: None, .. }
        | Stmt::Fail { message: None, .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. } => {}
    }
}

fn collect_called_names_in_block(block: &Block, out: &mut HashSet<String>) {
    for stmt in &block.stmts {
        collect_called_names_in_stmt(stmt, out);
    }
}

fn extract_boundary_exports(
    rel_path: &str,
    program: &Program,
    is_ext: bool,
    existing_exports: &HashMap<String, BridgeExport>,
) -> Result<Vec<BridgeExport>, String> {
    let mut exports = Vec::new();
    let mut fn_names_in_file: HashSet<String> = HashSet::new();
    let mut called_by_wrappers: HashSet<String> = HashSet::new();

    for item in &program.items {
        if let Item::Fn(f) = item {
            fn_names_in_file.insert(f.name.clone());
            collect_called_names_in_block(&f.body, &mut called_by_wrappers);
            if is_ext && (!f.has_reads_clause || !f.has_writes_clause) {
                return Err(format!(
                    "extension '{}' function '{}' must declare explicit r [...] w [...] effects",
                    rel_path, f.name
                ));
            }
            let (reads, writes) = if f.has_reads_clause || f.has_writes_clause {
                (f.reads.clone(), f.writes.clone())
            } else if let Some(prev) = existing_exports.get(&f.name) {
                (prev.reads.clone(), prev.writes.clone())
            } else {
                default_bridge_permissions(&f.name, f)
            };
            exports.push(BridgeExport {
                name: f.name.clone(),
                source_file: rel_path.to_string(),
                reads,
                writes,
            });
        }
    }

    // Export unwrapped contract-annotated `extern fn`s (filtering internal raw bindings called by wrappers).
    for item in &program.items {
        if let Item::ExternFn(ext) = item {
            if ext.has_reads_clause
                && ext.has_writes_clause
                && !fn_names_in_file.contains(&ext.name)
                && !called_by_wrappers.contains(&ext.name)
                && !ext.name.starts_with("aware_rt_")
                && !ext.name.starts_with("aware_sdl_")
                && !ext.name.starts_with("aware_gfx3d_")
                && !ext.name.starts_with("aware_audio_")
                && !ext.name.starts_with("aware_net_")
            {
                exports.push(BridgeExport {
                    name: ext.name.clone(),
                    source_file: rel_path.to_string(),
                    reads: ext.reads.clone(),
                    writes: ext.writes.clone(),
                });
            }
        }
    }

    Ok(exports)
}

fn default_bridge_permissions(name: &str, f: &FnDecl) -> (Vec<String>, Vec<String>) {
    if f.has_reads_clause || f.has_writes_clause {
        return (f.reads.clone(), f.writes.clone());
    }
    match name {
        "os_log" | "os_println" => (vec![], vec!["OsConsole".to_string()]),
        "fs_read" | "fs_exists" => (vec!["OsFs".to_string()], vec![]),
        "fs_write" => (vec![], vec!["OsFs".to_string()]),
        "proc_exec" => (vec![], vec!["OsProc".to_string()]),
        "cli_argc" | "cli_argv" => (vec!["OsProc".to_string()], vec![]),
        "display_open" | "display_clear" | "display_draw_rect" | "display_load_bmp"
        | "display_draw_texture" | "display_free_texture" | "display_draw_text"
        | "display_present" | "display_close" => (vec![], vec!["Display".to_string()]),
        "input_poll" | "input_key_down" | "input_mouse_x" | "input_mouse_y"
        | "input_mouse_down" => (vec!["Input".to_string()], vec![]),
        "audio_beep" | "audio_play_wav" => (vec![], vec!["Audio".to_string()]),
        "time_ticks_ms" | "time_delta" | "time_sleep_ms" => (vec!["Time".to_string()], vec![]),
        _ => (vec!["OsBridge".to_string()], vec!["OsBridge".to_string()]),
    }
}

/// Verified project metadata returned by Stage 3 for downstream Stage 4 codegen.
#[derive(Debug, Clone)]
pub struct AuditedProject {
    pub merged_program: Program,
    pub bridge_modules: Vec<(String, Program)>,
    pub imported_files: Vec<String>,
    pub fn_source_files: HashMap<String, String>,
    pub warnings: Vec<AuditWarning>,
    pub project_root: Option<PathBuf>,
}

/// Entry point used by `awarec` CLI: locates `bridge.lock` in the project root,
/// verifies hashes of locked `/os_bridge/` files, resolves multi-file `import`
/// graphs with cycle detection and Two-Zone isolation, and runs Stage 3 AI-Audit.
#[cfg(test)]
pub fn audit_project_file(
    source_path: &Path,
    program: &Program,
) -> Result<AuditedProject, Vec<AuditError>> {
    audit_project_file_with_options(source_path, program, false)
}

/// Entry point used by `awarec` CLI with explicit test-mode toggle (enables `mock (...)` blocks).
pub fn audit_project_file_with_options(
    source_path: &Path,
    program: &Program,
    test_mode: bool,
) -> Result<AuditedProject, Vec<AuditError>> {
    let abs_source = normalize_abs_path(&resolve_abs_path(source_path));
    let project_root = find_project_root(&abs_source);

    let (rel_source, mut bridge_lock, mut bridge_modules) = if let Some(ref root) = project_root {
        let rel = abs_source
            .strip_prefix(root)
            .map(|p| normalize_rel_path(&p.to_string_lossy()))
            .unwrap_or_else(|_| normalize_rel_path(&source_path.to_string_lossy()));

        let lock_path = root.join("bridge.lock");
        let lock_text = fs::read_to_string(&lock_path).map_err(|err| {
            vec![AuditError {
                rule: AuditRule::OsBridge,
                file: lock_path.display().to_string(),
                span: None,
                message: format!("failed to read bridge.lock: {err}"),
                help: Some("run 'awarec lock' to regenerate bridge.lock".to_string()),
            }]
        })?;
        let lock = BridgeLock::parse(&lock_text).map_err(|msg| {
            vec![AuditError {
                rule: AuditRule::OsBridge,
                file: "bridge.lock".to_string(),
                span: None,
                message: msg,
                help: Some("fix bridge.lock syntax or regenerate it with 'awarec lock'".to_string()),
            }]
        })?;

        let mut modules = Vec::new();
        let mut errors = Vec::new();
        for locked in &lock.files {
            let full_path = root.join(&locked.path);
            let bytes = match fs::read(&full_path) {
                Ok(b) => b,
                Err(err) => {
                    errors.push(AuditError {
                        rule: AuditRule::OsBridge,
                        file: "bridge.lock".to_string(),
                        span: None,
                        message: format!(
                            "locked bridge file '{}' could not be read: {err}",
                            locked.path
                        ),
                        help: Some(format!(
                            "restore '{}' or run 'awarec lock' to update bridge.lock",
                            locked.path
                        )),
                    });
                    continue;
                }
            };

            let actual_hash = sha256_hex(&bytes);
            if actual_hash != locked.sha256 {
                errors.push(AuditError {
                    rule: AuditRule::OsBridge,
                    file: locked.path.clone(),
                    span: None,
                    message: format!(
                        "SHA-256 mismatch against bridge.lock (expected {}, found {})",
                        locked.sha256, actual_hash
                    ),
                    help: Some(
                        "if this /os_bridge/ change is intentional, run 'awarec lock' to update bridge.lock; otherwise revert the modified bridge file"
                            .to_string(),
                    ),
                });
                continue;
            }

            // If we are directly auditing this bridge file, reuse the already-parsed AST.
            if locked.path == rel {
                modules.push((locked.path.clone(), program.clone()));
                continue;
            }

            let src_text = match String::from_utf8(bytes) {
                Ok(s) => s,
                Err(err) => {
                    errors.push(AuditError {
                        rule: AuditRule::OsBridge,
                        file: locked.path.clone(),
                        span: None,
                        message: format!("bridge file is not valid UTF-8: {err}"),
                        help: None,
                    });
                    continue;
                }
            };
            let tokens = match Lexer::new(&src_text).tokenize() {
                Ok(t) => t,
                Err(err) => {
                    errors.push(AuditError {
                        rule: AuditRule::OsBridge,
                        file: locked.path.clone(),
                        span: Some(err.span),
                        message: format!("failed to lex bridge file: {}", err.message),
                        help: None,
                    });
                    continue;
                }
            };
            match Parser::new(tokens).parse_program() {
                Ok(parsed) => modules.push((locked.path.clone(), parsed)),
                Err(err) => {
                    errors.push(AuditError {
                        rule: AuditRule::OsBridge,
                        file: locked.path.clone(),
                        span: Some(err.span),
                        message: format!("failed to parse bridge file: {}", err.message),
                        help: None,
                    });
                }
            }
        }

        if !errors.is_empty() {
            return Err(errors);
        }

        (rel, Some(lock), modules)
    } else {
        (
            normalize_rel_path(&source_path.to_string_lossy()),
            None,
            Vec::new(),
        )
    };

    // Enforce Rule 4 outward-import isolation on all locked /os_bridge/ and /ext/ modules.
    if let Some(ref root) = project_root {
        let mut bridge_import_errors = Vec::new();
        for (bpath, bprog) in &bridge_modules {
            let b_is_ext = ext_name_from_aware_path(bpath).is_some();
            let b_abs = normalize_abs_path(&root.join(bpath));
            let b_dir = b_abs.parent().unwrap_or(root.as_path());
            for item in &bprog.items {
                if let Item::Import(imp) = item {
                    let target_abs = normalize_abs_path(&b_dir.join(&imp.path));
                    let target_rel = display_rel_path(&target_abs, Some(root.as_path()));
                    let allowed_zone = if b_is_ext {
                        is_under_os_bridge(&target_rel)
                            || ext_name_from_aware_path(&target_rel).is_some()
                    } else {
                        is_under_os_bridge(&target_rel)
                    };
                    if !allowed_zone {
                        let zone_label = if b_is_ext { "extension" } else { "/os_bridge/" };
                        bridge_import_errors.push(AuditError {
                            rule: AuditRule::OsBridge,
                            file: bpath.clone(),
                            span: Some(imp.span),
                            message: format!(
                                "{zone_label} file '{bpath}' cannot import '{}' outside boundary (inward-only rule)",
                                imp.path
                            ),
                            help: None,
                        });
                    } else if bridge_lock
                        .as_ref()
                        .is_none_or(|lock| !lock.is_locked_file(&target_rel))
                    {
                        bridge_import_errors.push(AuditError {
                            rule: AuditRule::OsBridge,
                            file: bpath.clone(),
                            span: Some(imp.span),
                            message: format!(
                                "boundary file '{bpath}' cannot import unlocked bridge file '{}'",
                                imp.path
                            ),
                            help: Some(
                                "run 'awarec lock' to register the bridge file in bridge.lock"
                                    .to_string(),
                            ),
                        });
                    }
                }
            }
        }
        if !bridge_import_errors.is_empty() {
            return Err(bridge_import_errors);
        }
    }

    // Resolve, namespace (`filename::`), and merge multi-file imports relative to the entry file.
    let loader_root = project_root.as_deref().or_else(|| abs_source.parent());
    let mut loader = ModuleLoader {
        project_root: loader_root,
        bridge_lock: bridge_lock.as_ref(),
        visiting: Vec::new(),
        modules: HashMap::new(),
        load_order: Vec::new(),
        next_mod_id: 1,
        imported_files: Vec::new(),
        dropin_ext_modules: Vec::new(),
        errors: Vec::new(),
    };
    loader.discover_file(&abs_source, program, true);
    if !loader.errors.is_empty() {
        return Err(loader.errors);
    }

    let (merged_items, imported_fn_meta, std_struct_names) = loader.rewrite_and_merge();
    if !loader.errors.is_empty() {
        return Err(loader.errors);
    }
    let imported_files = loader.imported_files;
    let dropin_ext_modules = loader.dropin_ext_modules;

    // Merge any drop-in `ext/<name>/<name>.aware` modules not yet listed in bridge.lock
    // into `bridge_modules` and the effective `BridgeLock` so Stage 3 enforces their r/w contracts.
    if !dropin_ext_modules.is_empty() {
        let eff_lock = bridge_lock.get_or_insert_with(BridgeLock::default);
        for (ext_rel, ext_prog, ext_exports) in dropin_ext_modules {
            if !bridge_modules.iter().any(|(p, _)| p == &ext_rel) {
                bridge_modules.push((ext_rel.clone(), ext_prog));
            }
            for exp in ext_exports {
                eff_lock.exports.entry(exp.name.clone()).or_insert(exp);
            }
        }
    }

    let mut merged_program = Program {
        items: merged_items,
    };
    let (warnings, reachable_fns) = audit_in_memory_with_meta(
        &rel_source,
        &merged_program,
        bridge_lock.as_ref(),
        &bridge_modules,
        &imported_fn_meta,
        &std_struct_names,
        test_mode,
    )?;

    let fn_source_files: HashMap<String, String> = imported_fn_meta
        .iter()
        .map(|m| (m.mangled_name.clone(), m.source_file.clone()))
        .collect();

    // Tree-shake unreachable `std/` and `lib/` library functions when building an executable with `main`
    // so generated C11 stays minimal and free of `-Wunused-function` warnings.
    let has_main = merged_program
        .items
        .iter()
        .any(|item| matches!(item, Item::Fn(f) if f.name == "main"));
    if has_main {
        merged_program.items.retain(|item| match item {
            Item::Fn(f) => {
                let is_library_fn = fn_source_files
                    .get(&f.name)
                    .is_some_and(|p| is_under_std(p) || is_under_lib(p));
                !is_library_fn || reachable_fns.contains(&f.name)
            }
            _ => true,
        });
    }

    Ok(AuditedProject {
        merged_program,
        bridge_modules,
        imported_files,
        fn_source_files,
        warnings,
        project_root,
    })
}

#[derive(Debug, Clone)]
struct ImportCeilingRecord {
    importer_rel: String,
    reads: BTreeSet<String>,
    writes: BTreeSet<String>,
}

#[derive(Debug, Clone)]
struct ConstOverrideRecord {
    const_name: String,
    value: ArrayLen,
    span: Span,
    importer_abs: PathBuf,
    importer_rel: String,
}

#[derive(Debug, Clone)]
struct LoadedModule {
    id: usize,
    rel_path: String,
    stem: String,
    is_entry: bool,
    program: Program,
    direct_imports: HashMap<String, PathBuf>,
    own_fns: HashSet<String>,
    own_consts: HashSet<String>,
    own_structs: HashSet<String>,
    own_enums: HashSet<String>,
    own_comps: HashSet<String>,
    ceilings: Vec<ImportCeilingRecord>,
    const_overrides: Vec<ConstOverrideRecord>,
}

/// Per-imported-function ceiling and origin metadata carried from `ModuleLoader` into Stage 3.
#[derive(Debug, Clone)]
struct ImportedFnMeta {
    mangled_name: String,
    orig_name: String,
    source_file: String,
    allowed_reads: BTreeSet<String>,
    allowed_writes: BTreeSet<String>,
    ceiling_sources: Vec<String>,
    span: Span,
}

struct ModuleLoader<'a> {
    project_root: Option<&'a Path>,
    bridge_lock: Option<&'a BridgeLock>,
    visiting: Vec<PathBuf>,
    modules: HashMap<PathBuf, LoadedModule>,
    load_order: Vec<PathBuf>,
    next_mod_id: usize,
    imported_files: Vec<String>,
    dropin_ext_modules: Vec<(String, Program, Vec<BridgeExport>)>,
    errors: Vec<AuditError>,
}

fn is_valid_module_prefix(stem: &str) -> bool {
    let mut chars = stem.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn mangle_mod_symbol(mod_id: usize, stem: &str, name: &str) -> String {
    if mod_id == 0 {
        name.to_string()
    } else {
        format!("m{mod_id}_{stem}__{name}")
    }
}

fn demangle_mod_symbol(name: &str) -> &str {
    if let Some(rest) = name.strip_prefix('m') {
        let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len > 0 {
            let after_digits = &rest[digits_len..];
            if let Some(after_us) = after_digits.strip_prefix('_') {
                if let Some((_, orig)) = after_us.split_once("__") {
                    if !orig.is_empty() {
                        return orig;
                    }
                }
            }
        }
    }
    name
}

impl<'a> ModuleLoader<'a> {
    fn discover_file(&mut self, abs_path: &Path, prog: &Program, is_entry: bool) {
        let current_rel = display_rel_path(abs_path, self.project_root);
        let current_in_bridge = is_under_os_bridge(&current_rel);
        let current_dir = abs_path.parent().unwrap_or(Path::new("."));

        self.visiting.push(abs_path.to_path_buf());

        let mut direct_imports: HashMap<String, PathBuf> = HashMap::new();
        let mut prefix_rel_paths: HashMap<String, String> = HashMap::new();
        let mut child_ceilings: Vec<(PathBuf, ImportCeilingRecord)> = Vec::new();
        let mut child_overrides: Vec<(PathBuf, Vec<ConstOverrideRecord>)> = Vec::new();

        for item in &prog.items {
            let Item::Import(imp) = item else { continue };
            let norm_imp = normalize_rel_path(&imp.path);
            let rel_candidate = normalize_abs_path(&current_dir.join(&imp.path));
            let target_abs = if !rel_candidate.is_file()
                && (is_under_os_bridge(&norm_imp)
                    || is_under_std(&norm_imp)
                    || is_under_lib(&norm_imp)
                    || is_under_ext(&norm_imp))
            {
                if let Some(root) = self.project_root {
                    let root_candidate = normalize_abs_path(&root.join(&imp.path));
                    let root_rel = display_rel_path(&root_candidate, self.project_root);
                    if root_candidate.is_file()
                        || ((is_under_os_bridge(&norm_imp)
                            || ext_name_from_aware_path(&norm_imp).is_some())
                            && self
                                .bridge_lock
                                .is_some_and(|lock| lock.is_locked_file(&root_rel)))
                    {
                        root_candidate
                    } else {
                        rel_candidate
                    }
                } else {
                    rel_candidate
                }
            } else {
                rel_candidate
            };
            let target_rel = display_rel_path(&target_abs, self.project_root);
            let target_in_bridge = is_under_os_bridge(&target_rel);
            let target_is_ext = ext_name_from_aware_path(&target_rel).is_some();

            // Rule 4: Two-Zone OS Bridge import isolation (`os_bridge/` stays strictly isolated from core and `ext/`).
            if current_in_bridge && !target_in_bridge {
                self.errors.push(AuditError {
                    rule: AuditRule::OsBridge,
                    file: current_rel.clone(),
                    span: Some(imp.span),
                    message: format!(
                        "/os_bridge/ file '{current_rel}' cannot import '{}' outside /os_bridge/ (inward-only rule)",
                        imp.path
                    ),
                    help: None,
                });
                continue;
            }

            if !imp.const_overrides.is_empty() && (target_in_bridge || target_is_ext) {
                self.errors.push(AuditError {
                    rule: AuditRule::TypeSafety,
                    file: current_rel.clone(),
                    span: Some(imp.span),
                    message: format!(
                        "cannot use 'with (...)' compile-time const overrides on bridge/extension import '{}'",
                        imp.path
                    ),
                    help: Some(
                        "compile-time 'with (...)' overrides apply only to pure Aware modules (such as 'lib/' or local '.aware' files)"
                            .to_string(),
                    ),
                });
                continue;
            }

            if target_in_bridge {
                let locked = self
                    .bridge_lock
                    .is_some_and(|lock| lock.is_locked_file(&target_rel));
                if !locked {
                    self.errors.push(AuditError {
                        rule: AuditRule::OsBridge,
                        file: current_rel.clone(),
                        span: Some(imp.span),
                        message: format!(
                            "cannot import unapproved /os_bridge/ file '{}' not listed in bridge.lock",
                            imp.path
                        ),
                        help: Some(format!(
                            "check the path or run 'awarec lock' to register '{}' in bridge.lock",
                            imp.path
                        )),
                    });
                } else if !current_in_bridge {
                    // Core importing a locked /os_bridge/ module: its symbols are already
                    // loaded into Zone 1 `bridge_modules` (do not merge raw externs into core).
                    if !self.imported_files.contains(&target_rel) {
                        self.imported_files.push(target_rel);
                    }
                }
                continue;
            }

            // Explicit user extension boundary (`ext/<name>/<name>.aware`):
            // verified via `bridge.lock` when pinned, or loaded drop-in with explicit r/w contracts.
            if target_is_ext {
                let already_locked = self
                    .bridge_lock
                    .is_some_and(|lock| lock.is_locked_file(&target_rel));
                if !already_locked
                    && !self
                        .dropin_ext_modules
                        .iter()
                        .any(|(p, _, _)| p == &target_rel)
                {
                    let src = match fs::read_to_string(&target_abs) {
                        Ok(s) => s,
                        Err(err) => {
                            self.errors.push(AuditError {
                                rule: AuditRule::OsBridge,
                                file: current_rel.clone(),
                                span: Some(imp.span),
                                message: format!(
                                    "failed to load user extension '{}': {err}",
                                    imp.path
                                ),
                                help: Some(format!(
                                    "ensure '{target_rel}' exists under ext/<name>/<name>.aware"
                                )),
                            });
                            continue;
                        }
                    };
                    let tokens = match Lexer::new(&src).tokenize() {
                        Ok(t) => t,
                        Err(err) => {
                            self.errors.push(AuditError {
                                rule: AuditRule::TypeSafety,
                                file: target_rel.clone(),
                                span: Some(err.span),
                                message: format!("failed to lex extension: {}", err.message),
                                help: None,
                            });
                            continue;
                        }
                    };
                    let ext_prog = match Parser::new(tokens).parse_program() {
                        Ok(p) => p,
                        Err(err) => {
                            self.errors.push(AuditError {
                                rule: AuditRule::TypeSafety,
                                file: target_rel.clone(),
                                span: Some(err.span),
                                message: format!("failed to parse extension: {}", err.message),
                                help: None,
                            });
                            continue;
                        }
                    };
                    // Enforce inward-only imports on drop-in extensions.
                    let ext_dir = target_abs.parent().unwrap_or(Path::new("."));
                    let mut bad_imp = false;
                    for eitem in &ext_prog.items {
                        if let Item::Import(eimp) = eitem {
                            let child_abs = normalize_abs_path(&ext_dir.join(&eimp.path));
                            let child_rel = display_rel_path(&child_abs, self.project_root);
                            if !is_under_os_bridge(&child_rel)
                                && ext_name_from_aware_path(&child_rel).is_none()
                            {
                                self.errors.push(AuditError {
                                    rule: AuditRule::OsBridge,
                                    file: target_rel.clone(),
                                    span: Some(eimp.span),
                                    message: format!(
                                        "extension file '{target_rel}' cannot import '{}' outside boundary (inward-only rule)",
                                        eimp.path
                                    ),
                                    help: None,
                                });
                                bad_imp = true;
                            }
                        }
                    }
                    if bad_imp {
                        continue;
                    }
                    let empty_existing = HashMap::new();
                    match extract_boundary_exports(&target_rel, &ext_prog, true, &empty_existing) {
                        Ok(exports) => {
                            self.dropin_ext_modules.push((
                                target_rel.clone(),
                                ext_prog,
                                exports,
                            ));
                        }
                        Err(msg) => {
                            self.errors.push(AuditError {
                                rule: AuditRule::ReadsWritesContract,
                                file: target_rel.clone(),
                                span: Some(imp.span),
                                message: msg,
                                help: Some(
                                    "declare explicit `r [...] w [...]` clauses on every `fn` inside ext/<name>/<name>.aware"
                                        .to_string(),
                                ),
                            });
                            continue;
                        }
                    }
                }
                if !self.imported_files.contains(&target_rel) {
                    self.imported_files.push(target_rel);
                }
                continue;
            }

            // Derive automatic `filename::` module prefix from file stem.
            let stem = Path::new(&imp.path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            if !is_valid_module_prefix(&stem) {
                self.errors.push(AuditError {
                    rule: AuditRule::TypeSafety,
                    file: current_rel.clone(),
                    span: Some(imp.span),
                    message: format!(
                        "invalid import module prefix '{stem}' derived from '{}': filename stem must be a valid identifier",
                        imp.path
                    ),
                    help: None,
                });
                continue;
            }

            // Reject colliding prefixes from two different files in the same importing file.
            if let Some(prev_abs) = direct_imports.get(&stem) {
                if *prev_abs != target_abs {
                    let prev_rel = prefix_rel_paths
                        .get(&stem)
                        .cloned()
                        .unwrap_or_else(|| prev_abs.display().to_string());
                    self.errors.push(AuditError {
                        rule: AuditRule::TypeSafety,
                        file: current_rel.clone(),
                        span: Some(imp.span),
                        message: format!(
                            "colliding import module prefix '{stem}': both '{prev_rel}' and '{target_rel}' map to '{stem}::'"
                        ),
                        help: None,
                    });
                    continue;
                }
            } else {
                direct_imports.insert(stem.clone(), target_abs.clone());
                prefix_rel_paths.insert(stem.clone(), target_rel.clone());
            }

            let ceiling = ImportCeilingRecord {
                importer_rel: current_rel.clone(),
                reads: imp.reads.iter().cloned().collect(),
                writes: imp.writes.iter().cloned().collect(),
            };

            // Cycle detection
            if let Some(cycle_pos) = self.visiting.iter().position(|p| p == &target_abs) {
                let mut chain: Vec<String> = self.visiting[cycle_pos..]
                    .iter()
                    .map(|p| display_rel_path(p, self.project_root))
                    .collect();
                chain.push(target_rel);
                self.errors.push(AuditError {
                    rule: AuditRule::TypeSafety,
                    file: current_rel.clone(),
                    span: Some(imp.span),
                    message: format!("circular import detected: {}", chain.join(" -> ")),
                    help: None,
                });
                continue;
            }

            let override_recs: Vec<ConstOverrideRecord> = imp
                .const_overrides
                .iter()
                .map(|ov| ConstOverrideRecord {
                    const_name: ov.name.clone(),
                    value: ov.value.clone(),
                    span: ov.span,
                    importer_abs: abs_path.to_path_buf(),
                    importer_rel: current_rel.clone(),
                })
                .collect();

            // Deduplication (diamond / repeated imports) while recording every caller's ceiling and overrides.
            if let Some(existing) = self.modules.get_mut(&target_abs) {
                existing.ceilings.push(ceiling);
                existing.const_overrides.extend(override_recs);
                continue;
            }

            let src = match fs::read_to_string(&target_abs) {
                Ok(s) => s,
                Err(err) => {
                    self.errors.push(AuditError {
                        rule: AuditRule::TypeSafety,
                        file: current_rel.clone(),
                        span: Some(imp.span),
                        message: format!(
                            "failed to load imported module '{}': {err}",
                            imp.path
                        ),
                        help: Some(format!(
                            "verify the path relative to '{current_rel}', or use a project-root-relative path like 'std/str.aware', 'lib/<name>/<name>.aware', or 'os_bridge/fs.aware'"
                        )),
                    });
                    continue;
                }
            };
            let tokens = match Lexer::new(&src).tokenize() {
                Ok(t) => t,
                Err(err) => {
                    self.errors.push(AuditError {
                        rule: AuditRule::TypeSafety,
                        file: target_rel,
                        span: Some(err.span),
                        message: format!("failed to lex imported module: {}", err.message),
                        help: None,
                    });
                    continue;
                }
            };
            let child_prog = match Parser::new(tokens).parse_program() {
                Ok(p) => p,
                Err(err) => {
                    self.errors.push(AuditError {
                        rule: AuditRule::TypeSafety,
                        file: target_rel,
                        span: Some(err.span),
                        message: format!("failed to parse imported module: {}", err.message),
                        help: None,
                    });
                    continue;
                }
            };

            self.discover_file(&target_abs, &child_prog, false);
            child_ceilings.push((target_abs.clone(), ceiling));
            if !override_recs.is_empty() {
                child_overrides.push((target_abs, override_recs));
            }
        }

        for (target_abs, ceiling) in child_ceilings {
            if let Some(child) = self.modules.get_mut(&target_abs) {
                child.ceilings.push(ceiling);
            }
        }
        for (target_abs, recs) in child_overrides {
            if let Some(child) = self.modules.get_mut(&target_abs) {
                child.const_overrides.extend(recs);
            }
        }

        self.visiting.pop();

        let id = if is_entry {
            0
        } else {
            let assigned = self.next_mod_id;
            self.next_mod_id += 1;
            assigned
        };
        let stem = abs_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("mod")
            .to_string();

        let mut own_fns = HashSet::new();
        let mut own_consts = HashSet::new();
        let mut own_structs = HashSet::new();
        let mut own_enums = HashSet::new();
        let mut own_comps = HashSet::new();

        for item in &prog.items {
            match item {
                Item::Fn(f) => {
                    own_fns.insert(f.name.clone());
                }
                Item::Const(c) => {
                    own_consts.insert(c.name.clone());
                }
                Item::Struct(s) => {
                    own_structs.insert(s.name.clone());
                }
                Item::Enum(e) => {
                    own_enums.insert(e.name.clone());
                }
                Item::Component(c) | Item::LeaseComponent(c) => {
                    own_comps.insert(c.name.clone());
                }
                Item::Import(_) | Item::ExternFn(_) => {}
            }
        }

        if !is_entry && !self.imported_files.contains(&current_rel) {
            self.imported_files.push(current_rel.clone());
        }

        self.modules.insert(
            abs_path.to_path_buf(),
            LoadedModule {
                id,
                rel_path: current_rel,
                stem,
                is_entry,
                program: prog.clone(),
                direct_imports,
                own_fns,
                own_consts,
                own_structs,
                own_enums,
                own_comps,
                ceilings: Vec::new(),
                const_overrides: Vec::new(),
            },
        );
        self.load_order.push(abs_path.to_path_buf());
    }

    fn rewrite_and_merge(&mut self) -> (Vec<Item>, Vec<ImportedFnMeta>, HashSet<String>) {
        let mut merged_items = Vec::new();
        let mut imported_fn_meta = Vec::new();
        let mut std_struct_names = HashSet::new();

        // Seed default top-level Int const values for every loaded module so `with (CONST = N)`
        // overrides can reference literal or importer-defined Int constants (including transitively).
        let mut module_const_types: HashMap<(PathBuf, String), Type> = HashMap::new();
        let mut module_int_consts: HashMap<(PathBuf, String), i64> = HashMap::new();
        for (mpath, m) in &self.modules {
            for item in &m.program.items {
                if let Item::Const(c) = item {
                    module_const_types.insert((mpath.clone(), c.name.clone()), c.ty.clone());
                    let int_val = match &c.value {
                        Expr::IntLit(n, _) => Some(*n),
                        Expr::Unary {
                            op: UnaryOp::Neg,
                            operand,
                            ..
                        } => match operand.as_ref() {
                            Expr::IntLit(n, _) => n.checked_neg(),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(v) = int_val {
                        module_int_consts.insert((mpath.clone(), c.name.clone()), v);
                    }
                }
            }
        }

        // Resolve `with (CONST = VALUE)` overrides top-down (importers before children).
        let mut resolved_overrides: HashMap<PathBuf, HashMap<String, i64>> = HashMap::new();
        for mod_path in self.load_order.iter().rev().cloned().collect::<Vec<_>>() {
            let Some(m) = self.modules.get(&mod_path).cloned() else {
                continue;
            };
            if m.const_overrides.is_empty() {
                continue;
            }
            let mut per_mod: HashMap<String, i64> = HashMap::new();
            for rec in &m.const_overrides {
                match module_const_types.get(&(mod_path.clone(), rec.const_name.clone())) {
                    Some(Type::Int) => {}
                    Some(other_ty) => {
                        self.errors.push(AuditError {
                            rule: AuditRule::TypeSafety,
                            file: rec.importer_rel.clone(),
                            span: Some(rec.span),
                            message: format!(
                                "import 'with' override '{}' in '{}' must target an 'Int' constant, found '{}'",
                                rec.const_name, m.rel_path, other_ty
                            ),
                            help: None,
                        });
                        continue;
                    }
                    None => {
                        self.errors.push(AuditError {
                            rule: AuditRule::TypeSafety,
                            file: rec.importer_rel.clone(),
                            span: Some(rec.span),
                            message: format!(
                                "cannot override unknown constant '{}' in '{}'",
                                rec.const_name, m.rel_path
                            ),
                            help: Some(format!(
                                "run 'awarec api {}' to inspect available constants",
                                m.rel_path
                            )),
                        });
                        continue;
                    }
                }

                let resolved_val = match &rec.value {
                    ArrayLen::Lit(0) => {
                        self.errors.push(AuditError {
                            rule: AuditRule::TypeSafety,
                            file: rec.importer_rel.clone(),
                            span: Some(rec.span),
                            message: format!(
                                "import 'with' override '{}' must be a positive integer (> 0)",
                                rec.const_name
                            ),
                            help: None,
                        });
                        continue;
                    }
                    ArrayLen::Lit(n) => *n as i64,
                    ArrayLen::Const(ref_name) => {
                        let lookup_key = if let Some((prefix, sym)) = ref_name.split_once("::") {
                            self.modules
                                .get(&rec.importer_abs)
                                .and_then(|im| im.direct_imports.get(prefix))
                                .map(|tpath| (tpath.clone(), sym.to_string()))
                        } else {
                            Some((rec.importer_abs.clone(), ref_name.clone()))
                        };
                        match lookup_key.and_then(|k| {
                            module_const_types
                                .get(&k)
                                .map(|ty| (ty.clone(), module_int_consts.get(&k).copied()))
                        }) {
                            Some((Type::Int, Some(v))) if v > 0 => v,
                            Some((Type::Int, Some(v))) => {
                                self.errors.push(AuditError {
                                    rule: AuditRule::TypeSafety,
                                    file: rec.importer_rel.clone(),
                                    span: Some(rec.span),
                                    message: format!(
                                        "import 'with' override '{} = {}' must be positive (> 0), found {}",
                                        rec.const_name, ref_name, v
                                    ),
                                    help: None,
                                });
                                continue;
                            }
                            Some((other_ty, _)) => {
                                self.errors.push(AuditError {
                                    rule: AuditRule::TypeSafety,
                                    file: rec.importer_rel.clone(),
                                    span: Some(rec.span),
                                    message: format!(
                                        "import 'with' override '{} = {}' requires an 'Int' constant, found '{}'",
                                        rec.const_name, ref_name, other_ty
                                    ),
                                    help: None,
                                });
                                continue;
                            }
                            None => {
                                self.errors.push(AuditError {
                                    rule: AuditRule::TypeSafety,
                                    file: rec.importer_rel.clone(),
                                    span: Some(rec.span),
                                    message: format!(
                                        "unknown constant '{}' in import 'with' override for '{}'",
                                        ref_name, rec.const_name
                                    ),
                                    help: None,
                                });
                                continue;
                            }
                        }
                    }
                };

                if let Some(&prev) = per_mod.get(&rec.const_name) {
                    if prev != resolved_val {
                        self.errors.push(AuditError {
                            rule: AuditRule::TypeSafety,
                            file: rec.importer_rel.clone(),
                            span: Some(rec.span),
                            message: format!(
                                "conflicting import 'with' override for '{}' in '{}': {} vs {}",
                                rec.const_name, m.rel_path, prev, resolved_val
                            ),
                            help: Some(
                                "use the same compile-time value across all imports of this module"
                                    .to_string(),
                            ),
                        });
                        continue;
                    }
                }
                per_mod.insert(rec.const_name.clone(), resolved_val);
                module_int_consts.insert((mod_path.clone(), rec.const_name.clone()), resolved_val);
            }
            if !per_mod.is_empty() {
                resolved_overrides.insert(mod_path, per_mod);
            }
        }

        // Collect all global ECS component names across all loaded modules.
        let mut global_comps: HashSet<String> = HashSet::new();
        for m in self.modules.values() {
            global_comps.extend(m.own_comps.iter().cloned());
        }
        let mut bridge_exports: HashSet<String> = self
            .bridge_lock
            .map(|l| l.exports.keys().cloned().collect())
            .unwrap_or_default();
        for (_, _, exts) in &self.dropin_ext_modules {
            for e in exts {
                bridge_exports.insert(e.name.clone());
            }
        }

        let order = self.load_order.clone();
        for mod_path in order {
            let Some(m) = self.modules.get(&mod_path).cloned() else {
                continue;
            };

            // Compute strictest effective ceiling across all import sites for this module.
            let (allowed_reads, allowed_writes, ceiling_sources) = if m.is_entry {
                (BTreeSet::new(), BTreeSet::new(), Vec::new())
            } else {
                let mut r_iter = m.ceilings.iter().map(|c| &c.reads);
                let mut w_iter = m.ceilings.iter().map(|c| &c.writes);
                let inter_r = match r_iter.next() {
                    Some(first) => {
                        let mut acc = first.clone();
                        for next in r_iter {
                            acc = acc.intersection(next).cloned().collect();
                        }
                        acc
                    }
                    None => BTreeSet::new(),
                };
                let inter_w = match w_iter.next() {
                    Some(first) => {
                        let mut acc = first.clone();
                        for next in w_iter {
                            acc = acc.intersection(next).cloned().collect();
                        }
                        acc
                    }
                    None => BTreeSet::new(),
                };
                let mut sources: Vec<String> = m
                    .ceilings
                    .iter()
                    .map(|c| c.importer_rel.clone())
                    .collect();
                sources.sort();
                sources.dedup();
                (inter_r, inter_w, sources)
            };

            // Build hints for unprefixed uses of imported symbols in this module.
            let mut unprefixed_hints: HashMap<String, (String, String)> = HashMap::new();
            for (prefix, target_abs) in &m.direct_imports {
                if let Some(target) = self.modules.get(target_abs) {
                    for sym in target
                        .own_fns
                        .iter()
                        .chain(target.own_consts.iter())
                        .chain(target.own_structs.iter())
                        .chain(target.own_enums.iter())
                    {
                        if !m.own_fns.contains(sym)
                            && !m.own_consts.contains(sym)
                            && !m.own_structs.contains(sym)
                            && !m.own_enums.contains(sym)
                            && !global_comps.contains(sym)
                            && !bridge_exports.contains(sym)
                            && !is_builtin_pure_fn(sym)
                        {
                            unprefixed_hints
                                .entry(sym.clone())
                                .or_insert_with(|| (prefix.clone(), target.rel_path.clone()));
                        }
                    }
                }
            }

            let mut rewriter = ModuleRewriter {
                current: &m,
                modules: &self.modules,
                unprefixed_hints: &unprefixed_hints,
                errors: &mut self.errors,
            };

            for item in &m.program.items {
                match item {
                    Item::Import(_) => {}
                    Item::Const(c) => {
                        let mut nc = c.clone();
                        nc.name = mangle_mod_symbol(m.id, &m.stem, &c.name);
                        nc.ty = rewriter.rewrite_type(&c.ty, c.span);
                        nc.value = if let Some(&ov_val) = resolved_overrides
                            .get(&mod_path)
                            .and_then(|map| map.get(&c.name))
                        {
                            Expr::IntLit(ov_val, c.span)
                        } else {
                            rewriter.rewrite_expr(&c.value, &[])
                        };
                        merged_items.push(Item::Const(nc));
                    }
                    Item::Component(c) => {
                        let mut nc = c.clone();
                        if let Some(ArrayLen::Const(name)) = &c.capacity {
                            nc.capacity =
                                Some(ArrayLen::Const(rewriter.resolve_const_len_name(name, c.span)));
                        }
                        for f in &mut nc.fields {
                            f.ty = rewriter.rewrite_type(&f.ty, f.span);
                        }
                        merged_items.push(Item::Component(nc));
                    }
                    Item::LeaseComponent(c) => {
                        let mut nc = c.clone();
                        if let Some(ArrayLen::Const(name)) = &c.capacity {
                            nc.capacity =
                                Some(ArrayLen::Const(rewriter.resolve_const_len_name(name, c.span)));
                        }
                        for f in &mut nc.fields {
                            f.ty = rewriter.rewrite_type(&f.ty, f.span);
                        }
                        merged_items.push(Item::LeaseComponent(nc));
                    }
                    Item::Struct(s) => {
                        let mut ns = s.clone();
                        ns.name = mangle_mod_symbol(m.id, &m.stem, &s.name);
                        if !m.is_entry && (is_under_std(&m.rel_path) || is_under_lib(&m.rel_path)) {
                            std_struct_names.insert(ns.name.clone());
                        }
                        for f in &mut ns.fields {
                            f.ty = rewriter.rewrite_type(&f.ty, f.span);
                        }
                        merged_items.push(Item::Struct(ns));
                    }
                    Item::Enum(e) => {
                        let mut ne = e.clone();
                        ne.name = mangle_mod_symbol(m.id, &m.stem, &e.name);
                        for v in &mut ne.variants {
                            if let Some(pty) = &v.payload {
                                v.payload = Some(rewriter.rewrite_type(pty, v.span));
                            }
                        }
                        merged_items.push(Item::Enum(ne));
                    }
                    Item::ExternFn(e) => {
                        let mut ne = e.clone();
                        for p in &mut ne.params {
                            p.ty = rewriter.rewrite_type(&p.ty, p.span);
                        }
                        ne.return_type = rewriter.rewrite_type(&e.return_type, e.span);
                        merged_items.push(Item::ExternFn(ne));
                    }
                    Item::Fn(f) => {
                        let mangled = mangle_mod_symbol(m.id, &m.stem, &f.name);
                        let mut nf = f.clone();
                        nf.name = mangled.clone();
                        for p in &mut nf.params {
                            p.ty = rewriter.rewrite_type(&p.ty, p.span);
                        }
                        nf.return_type = rewriter.rewrite_type(&f.return_type, f.span);
                        let mut scopes: Vec<HashSet<String>> =
                            vec![f.params.iter().map(|p| p.name.clone()).collect()];
                        nf.body = rewriter.rewrite_block(&f.body, &mut scopes);

                        if !m.is_entry {
                            imported_fn_meta.push(ImportedFnMeta {
                                mangled_name: mangled,
                                orig_name: f.name.clone(),
                                source_file: m.rel_path.clone(),
                                allowed_reads: allowed_reads.clone(),
                                allowed_writes: allowed_writes.clone(),
                                ceiling_sources: ceiling_sources.clone(),
                                span: f.span,
                            });
                        }
                        merged_items.push(Item::Fn(nf));
                    }
                }
            }
        }

        (merged_items, imported_fn_meta, std_struct_names)
    }
}

struct ModuleRewriter<'a> {
    current: &'a LoadedModule,
    modules: &'a HashMap<PathBuf, LoadedModule>,
    unprefixed_hints: &'a HashMap<String, (String, String)>,
    errors: &'a mut Vec<AuditError>,
}

impl<'a> ModuleRewriter<'a> {
    fn resolve_type_name(&mut self, name: &str, span: Span) -> String {
        if let Some((prefix, sym)) = name.split_once("::") {
            if let Some(target_abs) = self.current.direct_imports.get(prefix) {
                if let Some(target) = self.modules.get(target_abs) {
                    if target.own_structs.contains(sym) || target.own_enums.contains(sym) {
                        return mangle_mod_symbol(target.id, &target.stem, sym);
                    }
                    if target.own_comps.contains(sym) {
                        return sym.to_string();
                    }
                    self.errors.push(AuditError {
                        rule: AuditRule::TypeSafety,
                        file: self.current.rel_path.clone(),
                        span: Some(span),
                        message: format!(
                            "module '{prefix}' ('{}') has no type '{sym}'",
                            target.rel_path
                        ),
                        help: None,
                    });
                    return name.to_string();
                }
            }
            self.errors.push(AuditError {
                rule: AuditRule::TypeSafety,
                file: self.current.rel_path.clone(),
                span: Some(span),
                message: format!(
                    "unknown imported module prefix '{prefix}' in type '{name}'"
                ),
                help: None,
            });
            return name.to_string();
        }

        if self.current.own_structs.contains(name) || self.current.own_enums.contains(name) {
            return mangle_mod_symbol(self.current.id, &self.current.stem, name);
        }
        if let Some((prefix, rel)) = self.unprefixed_hints.get(name) {
            self.errors.push(AuditError {
                rule: AuditRule::TypeSafety,
                file: self.current.rel_path.clone(),
                span: Some(span),
                message: format!(
                    "imported symbol '{name}' from '{rel}' must be referenced with its module prefix '{prefix}::{name}'"
                ),
                help: Some(format!("use '{prefix}::{name}'")),
            });
        }
        name.to_string()
    }

    fn resolve_const_len_name(&mut self, name: &str, span: Span) -> String {
        if let Some((prefix, sym)) = name.split_once("::") {
            if let Some(target_abs) = self.current.direct_imports.get(prefix) {
                if let Some(target) = self.modules.get(target_abs) {
                    if target.own_consts.contains(sym) {
                        return mangle_mod_symbol(target.id, &target.stem, sym);
                    }
                    self.errors.push(AuditError {
                        rule: AuditRule::TypeSafety,
                        file: self.current.rel_path.clone(),
                        span: Some(span),
                        message: format!(
                            "module '{prefix}' ('{}') has no const '{sym}'",
                            target.rel_path
                        ),
                        help: None,
                    });
                    return name.to_string();
                }
            }
            self.errors.push(AuditError {
                rule: AuditRule::TypeSafety,
                file: self.current.rel_path.clone(),
                span: Some(span),
                message: format!(
                    "unknown imported module prefix '{prefix}' in array length '{name}'"
                ),
                help: None,
            });
            return name.to_string();
        }

        if self.current.own_consts.contains(name) {
            return mangle_mod_symbol(self.current.id, &self.current.stem, name);
        }
        if let Some((prefix, rel)) = self.unprefixed_hints.get(name) {
            self.errors.push(AuditError {
                rule: AuditRule::TypeSafety,
                file: self.current.rel_path.clone(),
                span: Some(span),
                message: format!(
                    "imported symbol '{name}' from '{rel}' must be referenced with its module prefix '{prefix}::{name}'"
                ),
                help: Some(format!("use '{prefix}::{name}'")),
            });
        }
        name.to_string()
    }

    fn rewrite_type(&mut self, ty: &Type, span: Span) -> Type {
        match ty {
            Type::Named(n) => Type::Named(self.resolve_type_name(n, span)),
            Type::FixedStr(len) => Type::FixedStr(match len {
                ArrayLen::Lit(n) => ArrayLen::Lit(*n),
                ArrayLen::Const(c) => ArrayLen::Const(self.resolve_const_len_name(c, span)),
            }),
            Type::List(inner) => Type::List(Box::new(self.rewrite_type(inner, span))),
            Type::Array(inner, len) => {
                let new_inner = self.rewrite_type(inner, span);
                let new_len = match len {
                    ArrayLen::Lit(n) => ArrayLen::Lit(*n),
                    ArrayLen::Const(c) => ArrayLen::Const(self.resolve_const_len_name(c, span)),
                };
                Type::Array(Box::new(new_inner), new_len)
            }
            Type::Slice(inner) => Type::Slice(Box::new(self.rewrite_type(inner, span))),
            other => other.clone(),
        }
    }

    fn rewrite_block(&mut self, block: &Block, scopes: &mut Vec<HashSet<String>>) -> Block {
        scopes.push(HashSet::new());
        let stmts = block
            .stmts
            .iter()
            .map(|s| self.rewrite_stmt(s, scopes))
            .collect();
        scopes.pop();
        Block {
            stmts,
            span: block.span,
        }
    }

    fn rewrite_stmt(&mut self, stmt: &Stmt, scopes: &mut Vec<HashSet<String>>) -> Stmt {
        match stmt {
            Stmt::Let {
                name,
                mutable,
                ty,
                value,
                span,
            } => {
                let new_ty = ty.as_ref().map(|t| self.rewrite_type(t, *span));
                let new_val = self.rewrite_expr(value, scopes);
                if let Some(top) = scopes.last_mut() {
                    top.insert(name.clone());
                }
                Stmt::Let {
                    name: name.clone(),
                    mutable: *mutable,
                    ty: new_ty,
                    value: new_val,
                    span: *span,
                }
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => Stmt::Assign {
                target: self.rewrite_expr(target, scopes),
                op: *op,
                value: self.rewrite_expr(value, scopes),
                span: *span,
            },
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                span,
            } => Stmt::IfAlive {
                target: self.rewrite_expr(target, scopes),
                then_branch: self.rewrite_block(then_branch, scopes),
                else_branch: self.rewrite_block(else_branch, scopes),
                span: *span,
            },
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                span,
            } => Stmt::If {
                condition: self.rewrite_expr(condition, scopes),
                then_branch: self.rewrite_block(then_branch, scopes),
                else_branch: else_branch.as_ref().map(|eb| match eb {
                    ElseBranch::Block(b) => ElseBranch::Block(self.rewrite_block(b, scopes)),
                    ElseBranch::If(nested) => {
                        ElseBranch::If(Box::new(self.rewrite_stmt(nested, scopes)))
                    }
                }),
                span: *span,
            },
            Stmt::While {
                condition,
                body,
                span,
            } => Stmt::While {
                condition: self.rewrite_expr(condition, scopes),
                body: self.rewrite_block(body, scopes),
                span: *span,
            },
            Stmt::ForRange {
                var,
                var_span,
                start,
                end,
                body,
                span,
            } => {
                let ns = self.rewrite_expr(start, scopes);
                let ne = self.rewrite_expr(end, scopes);
                scopes.push(HashSet::from([var.clone()]));
                let nb = self.rewrite_block(body, scopes);
                scopes.pop();
                Stmt::ForRange {
                    var: var.clone(),
                    var_span: *var_span,
                    start: ns,
                    end: ne,
                    body: nb,
                    span: *span,
                }
            }
            Stmt::ParallelFor {
                var,
                var_span,
                start,
                end,
                body,
                span,
            } => {
                let ns = self.rewrite_expr(start, scopes);
                let ne = self.rewrite_expr(end, scopes);
                scopes.push(HashSet::from([var.clone()]));
                let nb = self.rewrite_block(body, scopes);
                scopes.pop();
                Stmt::ParallelFor {
                    var: var.clone(),
                    var_span: *var_span,
                    start: ns,
                    end: ne,
                    body: nb,
                    span: *span,
                }
            }
            Stmt::Match {
                scrutinee,
                arms,
                span,
            } => {
                let ns = self.rewrite_expr(scrutinee, scopes);
                let mut new_arms = Vec::with_capacity(arms.len());
                for arm in arms {
                    let resolved_enum = self.resolve_type_name(&arm.enum_name, arm.span);
                    let mut arm_scope = HashSet::new();
                    if let Some(b) = &arm.binding {
                        arm_scope.insert(b.clone());
                    }
                    scopes.push(arm_scope);
                    let nb = self.rewrite_block(&arm.body, scopes);
                    scopes.pop();
                    new_arms.push(crate::parser::MatchArm {
                        enum_name: resolved_enum,
                        variant_name: arm.variant_name.clone(),
                        binding: arm.binding.clone(),
                        binding_span: arm.binding_span,
                        body: nb,
                        span: arm.span,
                    });
                }
                Stmt::Match {
                    scrutinee: ns,
                    arms: new_arms,
                    span: *span,
                }
            }
            Stmt::TryCatch {
                policy,
                components,
                try_block,
                catch_binding,
                catch_block,
                span,
            } => {
                let ntry = self.rewrite_block(try_block, scopes);
                let ncatch = catch_block.as_ref().map(|cb| {
                    let mut sc = HashSet::new();
                    if let Some(b) = catch_binding {
                        sc.insert(b.clone());
                    }
                    scopes.push(sc);
                    let b = self.rewrite_block(cb, scopes);
                    scopes.pop();
                    b
                });
                Stmt::TryCatch {
                    policy: *policy,
                    components: components.clone(),
                    try_block: ntry,
                    catch_binding: catch_binding.clone(),
                    catch_block: ncatch,
                    span: *span,
                }
            }
            Stmt::Brief { body, span } => Stmt::Brief {
                body: self.rewrite_block(body, scopes),
                span: *span,
            },
            Stmt::Loan { body, span } => Stmt::Loan {
                body: self.rewrite_block(body, scopes),
                span: *span,
            },
            Stmt::Mock {
                bindings,
                body,
                span,
            } => {
                let new_bindings = bindings
                    .iter()
                    .map(|b| MockBinding {
                        bridge_fn: b.bridge_fn.clone(),
                        bridge_span: b.bridge_span,
                        stub_fn: self.resolve_mock_stub_name(&b.stub_fn, b.stub_span),
                        stub_span: b.stub_span,
                        span: b.span,
                    })
                    .collect();
                Stmt::Mock {
                    bindings: new_bindings,
                    body: self.rewrite_block(body, scopes),
                    span: *span,
                }
            }
            Stmt::Forall {
                params,
                runs,
                seed,
                body,
                span,
            } => {
                let new_params: Vec<ForallParam> = params
                    .iter()
                    .map(|p| ForallParam {
                        name: p.name.clone(),
                        ty: self.rewrite_type(&p.ty, p.span),
                        span: p.span,
                    })
                    .collect();
                let sc: HashSet<String> = new_params.iter().map(|p| p.name.clone()).collect();
                scopes.push(sc);
                let nb = self.rewrite_block(body, scopes);
                scopes.pop();
                Stmt::Forall {
                    params: new_params,
                    runs: *runs,
                    seed: *seed,
                    body: nb,
                    span: *span,
                }
            }
            Stmt::Return { value, span } => Stmt::Return {
                value: value.as_ref().map(|e| self.rewrite_expr(e, scopes)),
                span: *span,
            },
            Stmt::Fail { message, span } => Stmt::Fail {
                message: message.as_ref().map(|e| self.rewrite_expr(e, scopes)),
                span: *span,
            },
            Stmt::Break { span } => Stmt::Break { span: *span },
            Stmt::Continue { span } => Stmt::Continue { span: *span },
            Stmt::Expr { expr, span } => Stmt::Expr {
                expr: self.rewrite_expr(expr, scopes),
                span: *span,
            },
        }
    }

    fn resolve_mock_stub_name(&mut self, name: &str, span: Span) -> String {
        if let Some((prefix, sym)) = name.split_once("::") {
            if let Some(target_abs) = self.current.direct_imports.get(prefix) {
                if let Some(target) = self.modules.get(target_abs) {
                    if target.own_fns.contains(sym) {
                        return mangle_mod_symbol(target.id, &target.stem, sym);
                    }
                    self.errors.push(AuditError {
                        rule: AuditRule::TypeSafety,
                        file: self.current.rel_path.clone(),
                        span: Some(span),
                        message: format!(
                            "module '{prefix}' ('{}') has no function '{sym}'",
                            target.rel_path
                        ),
                        help: None,
                    });
                    return name.to_string();
                }
            }
            self.errors.push(AuditError {
                rule: AuditRule::TypeSafety,
                file: self.current.rel_path.clone(),
                span: Some(span),
                message: format!("unknown imported module prefix '{prefix}' in '{name}'"),
                help: None,
            });
            return name.to_string();
        }
        if self.current.own_fns.contains(name) {
            return mangle_mod_symbol(self.current.id, &self.current.stem, name);
        }
        if let Some((prefix, rel)) = self.unprefixed_hints.get(name) {
            self.errors.push(AuditError {
                rule: AuditRule::TypeSafety,
                file: self.current.rel_path.clone(),
                span: Some(span),
                message: format!(
                    "imported symbol '{name}' from '{rel}' must be referenced with its module prefix '{prefix}::{name}'"
                ),
                help: Some(format!("use '{prefix}::{name}'")),
            });
        }
        name.to_string()
    }

    fn rewrite_expr(&mut self, expr: &Expr, scopes: &[HashSet<String>]) -> Expr {
        match expr {
            Expr::Ident(name, span) => {
                let is_local = scopes.iter().any(|s| s.contains(name));
                if !is_local {
                    if self.current.own_fns.contains(name)
                        || self.current.own_consts.contains(name)
                        || self.current.own_enums.contains(name)
                    {
                        return Expr::Ident(
                            mangle_mod_symbol(self.current.id, &self.current.stem, name),
                            *span,
                        );
                    }
                    if let Some((prefix, rel)) = self.unprefixed_hints.get(name) {
                        self.errors.push(AuditError {
                            rule: AuditRule::TypeSafety,
                            file: self.current.rel_path.clone(),
                            span: Some(*span),
                            message: format!(
                                "imported symbol '{name}' from '{rel}' must be referenced with its module prefix '{prefix}::{name}'"
                            ),
                            help: Some(format!("use '{prefix}::{name}'")),
                        });
                    }
                }
                Expr::Ident(name.clone(), *span)
            }
            Expr::Path { segments, span } => {
                if let Some(first) = segments.first() {
                    if let Some(target_abs) = self.current.direct_imports.get(first) {
                        if let Some(target) = self.modules.get(target_abs) {
                            if segments.len() == 2 {
                                let sym = &segments[1];
                                if target.own_fns.contains(sym) || target.own_consts.contains(sym) {
                                    return Expr::Ident(
                                        mangle_mod_symbol(target.id, &target.stem, sym),
                                        *span,
                                    );
                                }
                                if target.own_comps.contains(sym) {
                                    return Expr::Ident(sym.clone(), *span);
                                }
                                self.errors.push(AuditError {
                                    rule: AuditRule::TypeSafety,
                                    file: self.current.rel_path.clone(),
                                    span: Some(*span),
                                    message: format!(
                                        "module '{first}' ('{}') has no function or constant '{sym}'",
                                        target.rel_path
                                    ),
                                    help: None,
                                });
                                return expr.clone();
                            } else if segments.len() == 3 {
                                let ename = &segments[1];
                                let variant = &segments[2];
                                if target.own_enums.contains(ename) {
                                    return Expr::Path {
                                        segments: vec![
                                            mangle_mod_symbol(target.id, &target.stem, ename),
                                            variant.clone(),
                                        ],
                                        span: *span,
                                    };
                                }
                                self.errors.push(AuditError {
                                    rule: AuditRule::TypeSafety,
                                    file: self.current.rel_path.clone(),
                                    span: Some(*span),
                                    message: format!(
                                        "module '{first}' ('{}') has no enum '{ename}'",
                                        target.rel_path
                                    ),
                                    help: None,
                                });
                                return expr.clone();
                            }
                        }
                    } else if segments.len() == 2 {
                        if self.current.own_enums.contains(first) {
                            return Expr::Path {
                                segments: vec![
                                    mangle_mod_symbol(self.current.id, &self.current.stem, first),
                                    segments[1].clone(),
                                ],
                                span: *span,
                            };
                        }
                        if let Some((prefix, rel)) = self.unprefixed_hints.get(first) {
                            self.errors.push(AuditError {
                                rule: AuditRule::TypeSafety,
                                file: self.current.rel_path.clone(),
                                span: Some(*span),
                                message: format!(
                                    "imported symbol '{first}' from '{rel}' must be referenced with its module prefix '{prefix}::{first}'"
                                ),
                                help: Some(format!("use '{prefix}::{first}'")),
                            });
                        }
                    }
                }
                expr.clone()
            }
            Expr::ListNew { elem_ty, span } => Expr::ListNew {
                elem_ty: elem_ty.as_ref().map(|t| self.rewrite_type(t, *span)),
                span: *span,
            },
            Expr::StrFrom { len, value, span } => Expr::StrFrom {
                len: match len {
                    ArrayLen::Lit(n) => ArrayLen::Lit(*n),
                    ArrayLen::Const(c) => ArrayLen::Const(self.resolve_const_len_name(c, *span)),
                },
                value: Box::new(self.rewrite_expr(value, scopes)),
                span: *span,
            },
            Expr::ArrayLit { elements, span } => Expr::ArrayLit {
                elements: elements
                    .iter()
                    .map(|e| self.rewrite_expr(e, scopes))
                    .collect(),
                span: *span,
            },
            Expr::ArrayRepeat { value, len, span } => Expr::ArrayRepeat {
                value: Box::new(self.rewrite_expr(value, scopes)),
                len: match len {
                    ArrayLen::Lit(n) => ArrayLen::Lit(*n),
                    ArrayLen::Const(c) => ArrayLen::Const(self.resolve_const_len_name(c, *span)),
                },
                span: *span,
            },
            Expr::StructLit { name, fields, span } => Expr::StructLit {
                name: self.resolve_type_name(name, *span),
                fields: fields
                    .iter()
                    .map(|(fname, val, fspan)| {
                        (fname.clone(), self.rewrite_expr(val, scopes), *fspan)
                    })
                    .collect(),
                span: *span,
            },
            Expr::Alive { target, span } => Expr::Alive {
                target: Box::new(self.rewrite_expr(target, scopes)),
                span: *span,
            },
            Expr::Unary { op, operand, span } => Expr::Unary {
                op: *op,
                operand: Box::new(self.rewrite_expr(operand, scopes)),
                span: *span,
            },
            Expr::Cast {
                expr,
                target_ty,
                span,
            } => Expr::Cast {
                expr: Box::new(self.rewrite_expr(expr, scopes)),
                target_ty: self.rewrite_type(target_ty, *span),
                span: *span,
            },
            Expr::Binary {
                left,
                op,
                right,
                span,
            } => Expr::Binary {
                left: Box::new(self.rewrite_expr(left, scopes)),
                op: *op,
                right: Box::new(self.rewrite_expr(right, scopes)),
                span: *span,
            },
            Expr::Call { callee, args, span } => Expr::Call {
                callee: Box::new(self.rewrite_expr(callee, scopes)),
                args: args.iter().map(|a| self.rewrite_expr(a, scopes)).collect(),
                span: *span,
            },
            Expr::FieldAccess {
                object,
                field,
                span,
            } => Expr::FieldAccess {
                object: Box::new(self.rewrite_expr(object, scopes)),
                field: field.clone(),
                span: *span,
            },
            Expr::Index {
                object,
                index,
                span,
            } => Expr::Index {
                object: Box::new(self.rewrite_expr(object, scopes)),
                index: Box::new(self.rewrite_expr(index, scopes)),
                span: *span,
            },
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StringLit(_, _) => expr.clone(),
        }
    }
}

fn normalize_abs_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            PathComponent::CurDir => {}
            PathComponent::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn display_rel_path(abs_path: &Path, project_root: Option<&Path>) -> String {
    if let Some(root) = project_root {
        if let Ok(stripped) = abs_path.strip_prefix(root) {
            return normalize_rel_path(&stripped.to_string_lossy());
        }
    }
    normalize_rel_path(&abs_path.to_string_lossy())
}

/// Runs the full 6-rule Stage 3 audit in memory and returns non-blocking warnings on success.
#[cfg(test)]
pub fn audit_in_memory_with_warnings(
    source_path: &str,
    program: &Program,
    bridge_lock: Option<&BridgeLock>,
    bridge_modules: &[(String, Program)],
) -> Result<Vec<AuditWarning>, Vec<AuditError>> {
    let empty_std_structs = HashSet::new();
    audit_in_memory_with_meta(
        source_path,
        program,
        bridge_lock,
        bridge_modules,
        &[],
        &empty_std_structs,
        false,
    )
    .map(|(warnings, _)| warnings)
}

fn audit_in_memory_with_meta(
    source_path: &str,
    program: &Program,
    bridge_lock: Option<&BridgeLock>,
    bridge_modules: &[(String, Program)],
    imported_fn_meta: &[ImportedFnMeta],
    std_struct_names: &HashSet<String>,
    test_mode: bool,
) -> Result<(Vec<AuditWarning>, HashSet<String>), Vec<AuditError>> {
    let norm_path = normalize_rel_path(source_path);
    let mut auditor = Auditor::new(
        norm_path,
        program,
        bridge_lock,
        bridge_modules,
        imported_fn_meta,
        std_struct_names.clone(),
        test_mode,
    );
    auditor.run();
    if auditor.errors.is_empty() {
        Ok((auditor.warnings, auditor.reachable_fns))
    } else {
        Err(auditor.errors)
    }
}

/// Runs the full 6-rule Stage 3 audit in memory (convenience helper for unit tests).
#[cfg(test)]
pub fn audit_in_memory(
    source_path: &str,
    program: &Program,
    bridge_lock: Option<&BridgeLock>,
    bridge_modules: &[(String, Program)],
) -> Result<(), Vec<AuditError>> {
    audit_in_memory_with_warnings(source_path, program, bridge_lock, bridge_modules).map(|_| ())
}

fn resolve_abs_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

pub fn find_project_root_for(source_path: &Path) -> Option<PathBuf> {
    let abs = normalize_abs_path(&resolve_abs_path(source_path));
    find_project_root(&abs)
}

fn find_project_root(abs_source: &Path) -> Option<PathBuf> {
    let mut dir = abs_source.parent();
    while let Some(current) = dir {
        if current.join("bridge.lock").is_file() {
            return Some(current.to_path_buf());
        }
        dir = current.parent();
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("bridge.lock").is_file() {
            return Some(cwd);
        }
    }
    None
}

fn normalize_rel_path(path: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for comp in Path::new(path).components() {
        match comp {
            PathComponent::CurDir => {}
            PathComponent::Normal(os) => parts.push(os.to_string_lossy().into_owned()),
            PathComponent::ParentDir => parts.push("..".to_string()),
            PathComponent::RootDir | PathComponent::Prefix(_) => {}
        }
    }
    parts.join("/")
}

fn is_builtin_pure_fn(name: &str) -> bool {
    matches!(
        name,
        "int_to_str"
            | "float_to_str"
            | "float_to_str_fixed"
            | "str_to_int"
            | "file_read"
            | "file_read_bytes"
            | "file_write"
            | "file_write_bytes"
            | "sqrt"
            | "sin"
            | "cos"
            | "tan"
            | "floor"
            | "ceil"
            | "round"
            | "trunc"
            | "asin"
            | "acos"
            | "log"
            | "exp"
            | "atan2"
            | "pow"
            | "fmod"
            | "to_float"
            | "to_int"
            | "abs"
            | "min"
            | "max"
            | "clamp"
            | "assert"
    )
}

fn is_under_os_bridge(norm_path: &str) -> bool {
    norm_path.starts_with("os_bridge/") && !norm_path.split('/').any(|seg| seg == "..")
}

fn is_under_std(norm_path: &str) -> bool {
    norm_path.starts_with("std/") && !norm_path.split('/').any(|seg| seg == "..")
}

fn is_under_lib(norm_path: &str) -> bool {
    norm_path.starts_with("lib/") && !norm_path.split('/').any(|seg| seg == "..")
}

fn is_under_ext(norm_path: &str) -> bool {
    norm_path.starts_with("ext/") && !norm_path.split('/').any(|seg| seg == "..")
}

/// If `norm_path` matches the strict drop-in extension convention `ext/<name>/<name>.aware`,
/// returns `Some("<name>")`. Rejects traversal segments and non-matching filenames.
pub fn ext_name_from_aware_path(norm_path: &str) -> Option<&str> {
    let trimmed = norm_path.trim_start_matches("./");
    let mut parts = trimmed.split('/');
    if parts.next()? != "ext" {
        return None;
    }
    let name = parts.next()?;
    let file = parts.next()?;
    if parts.next().is_some() || !is_valid_module_prefix(name) {
        return None;
    }
    if file.strip_suffix(".aware") == Some(name) {
        Some(name)
    } else {
        None
    }
}

// ============================================================================
// Core Stage 3 Auditor
// ============================================================================

struct Auditor<'a> {
    source_path: String,
    current_file: String,
    is_approved_bridge_file: bool,
    test_mode: bool,
    program: &'a Program,
    bridge_lock: Option<&'a BridgeLock>,
    bridge_modules: &'a [(String, Program)],

    components: HashSet<String>,
    lease_components: HashSet<String>,
    comp_field_types: HashMap<(String, String), Type>,
    structs: HashMap<String, &'a StructDecl>,
    enums: HashMap<String, &'a EnumDecl>,
    struct_field_types: HashMap<(String, String), Type>,
    enum_variants: HashMap<(String, String), Option<Type>>,
    const_types: HashMap<String, Type>,
    const_int_values: HashMap<String, i64>,
    const_str_values: HashMap<String, String>,
    fn_decls: HashMap<String, &'a FnDecl>,
    extern_decls: HashSet<String>,
    extern_fn_decls: HashMap<String, &'a ExternFnDecl>,
    extra_fn_return_types: HashMap<String, Type>,
    bridge_fn_names: HashSet<String>,
    bridge_fn_decls: HashMap<String, &'a FnDecl>,
    bridge_exports: HashMap<String, BridgeExport>,
    imported_fn_meta: HashMap<String, ImportedFnMeta>,
    std_struct_names: HashSet<String>,

    /// Per-function direct reads/writes and calls collected during analysis.
    direct_reads: HashMap<String, Vec<(String, Span)>>,
    direct_writes: HashMap<String, Vec<(String, Span)>>,
    direct_calls: HashMap<String, Vec<(String, Span)>>,

    /// Transitive effective reads/writes across the call graph.
    effective_reads: HashMap<String, BTreeSet<String>>,
    effective_writes: HashMap<String, BTreeSet<String>>,

    /// Reachable functions from entry roots (main or bridge exports).
    reachable_fns: HashSet<String>,

    /// Program-wide component field reads & writes across reachable functions.
    global_field_reads: HashSet<(String, String)>,
    global_field_writes: Vec<(String, String, Span, String)>,

    /// Program-wide user struct field reads & writes across reachable functions.
    global_struct_field_reads: HashSet<(String, String)>,
    global_struct_field_writes: Vec<(String, String, Span, String)>,

    errors: Vec<AuditError>,
    warnings: Vec<AuditWarning>,
}

impl<'a> Auditor<'a> {
    fn new(
        source_path: String,
        program: &'a Program,
        bridge_lock: Option<&'a BridgeLock>,
        bridge_modules: &'a [(String, Program)],
        imported_meta: &[ImportedFnMeta],
        std_struct_names: HashSet<String>,
        test_mode: bool,
    ) -> Self {
        let is_approved_bridge_file = bridge_lock
            .map(|lock| lock.is_locked_file(&source_path))
            .unwrap_or(false)
            || ext_name_from_aware_path(&source_path).is_some();

        let mut components = HashSet::new();
        let mut lease_components = HashSet::new();
        let mut comp_field_types = HashMap::new();
        let mut structs = HashMap::new();
        let mut enums = HashMap::new();
        let mut struct_field_types = HashMap::new();
        let mut enum_variants = HashMap::new();
        let mut const_types = HashMap::new();
        let mut const_int_values = HashMap::new();
        let mut const_str_values = HashMap::new();
        let mut fn_decls = HashMap::new();
        let mut extern_decls = HashSet::new();
        let mut extern_fn_decls = HashMap::new();
        let mut extra_fn_return_types = HashMap::new();
        let mut bridge_fn_names = HashSet::new();
        let mut bridge_fn_decls = HashMap::new();

        for item in &program.items {
            match item {
                Item::Component(c) => {
                    components.insert(c.name.clone());
                    for f in &c.fields {
                        comp_field_types.insert((c.name.clone(), f.name.clone()), f.ty.clone());
                    }
                }
                Item::LeaseComponent(c) => {
                    components.insert(c.name.clone());
                    lease_components.insert(c.name.clone());
                    for f in &c.fields {
                        comp_field_types.insert((c.name.clone(), f.name.clone()), f.ty.clone());
                    }
                }
                Item::Struct(s) => {
                    for f in &s.fields {
                        struct_field_types.insert((s.name.clone(), f.name.clone()), f.ty.clone());
                    }
                    structs.insert(s.name.clone(), s);
                }
                Item::Enum(e) => {
                    for v in &e.variants {
                        enum_variants.insert((e.name.clone(), v.name.clone()), v.payload.clone());
                    }
                    enums.insert(e.name.clone(), e);
                }
                Item::ExternFn(e) => {
                    extern_decls.insert(e.name.clone());
                    extern_fn_decls.insert(e.name.clone(), e);
                    extra_fn_return_types.insert(e.name.clone(), e.return_type.clone());
                }
                Item::Import(_) => {}
                Item::Const(c) => {
                    const_types.insert(c.name.clone(), c.ty.clone());
                    if let Some(iv) = const_int_literal_value(&c.value) {
                        const_int_values.insert(c.name.clone(), iv);
                    }
                    if let Expr::StringLit(s, _) = &c.value {
                        const_str_values.insert(c.name.clone(), s.clone());
                    }
                }
                Item::Fn(f) => {
                    fn_decls.insert(f.name.clone(), f);
                }
            }
        }

        for (_, bprog) in bridge_modules {
            for item in &bprog.items {
                match item {
                    Item::Component(c) => {
                        components.insert(c.name.clone());
                        for f in &c.fields {
                            comp_field_types.insert((c.name.clone(), f.name.clone()), f.ty.clone());
                        }
                    }
                    Item::LeaseComponent(c) => {
                        components.insert(c.name.clone());
                        lease_components.insert(c.name.clone());
                        for f in &c.fields {
                            comp_field_types.insert((c.name.clone(), f.name.clone()), f.ty.clone());
                        }
                    }
                    Item::Struct(s) => {
                        for f in &s.fields {
                            struct_field_types
                                .insert((s.name.clone(), f.name.clone()), f.ty.clone());
                        }
                        structs.insert(s.name.clone(), s);
                    }
                    Item::Enum(e) => {
                        for v in &e.variants {
                            enum_variants
                                .insert((e.name.clone(), v.name.clone()), v.payload.clone());
                        }
                        enums.insert(e.name.clone(), e);
                    }
                    Item::Fn(f) => {
                        bridge_fn_names.insert(f.name.clone());
                        bridge_fn_decls.insert(f.name.clone(), f);
                        extra_fn_return_types.insert(f.name.clone(), f.return_type.clone());
                    }
                    Item::ExternFn(e) => {
                        extra_fn_return_types.insert(e.name.clone(), e.return_type.clone());
                    }
                    Item::Const(c) => {
                        const_types.insert(c.name.clone(), c.ty.clone());
                        if let Some(iv) = const_int_literal_value(&c.value) {
                            const_int_values.insert(c.name.clone(), iv);
                        }
                        if let Expr::StringLit(s, _) = &c.value {
                            const_str_values.insert(c.name.clone(), s.clone());
                        }
                    }
                    Item::Import(_) => {}
                }
            }
        }

        let bridge_exports = bridge_lock
            .map(|lock| lock.exports.clone())
            .unwrap_or_default();

        Self {
            current_file: source_path.clone(),
            source_path,
            is_approved_bridge_file,
            test_mode,
            program,
            bridge_lock,
            bridge_modules,
            components,
            lease_components,
            comp_field_types,
            structs,
            enums,
            struct_field_types,
            enum_variants,
            const_types,
            const_int_values,
            const_str_values,
            fn_decls,
            extern_decls,
            extern_fn_decls,
            extra_fn_return_types,
            bridge_fn_names,
            bridge_fn_decls,
            bridge_exports,
            imported_fn_meta: imported_meta
                .iter()
                .map(|m| (m.mangled_name.clone(), m.clone()))
                .collect(),
            std_struct_names,
            direct_reads: HashMap::new(),
            direct_writes: HashMap::new(),
            direct_calls: HashMap::new(),
            effective_reads: HashMap::new(),
            effective_writes: HashMap::new(),
            reachable_fns: HashSet::new(),
            global_field_reads: HashSet::new(),
            global_field_writes: Vec::new(),
            global_struct_field_reads: HashSet::new(),
            global_struct_field_writes: Vec::new(),
            errors: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn run(&mut self) {
        self.collect_direct_accesses_and_calls();
        self.compute_transitive_contracts();

        // Rule 4: Two-Zone OS Bridge & bridge.lock
        self.check_rule4_os_bridge();

        // Rule 1: Orphan Functions
        self.check_rule1_orphan_functions();

        // Rule 3: Explicit reads / writes Contracts
        self.check_rule3_contracts();

        // Import caller-enforced r/w ceiling checks
        self.check_import_ceilings();

        // Rule 5: Component-Scoped try / catch
        self.check_rule5_try_catch();

        // Rule 6: Mandatory alive() Guards
        self.check_rule6_alive_guards();

        // Struct & enum definition checks (duplicate fields, cyclic value containment)
        self.check_struct_and_enum_defs();

        // List<T>, Str<N>, local type inference, and expression type safety
        self.check_list_type_safety();

        // Swappable test bridge `mock (...) { ... }` validation
        self.check_mock_blocks();

        // Property-based test `forall (...) { ... }` validation
        self.check_forall_blocks();

        // Scoped temporary memory `brief { ... }` loop & escape analysis
        self.check_brief_rules();

        // Top-level const validation, mutability checks, and break/continue loop checks
        self.check_consts_and_loop_control();

        // Pure, race-free `parallel_for` checks
        self.check_parallel_for_safety();

        // Rule 2: Unread Variables & Dead-End Writes
        self.check_rule2_unread_and_dead_writes();

        // Non-blocking compiler warnings (e.g., try rollback inside loops)
        self.check_performance_warnings();
    }

    fn check_import_ceilings(&mut self) {
        let mut metas: Vec<ImportedFnMeta> = self.imported_fn_meta.values().cloned().collect();
        metas.sort_by(|a, b| {
            a.source_file
                .cmp(&b.source_file)
                .then_with(|| a.orig_name.cmp(&b.orig_name))
        });

        for meta in metas {
            let Some(&f) = self.fn_decls.get(&meta.mangled_name) else {
                continue;
            };
            if (is_under_std(&meta.source_file) || is_under_lib(&meta.source_file))
                && !self.reachable_fns.contains(&meta.mangled_name)
            {
                continue;
            }
            let mut used_reads: BTreeSet<String> = f.reads.iter().cloned().collect();
            if let Some(eff_r) = self.effective_reads.get(&meta.mangled_name) {
                used_reads.extend(eff_r.iter().cloned());
            }
            let mut used_writes: BTreeSet<String> = f.writes.iter().cloned().collect();
            if let Some(eff_w) = self.effective_writes.get(&meta.mangled_name) {
                used_writes.extend(eff_w.iter().cloned());
            }

            let cap_r_str: Vec<&str> = meta.allowed_reads.iter().map(String::as_str).collect();
            let cap_w_str: Vec<&str> = meta.allowed_writes.iter().map(String::as_str).collect();
            let sources = meta.ceiling_sources.join(", ");

            for comp in used_reads {
                if !meta.allowed_reads.contains(&comp) {
                    let mut sug_r = meta.allowed_reads.clone();
                    sug_r.insert(comp.clone());
                    let sug_r_str: Vec<&str> = sug_r.iter().map(String::as_str).collect();
                    let sug_w_str: Vec<&str> = meta.allowed_writes.iter().map(String::as_str).collect();
                    self.push_error_with_help(
                        AuditRule::ReadsWritesContract,
                        meta.source_file.clone(),
                        Some(meta.span),
                        format!(
                            "imported file '{}' function '{}' reads '{}', which exceeds the import ceiling r [{}] (enforced by: {})",
                            meta.source_file,
                            meta.orig_name,
                            comp,
                            cap_r_str.join(", "),
                            sources
                        ),
                        format!(
                            "widen the import ceiling in '{sources}' to: import \"{}\" r [{}] w [{}];",
                            meta.source_file,
                            sug_r_str.join(", "),
                            sug_w_str.join(", ")
                        ),
                    );
                }
            }

            for comp in used_writes {
                if !meta.allowed_writes.contains(&comp) {
                    let mut sug_w = meta.allowed_writes.clone();
                    sug_w.insert(comp.clone());
                    let sug_r_str: Vec<&str> = meta.allowed_reads.iter().map(String::as_str).collect();
                    let sug_w_str: Vec<&str> = sug_w.iter().map(String::as_str).collect();
                    self.push_error_with_help(
                        AuditRule::ReadsWritesContract,
                        meta.source_file.clone(),
                        Some(meta.span),
                        format!(
                            "imported file '{}' function '{}' writes '{}', which exceeds the import ceiling w [{}] (enforced by: {})",
                            meta.source_file,
                            meta.orig_name,
                            comp,
                            cap_w_str.join(", "),
                            sources
                        ),
                        format!(
                            "widen the import ceiling in '{sources}' to: import \"{}\" r [{}] w [{}];",
                            meta.source_file,
                            sug_r_str.join(", "),
                            sug_w_str.join(", ")
                        ),
                    );
                }
            }
        }
    }

    fn make_type_env(&self, f: &FnDecl) -> TypeEnv {
        TypeEnv::from_fn(
            f,
            &self.fn_decls,
            &self.extra_fn_return_types,
            &self.const_types,
            &self.const_int_values,
            &self.comp_field_types,
            &self.struct_field_types,
            &self.enum_variants,
        )
    }

    fn fn_source_file(&self, fn_name: &str) -> String {
        self.imported_fn_meta
            .get(fn_name)
            .map(|m| m.source_file.clone())
            .unwrap_or_else(|| self.source_path.clone())
    }

    fn display_fn_name(&self, fn_name: &str) -> String {
        self.imported_fn_meta
            .get(fn_name)
            .map(|m| m.orig_name.clone())
            .unwrap_or_else(|| demangle_mod_symbol(fn_name).to_string())
    }

    fn push_warning(
        &mut self,
        file: impl Into<String>,
        span: Option<Span>,
        message: impl Into<String>,
    ) {
        let mut f = file.into();
        if f == self.source_path && self.current_file != self.source_path {
            f = self.current_file.clone();
        }
        self.warnings.push(AuditWarning {
            file: f,
            span,
            message: message.into(),
        });
    }

    fn push_error(
        &mut self,
        rule: AuditRule,
        file: impl Into<String>,
        span: Option<Span>,
        message: impl Into<String>,
    ) {
        self.push_error_opt_help(rule, file, span, message, None);
    }

    fn push_error_with_help(
        &mut self,
        rule: AuditRule,
        file: impl Into<String>,
        span: Option<Span>,
        message: impl Into<String>,
        help: impl Into<String>,
    ) {
        self.push_error_opt_help(rule, file, span, message, Some(help.into()));
    }

    fn push_error_opt_help(
        &mut self,
        rule: AuditRule,
        file: impl Into<String>,
        span: Option<Span>,
        message: impl Into<String>,
        help: Option<String>,
    ) {
        let mut f = file.into();
        if f == self.source_path && self.current_file != self.source_path {
            f = self.current_file.clone();
        }
        self.errors.push(AuditError {
            rule,
            file: f,
            span,
            message: message.into(),
            help,
        });
    }

    // ------------------------------------------------------------------------
    // Pre-pass: direct component reads, writes, and function calls
    // ------------------------------------------------------------------------

    fn collect_direct_accesses_and_calls(&mut self) {
        for item in &self.program.items {
            if let Item::Fn(f) = item {
                let mut reads = Vec::new();
                let mut writes = Vec::new();
                let mut calls = Vec::new();
                let mut env = self.make_type_env(f);
                self.scan_block_accesses(&f.body, &mut env, &mut reads, &mut writes, &mut calls);
                self.direct_reads.insert(f.name.clone(), reads);
                self.direct_writes.insert(f.name.clone(), writes);
                self.direct_calls.insert(f.name.clone(), calls);
            }
        }
    }

    fn scan_block_accesses(
        &self,
        block: &Block,
        env: &mut TypeEnv,
        reads: &mut Vec<(String, Span)>,
        writes: &mut Vec<(String, Span)>,
        calls: &mut Vec<(String, Span)>,
    ) {
        env.push_scope();
        for stmt in &block.stmts {
            self.scan_stmt_accesses(stmt, env, reads, writes, calls);
        }
        env.pop_scope();
    }

    fn resolve_lease_intrinsic<'b>(&self, expr: &'b Expr) -> Option<(&'b str, &'b str)> {
        if let Expr::Call { callee, .. } = expr {
            if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                if let Expr::Ident(comp, _) = object.as_ref() {
                    if self.lease_components.contains(comp)
                        && (field == "spawn" || field == "tick")
                    {
                        return Some((comp.as_str(), field.as_str()));
                    }
                }
            }
        }
        None
    }

    fn scan_stmt_accesses(
        &self,
        stmt: &Stmt,
        env: &mut TypeEnv,
        reads: &mut Vec<(String, Span)>,
        writes: &mut Vec<(String, Span)>,
        calls: &mut Vec<(String, Span)>,
    ) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.scan_expr_accesses(value, env, reads, writes, calls);
                let resolved = ty.clone().or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                // Index expressions inside LHS are always read.
                self.scan_assign_target_subexprs(target, env, reads, writes, calls);
                if let Some((comp, span)) = self.resolve_expr_component(target, env) {
                    if *op != AssignOp::Assign {
                        reads.push((comp.clone(), span));
                    }
                    writes.push((comp, span));
                }
                self.scan_expr_accesses(value, env, reads, writes, calls);
            }
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                ..
            } => {
                if let Some((comp, span)) = self.resolve_expr_component(target, env) {
                    reads.push((comp, span));
                }
                self.scan_expr_accesses(target, env, reads, writes, calls);
                self.scan_block_accesses(then_branch, env, reads, writes, calls);
                self.scan_block_accesses(else_branch, env, reads, writes, calls);
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.scan_expr_accesses(condition, env, reads, writes, calls);
                self.scan_block_accesses(then_branch, env, reads, writes, calls);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => {
                            self.scan_block_accesses(b, env, reads, writes, calls);
                        }
                        ElseBranch::If(nested) => {
                            self.scan_stmt_accesses(nested, env, reads, writes, calls);
                        }
                    }
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.scan_expr_accesses(condition, env, reads, writes, calls);
                self.scan_block_accesses(body, env, reads, writes, calls);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParallelFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.scan_expr_accesses(start, env, reads, writes, calls);
                self.scan_expr_accesses(end, env, reads, writes, calls);
                env.push_scope();
                env.insert(var.clone(), Type::Int);
                for s in &body.stmts {
                    self.scan_stmt_accesses(s, env, reads, writes, calls);
                }
                env.pop_scope();
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.scan_expr_accesses(scrutinee, env, reads, writes, calls);
                for arm in arms {
                    env.push_scope();
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(payload_ty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            env.insert(binding.clone(), payload_ty.clone());
                        }
                    }
                    for s in &arm.body.stmts {
                        self.scan_stmt_accesses(s, env, reads, writes, calls);
                    }
                    env.pop_scope();
                }
            }
            Stmt::TryCatch {
                try_block,
                catch_binding,
                catch_block,
                ..
            } => {
                self.scan_block_accesses(try_block, env, reads, writes, calls);
                if let Some(cb) = catch_block {
                    env.push_scope();
                    if let Some(binding) = catch_binding {
                        env.insert(binding.clone(), Type::String);
                    }
                    for s in &cb.stmts {
                        self.scan_stmt_accesses(s, env, reads, writes, calls);
                    }
                    env.pop_scope();
                }
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } => {
                self.scan_block_accesses(body, env, reads, writes, calls);
            }
            Stmt::Mock { bindings, body, .. } => {
                for b in bindings {
                    calls.push((b.stub_fn.clone(), b.stub_span));
                }
                self.scan_block_accesses(body, env, reads, writes, calls);
            }
            Stmt::Forall { params, body, .. } => {
                env.push_scope();
                for p in params {
                    env.insert(p.name.clone(), env.resolve_type(&p.ty));
                }
                for s in &body.stmts {
                    self.scan_stmt_accesses(s, env, reads, writes, calls);
                }
                env.pop_scope();
            }
            Stmt::Return { value, .. } => {
                if let Some(expr) = value {
                    self.scan_expr_accesses(expr, env, reads, writes, calls);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Fail { message, .. } => {
                if let Some(expr) = message {
                    self.scan_expr_accesses(expr, env, reads, writes, calls);
                }
            }
            Stmt::Expr { expr, .. } => {
                self.scan_expr_accesses(expr, env, reads, writes, calls);
            }
        }
    }

    fn scan_assign_target_subexprs(
        &self,
        target: &Expr,
        env: &TypeEnv,
        reads: &mut Vec<(String, Span)>,
        writes: &mut Vec<(String, Span)>,
        calls: &mut Vec<(String, Span)>,
    ) {
        match target {
            Expr::FieldAccess { object, .. } => {
                self.scan_assign_target_subexprs(object, env, reads, writes, calls);
            }
            Expr::Index { object, index, .. } => {
                self.scan_assign_target_subexprs(object, env, reads, writes, calls);
                self.scan_expr_accesses(index, env, reads, writes, calls);
            }
            _ => {}
        }
    }

    fn scan_expr_accesses(
        &self,
        expr: &Expr,
        env: &TypeEnv,
        reads: &mut Vec<(String, Span)>,
        writes: &mut Vec<(String, Span)>,
        calls: &mut Vec<(String, Span)>,
    ) {
        if let Some((comp, method)) = self.resolve_lease_intrinsic(expr) {
            let span = expr.span();
            if method == "tick" {
                reads.push((comp.to_string(), span));
            }
            writes.push((comp.to_string(), span));
            if let Expr::Call { args, .. } = expr {
                for arg in args {
                    self.scan_expr_accesses(arg, env, reads, writes, calls);
                }
            }
            return;
        }

        match expr {
            Expr::FieldAccess { object, span, .. } => {
                if let Some((comp, _)) = self.resolve_expr_component(expr, env) {
                    reads.push((comp, *span));
                }
                self.scan_assign_target_subexprs(object, env, reads, writes, calls);
            }
            Expr::Index {
                object,
                index,
                span,
            } => {
                if let Some((comp, _)) = self.resolve_expr_component(expr, env) {
                    reads.push((comp, *span));
                }
                self.scan_expr_accesses(index, env, reads, writes, calls);
                self.scan_assign_target_subexprs(object, env, reads, writes, calls);
            }
            Expr::Alive { target, span } => {
                if let Some((comp, _)) = self.resolve_expr_component(target, env) {
                    reads.push((comp, *span));
                }
                self.scan_expr_accesses(target, env, reads, writes, calls);
            }
            Expr::Unary { operand, .. } => {
                self.scan_expr_accesses(operand, env, reads, writes, calls);
            }
            Expr::Cast { expr, .. } => {
                self.scan_expr_accesses(expr, env, reads, writes, calls);
            }
            Expr::Binary { left, right, .. } => {
                self.scan_expr_accesses(left, env, reads, writes, calls);
                self.scan_expr_accesses(right, env, reads, writes, calls);
            }
            Expr::Call { callee, args, span } => {
                if let Expr::Ident(name, _) = callee.as_ref() {
                    calls.push((name.clone(), *span));
                } else {
                    if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                        if field == "copy"
                            && matches!(env.infer_expr_type(object), Some(Type::FixedStr(_)))
                        {
                            self.scan_assign_target_subexprs(object, env, reads, writes, calls);
                            if let Some((comp, cspan)) = self.resolve_expr_component(object, env) {
                                writes.push((comp, cspan));
                            }
                        } else {
                            self.scan_expr_accesses(callee, env, reads, writes, calls);
                        }
                    } else {
                        self.scan_expr_accesses(callee, env, reads, writes, calls);
                    }
                }
                for arg in args {
                    self.scan_expr_accesses(arg, env, reads, writes, calls);
                }
            }
            Expr::ArrayLit { elements, .. } => {
                for elem in elements {
                    self.scan_expr_accesses(elem, env, reads, writes, calls);
                }
            }
            Expr::ArrayRepeat { value, .. } | Expr::StrFrom { value, .. } => {
                self.scan_expr_accesses(value, env, reads, writes, calls);
            }
            Expr::StructLit { fields, .. } => {
                for (_, val, _) in fields {
                    self.scan_expr_accesses(val, env, reads, writes, calls);
                }
            }
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StringLit(_, _)
            | Expr::ListNew { .. }
            | Expr::Path { .. }
            | Expr::Ident(_, _) => {}
        }
    }

    /// Resolves the component name accessed by an expression such as:
    /// - `Position[0].x` or `Health.hp` (direct SoA component table access)
    /// - `proj.vx` or `proj` (variable typed as a component / lease component)
    fn resolve_expr_component(&self, expr: &Expr, env: &TypeEnv) -> Option<(String, Span)> {
        match expr {
            Expr::FieldAccess { object, span, .. } => {
                self.resolve_expr_component(object, env)
                    .map(|(c, _)| (c, *span))
            }
            Expr::Index { object, span, .. } => {
                self.resolve_expr_component(object, env)
                    .map(|(c, _)| (c, *span))
            }
            Expr::Ident(name, span) => {
                if self.components.contains(name) {
                    return Some((name.clone(), *span));
                }
                if let Some(Type::Named(ty_name)) = env.lookup(name) {
                    if self.components.contains(ty_name) {
                        return Some((ty_name.clone(), *span));
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn compute_transitive_contracts(&mut self) {
        // Seed with bridge export permissions.
        for (name, exp) in &self.bridge_exports {
            self.effective_reads
                .insert(name.clone(), exp.reads.iter().cloned().collect());
            self.effective_writes
                .insert(name.clone(), exp.writes.iter().cloned().collect());
        }

        // Seed built-in OS filesystem contracts for `file_read` / `file_read_bytes` (r [OsFs]) and `file_write` / `file_write_bytes` (w [OsFs]).
        self.effective_reads
            .entry("file_read".to_string())
            .or_default()
            .insert("OsFs".to_string());
        self.effective_reads
            .entry("file_read_bytes".to_string())
            .or_default()
            .insert("OsFs".to_string());
        self.effective_writes
            .entry("file_write".to_string())
            .or_default()
            .insert("OsFs".to_string());
        self.effective_writes
            .entry("file_write_bytes".to_string())
            .or_default()
            .insert("OsFs".to_string());

        // Seed with contract-annotated extern fn declarations.
        for (name, ext) in &self.extern_fn_decls {
            if ext.has_reads_clause || ext.has_writes_clause {
                self.effective_reads
                    .insert(name.clone(), ext.reads.iter().cloned().collect());
                self.effective_writes
                    .insert(name.clone(), ext.writes.iter().cloned().collect());
            }
        }

        // Seed with declared + direct accesses for all functions in this program.
        for (name, f) in &self.fn_decls {
            let mut r: BTreeSet<String> = f.reads.iter().cloned().collect();
            let mut w: BTreeSet<String> = f.writes.iter().cloned().collect();
            if let Some(dr) = self.direct_reads.get(name) {
                for (c, _) in dr {
                    r.insert(c.clone());
                }
            }
            if let Some(dw) = self.direct_writes.get(name) {
                for (c, _) in dw {
                    w.insert(c.clone());
                }
            }
            self.effective_reads.insert(name.clone(), r);
            self.effective_writes.insert(name.clone(), w);
        }

        // Fixpoint propagation across the call graph.
        let fn_names: Vec<String> = self.fn_decls.keys().cloned().collect();
        let mut changed = true;
        while changed {
            changed = false;
            for name in &fn_names {
                let callees: Vec<String> = self
                    .direct_calls
                    .get(name)
                    .map(|v| v.iter().map(|(c, _)| c.clone()).collect())
                    .unwrap_or_default();

                let mut add_r = Vec::new();
                let mut add_w = Vec::new();
                for callee in &callees {
                    if let Some(cr) = self.effective_reads.get(callee) {
                        add_r.extend(cr.iter().cloned());
                    }
                    if let Some(cw) = self.effective_writes.get(callee) {
                        add_w.extend(cw.iter().cloned());
                    }
                }

                let r_set = self.effective_reads.entry(name.clone()).or_default();
                for item in add_r {
                    if r_set.insert(item) {
                        changed = true;
                    }
                }
                let w_set = self.effective_writes.entry(name.clone()).or_default();
                for item in add_w {
                    if w_set.insert(item) {
                        changed = true;
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Rule 4: Two-Zone OS Bridge & bridge.lock
    // ------------------------------------------------------------------------

    fn check_rule4_os_bridge(&mut self) {
        if !self.is_approved_bridge_file {
            // Core code (or an unlisted file under os_bridge/) may NOT declare extern fn.
            for item in &self.program.items {
                if let Item::ExternFn(ext) = item {
                    self.push_error_with_help(
                        AuditRule::OsBridge,
                        self.source_path.clone(),
                        Some(ext.span),
                        format!(
                            "'extern fn {}' is forbidden outside bridge.lock-approved /os_bridge/ files",
                            ext.name
                        ),
                        format!(
                            "move 'extern fn {}' into 'os_bridge/' or 'ext/<name>/<name>.aware' and run 'awarec lock'",
                            ext.name
                        ),
                    );
                }
            }

            // Core code may only call functions defined in core or exported in bridge.lock.
            for (fn_name, calls) in &self.direct_calls.clone() {
                let fn_file = self.fn_source_file(fn_name);
                let fn_disp = self.display_fn_name(fn_name);
                for (callee, span) in calls {
                    let callee_disp = self.display_fn_name(callee);
                    if self.extern_decls.contains(callee) {
                        self.push_error_with_help(
                            AuditRule::OsBridge,
                            fn_file.clone(),
                            Some(*span),
                            format!(
                                "function '{fn_disp}' cannot call raw extern '{callee_disp}' directly outside /os_bridge/"
                            ),
                            format!(
                                "call the approved wrapper exported in 'bridge.lock' instead of raw extern '{callee_disp}'"
                            ),
                        );
                    } else if !self.fn_decls.contains_key(callee)
                        && !self.bridge_exports.contains_key(callee)
                        && !is_builtin_pure_fn(callee)
                    {
                        self.push_error_with_help(
                            AuditRule::OsBridge,
                            fn_file.clone(),
                            Some(*span),
                            format!(
                                "function '{fn_disp}' calls unapproved OS/external function '{callee_disp}' not listed in bridge.lock"
                            ),
                            "check the symbol name, import its 'os_bridge/*.aware' module, or run 'awarec lock' after adding a new export in /os_bridge/",
                        );
                    }
                }
            }
        } else {
            // Approved /os_bridge/ file: inward-only calls (cannot call outside /os_bridge/).
            let mut allowed_targets: HashSet<String> = self.extern_decls.clone();
            allowed_targets.extend(self.fn_decls.keys().cloned());
            allowed_targets.extend(self.bridge_fn_names.iter().cloned());

            for (fn_name, calls) in &self.direct_calls.clone() {
                for (callee, span) in calls {
                    if !allowed_targets.contains(callee) && !is_builtin_pure_fn(callee) {
                        self.push_error(
                            AuditRule::OsBridge,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "/os_bridge/ function '{fn_name}' cannot call '{callee}' outside /os_bridge/ (inward-only rule)"
                            ),
                        );
                    }
                }
            }
        }

        // Verify all loaded bridge modules referenced by bridge.lock.
        if let Some(lock) = self.bridge_lock {
            let mut module_fns: HashMap<String, HashSet<String>> = HashMap::new();
            let mut all_bridge_fns: HashSet<String> = HashSet::new();

            for (bpath, bprog) in self.bridge_modules {
                let mut fns = HashSet::new();
                for item in &bprog.items {
                    match item {
                        Item::Fn(f) => {
                            fns.insert(f.name.clone());
                            all_bridge_fns.insert(f.name.clone());
                        }
                        Item::ExternFn(e) => {
                            fns.insert(e.name.clone());
                            all_bridge_fns.insert(e.name.clone());
                        }
                        _ => {}
                    }
                }
                module_fns.insert(bpath.clone(), fns);
            }

            // Ensure every export listed in bridge.lock exists in its declared bridge file.
            for exp in lock.exports.values() {
                if let Some(fns) = module_fns.get(&exp.source_file) {
                    if !fns.contains(&exp.name) {
                        self.push_error(
                            AuditRule::OsBridge,
                            "bridge.lock",
                            None,
                            format!(
                                "bridge.lock exports '{}' from '{}', but no such 'fn' or 'extern fn' exists in that file",
                                exp.name, exp.source_file
                            ),
                        );
                    }
                }
            }

            // Ensure no bridge module calls outside /os_bridge/ (inward-only direction).
            for (bpath, bprog) in self.bridge_modules {
                let mut local_externs = HashSet::new();
                for item in &bprog.items {
                    if let Item::ExternFn(e) = item {
                        local_externs.insert(e.name.clone());
                    }
                }
                for item in &bprog.items {
                    if let Item::Fn(f) = item {
                        let mut calls = Vec::new();
                        collect_raw_calls_in_block(&f.body, &mut calls);
                        for (callee, span) in calls {
                            if !local_externs.contains(&callee)
                                && !all_bridge_fns.contains(&callee)
                                && !is_builtin_pure_fn(&callee)
                            {
                                self.push_error(
                                    AuditRule::OsBridge,
                                    bpath.clone(),
                                    Some(span),
                                    format!(
                                        "/os_bridge/ function '{}' cannot call '{}' outside /os_bridge/ (inward-only rule)",
                                        f.name, callee
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Rule 1: Orphan Functions
    // ------------------------------------------------------------------------

    fn check_rule1_orphan_functions(&mut self) {
        let mut roots: Vec<String> = Vec::new();
        if self.is_approved_bridge_file {
            if let Some(lock) = self.bridge_lock {
                roots = lock.exports_for_file(&self.source_path);
            }
            if roots.is_empty() && ext_name_from_aware_path(&self.source_path).is_some() {
                roots = self.fn_decls.keys().cloned().collect();
            }
        } else if self.fn_decls.contains_key("main") {
            roots.push("main".to_string());
        }

        let mut queue = VecDeque::new();
        for root in roots {
            if self.fn_decls.contains_key(&root) && self.reachable_fns.insert(root.clone()) {
                queue.push_back(root);
            }
        }

        while let Some(curr) = queue.pop_front() {
            if let Some(calls) = self.direct_calls.get(&curr) {
                for (callee, _) in calls {
                    if self.fn_decls.contains_key(callee)
                        && self.reachable_fns.insert(callee.clone())
                    {
                        queue.push_back(callee.clone());
                    }
                }
            }
        }

        for item in &self.program.items {
            if let Item::Fn(f) = item {
                if !self.reachable_fns.contains(&f.name) {
                    let fn_file = self.fn_source_file(&f.name);
                    if is_under_std(&fn_file) || is_under_lib(&fn_file) {
                        continue;
                    }
                    let root_desc = if self.is_approved_bridge_file {
                        "bridge.lock exports"
                    } else {
                        "'main'"
                    };
                    let fn_disp = self.display_fn_name(&f.name);
                    self.push_error_with_help(
                        AuditRule::OrphanFunction,
                        fn_file,
                        Some(f.span),
                        format!("orphan function '{fn_disp}' is unreachable from {root_desc}"),
                        format!(
                            "call '{fn_disp}(...)' from a reachable path or remove the unused function"
                        ),
                    );
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Rule 3: Explicit r / w Contracts
    // ------------------------------------------------------------------------

    fn check_rule3_contracts(&mut self) {
        if self.is_approved_bridge_file {
            // /os_bridge/ files are permitted to wrap raw externs without r/w tags.
            return;
        }

        for item in &self.program.items {
            let Item::Fn(f) = item else { continue };
            let fn_file = self.fn_source_file(&f.name);
            let fn_disp = self.display_fn_name(&f.name);

            if !f.has_reads_clause || !f.has_writes_clause {
                self.push_error_with_help(
                    AuditRule::ReadsWritesContract,
                    fn_file.clone(),
                    Some(f.span),
                    format!(
                        "function '{fn_disp}' outside /os_bridge/ must declare explicit 'r [...]' and 'w [...]' contracts"
                    ),
                    format!(
                        "add explicit capability clauses to '{fn_disp}', e.g.: fn {fn_disp}(...) -> {} r [] w []",
                        f.return_type
                    ),
                );
            }

            let declared_reads: HashSet<&str> = f.reads.iter().map(String::as_str).collect();
            let declared_writes: HashSet<&str> = f.writes.iter().map(String::as_str).collect();

            // Direct component reads
            if let Some(dreads) = self.direct_reads.get(&f.name).cloned() {
                let mut reported = HashSet::new();
                for (comp, span) in dreads {
                    if !declared_reads.contains(comp.as_str()) && reported.insert(comp.clone()) {
                        let mut updated_r = f.reads.clone();
                        updated_r.push(comp.clone());
                        self.push_error_with_help(
                            AuditRule::ReadsWritesContract,
                            fn_file.clone(),
                            Some(span),
                            format!(
                                "function '{fn_disp}' reads component '{comp}' without declaring it in 'r [...]'"
                            ),
                            format!(
                                "add 'r [{comp}]' to '{fn_disp}': r [{}] w [{}]",
                                updated_r.join(", "),
                                f.writes.join(", ")
                            ),
                        );
                    }
                }
            }

            // Direct component writes
            if let Some(dwrites) = self.direct_writes.get(&f.name).cloned() {
                let mut reported = HashSet::new();
                for (comp, span) in dwrites {
                    if !declared_writes.contains(comp.as_str()) && reported.insert(comp.clone()) {
                        let mut updated_w = f.writes.clone();
                        updated_w.push(comp.clone());
                        self.push_error_with_help(
                            AuditRule::ReadsWritesContract,
                            fn_file.clone(),
                            Some(span),
                            format!(
                                "function '{fn_disp}' writes component '{comp}' without declaring it in 'w [...]'"
                            ),
                            format!(
                                "add 'w [{comp}]' to '{fn_disp}': r [{}] w [{}]",
                                f.reads.join(", "),
                                updated_w.join(", ")
                            ),
                        );
                    }
                }
            }

            // Transitive reads/writes via called functions and bridge functions
            if let Some(calls) = self.direct_calls.get(&f.name).cloned() {
                for (callee, span) in calls {
                    let is_bridge = self.bridge_exports.contains_key(&callee);
                    let callee_disp = self.display_fn_name(&callee);
                    if let Some(req_reads) = self.effective_reads.get(&callee).cloned() {
                        for comp in req_reads {
                            if !declared_reads.contains(comp.as_str()) {
                                let rule = if is_bridge {
                                    AuditRule::OsBridge
                                } else {
                                    AuditRule::ReadsWritesContract
                                };
                                let kind = if is_bridge {
                                    "OS bridge function"
                                } else {
                                    "function"
                                };
                                let mut updated_r = f.reads.clone();
                                updated_r.push(comp.clone());
                                self.push_error_with_help(
                                    rule,
                                    fn_file.clone(),
                                    Some(span),
                                    format!(
                                        "function '{fn_disp}' calls {kind} '{callee_disp}' which requires 'r [{comp}]'"
                                    ),
                                    format!(
                                        "add 'r [{comp}]' to '{fn_disp}': r [{}] w [{}]",
                                        updated_r.join(", "),
                                        f.writes.join(", ")
                                    ),
                                );
                            }
                        }
                    }
                    if let Some(req_writes) = self.effective_writes.get(&callee).cloned() {
                        for comp in req_writes {
                            if !declared_writes.contains(comp.as_str()) {
                                let rule = if is_bridge {
                                    AuditRule::OsBridge
                                } else {
                                    AuditRule::ReadsWritesContract
                                };
                                let kind = if is_bridge {
                                    "OS bridge function"
                                } else {
                                    "function"
                                };
                                let mut updated_w = f.writes.clone();
                                updated_w.push(comp.clone());
                                self.push_error_with_help(
                                    rule,
                                    fn_file.clone(),
                                    Some(span),
                                    format!(
                                        "function '{fn_disp}' calls {kind} '{callee_disp}' which requires 'w [{comp}]'"
                                    ),
                                    format!(
                                        "add 'w [{comp}]' to '{fn_disp}': r [{}] w [{}]",
                                        f.reads.join(", "),
                                        updated_w.join(", ")
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Rule 5: Component-Scoped try <policy> (CompA, CompB, ...) { ... } [catch { ... }]
    // ------------------------------------------------------------------------

    fn check_rule5_try_catch(&mut self) {
        for item in &self.program.items {
            if let Item::Fn(f) = item {
                self.current_file = self.fn_source_file(&f.name);
                let fn_disp = self.display_fn_name(&f.name);
                let mut env = self.make_type_env(f);
                let enclosing_reads: HashSet<String> = f.reads.iter().cloned().collect();
                let enclosing_writes: HashSet<String> = f.writes.iter().cloned().collect();
                self.check_try_in_block(
                    &fn_disp,
                    &enclosing_reads,
                    &enclosing_writes,
                    &f.body,
                    &mut env,
                );
            }
        }
        self.current_file = self.source_path.clone();
    }

    fn check_try_in_block(
        &mut self,
        fn_name: &str,
        enclosing_reads: &HashSet<String>,
        enclosing_writes: &HashSet<String>,
        block: &Block,
        env: &mut TypeEnv,
    ) {
        env.push_scope();
        for stmt in &block.stmts {
            self.check_try_in_stmt(fn_name, enclosing_reads, enclosing_writes, stmt, env);
        }
        env.pop_scope();
    }

    fn check_try_in_stmt(
        &mut self,
        fn_name: &str,
        enclosing_reads: &HashSet<String>,
        enclosing_writes: &HashSet<String>,
        stmt: &Stmt,
        env: &mut TypeEnv,
    ) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let resolved = ty.clone().or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
            }
            Stmt::IfAlive {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_try_in_block(fn_name, enclosing_reads, enclosing_writes, then_branch, env);
                self.check_try_in_block(fn_name, enclosing_reads, enclosing_writes, else_branch, env);
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_try_in_block(fn_name, enclosing_reads, enclosing_writes, then_branch, env);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.check_try_in_block(
                            fn_name,
                            enclosing_reads,
                            enclosing_writes,
                            b,
                            env,
                        ),
                        ElseBranch::If(nested) => self.check_try_in_stmt(
                            fn_name,
                            enclosing_reads,
                            enclosing_writes,
                            nested,
                            env,
                        ),
                    }
                }
            }
            Stmt::While { body, .. } => {
                self.check_try_in_block(fn_name, enclosing_reads, enclosing_writes, body, env);
            }
            Stmt::ForRange { var, body, .. } | Stmt::ParallelFor { var, body, .. } => {
                env.push_scope();
                env.insert(var.clone(), Type::Int);
                for s in &body.stmts {
                    self.check_try_in_stmt(fn_name, enclosing_reads, enclosing_writes, s, env);
                }
                env.pop_scope();
            }
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    env.push_scope();
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(payload_ty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            env.insert(binding.clone(), payload_ty.clone());
                        }
                    }
                    for s in &arm.body.stmts {
                        self.check_try_in_stmt(fn_name, enclosing_reads, enclosing_writes, s, env);
                    }
                    env.pop_scope();
                }
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } | Stmt::Mock { body, .. } => {
                self.check_try_in_block(fn_name, enclosing_reads, enclosing_writes, body, env);
            }
            Stmt::Forall { params, body, .. } => {
                env.push_scope();
                for p in params {
                    env.insert(p.name.clone(), env.resolve_type(&p.ty));
                }
                for s in &body.stmts {
                    self.check_try_in_stmt(fn_name, enclosing_reads, enclosing_writes, s, env);
                }
                env.pop_scope();
            }
            Stmt::TryCatch {
                policy,
                components,
                try_block,
                catch_binding,
                catch_block,
                span,
            } => {
                let comps_display = components.join(", ");
                let mut scoped_comps: HashSet<String> = HashSet::new();
                for comp in components {
                    if !scoped_comps.insert(comp.clone()) {
                        self.push_error(
                            AuditRule::TryCatchPurity,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "'try {policy} ({comps_display})' lists duplicate component '{comp}'"
                            ),
                        );
                    }
                    if !self.components.contains(comp) {
                        self.push_error(
                            AuditRule::TryCatchPurity,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "'try {policy} ({comps_display})' references unknown component '{comp}'"
                            ),
                        );
                    } else if !self.is_approved_bridge_file
                        && !enclosing_reads.contains(comp)
                        && !enclosing_writes.contains(comp)
                    {
                        self.push_error(
                            AuditRule::TryCatchPurity,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "'try {policy} ({comps_display})' in function '{fn_name}' lists component '{comp}' which is not permitted by its 'r [...]' or 'w [...]' signature"
                            ),
                        );
                    }
                }

                if try_block.stmts.is_empty() {
                    self.push_error(
                        AuditRule::TryCatchPurity,
                        self.source_path.clone(),
                        Some(try_block.span),
                        format!("'try {policy} ({comps_display})' block cannot be empty"),
                    );
                } else {
                    let outer_locals = env.all_var_names();
                    let mut try_env = env.clone();
                    let mut inner_locals = HashSet::new();
                    let mut used_comps = HashSet::new();
                    self.verify_try_block_purity(
                        *policy,
                        &comps_display,
                        &scoped_comps,
                        try_block,
                        &mut try_env,
                        &outer_locals,
                        &mut inner_locals,
                        &mut used_comps,
                    );

                    for comp in components {
                        if self.components.contains(comp) && !used_comps.contains(comp) {
                            self.push_error(
                                AuditRule::TryCatchPurity,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "component '{comp}' listed in 'try {policy} ({comps_display})' is never used inside the try block"
                                ),
                            );
                        }
                    }
                }

                // If an optional catch block is present, verify it is non-empty and performs recovery or fail/return.
                if let Some(cb) = catch_block {
                    if cb.stmts.is_empty() {
                        self.push_error(
                            AuditRule::TryCatchPurity,
                            self.source_path.clone(),
                            Some(cb.span),
                            format!(
                                "'catch' block for 'try {policy} ({comps_display})' cannot be empty; omit 'catch' to rely on '{policy}', or recover a listed component / 'fail'"
                            ),
                        );
                    } else {
                        let mut catch_env = env.clone();
                        catch_env.push_scope();
                        if let Some(binding) = catch_binding {
                            catch_env.insert(binding.clone(), Type::String);
                        }
                        let has_recovery =
                            self.block_has_recovery_or_fail(&scoped_comps, cb, &mut catch_env);
                        if !has_recovery {
                            self.push_error(
                                AuditRule::TryCatchPurity,
                                self.source_path.clone(),
                                Some(cb.span),
                                format!(
                                    "'catch' block for 'try {policy} ({comps_display})' must mutate/recover a listed component or propagate via 'fail'/'return'"
                                ),
                            );
                        }
                    }
                }

                // Also recurse into nested try blocks inside try_block and optional catch_block.
                self.check_try_in_block(fn_name, enclosing_reads, enclosing_writes, try_block, env);
                if let Some(cb) = catch_block {
                    env.push_scope();
                    if let Some(binding) = catch_binding {
                        env.insert(binding.clone(), Type::String);
                    }
                    for s in &cb.stmts {
                        self.check_try_in_stmt(fn_name, enclosing_reads, enclosing_writes, s, env);
                    }
                    env.pop_scope();
                }
            }
            Stmt::Assign { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Return { .. }
            | Stmt::Fail { .. }
            | Stmt::Expr { .. } => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_try_block_purity(
        &mut self,
        policy: TryPolicy,
        comps_display: &str,
        scoped_comps: &HashSet<String>,
        block: &Block,
        env: &mut TypeEnv,
        outer_locals: &HashSet<String>,
        inner_locals: &mut HashSet<String>,
        used_comps: &mut HashSet<String>,
    ) {
        env.push_scope();
        for stmt in &block.stmts {
            self.verify_try_stmt_purity(
                policy,
                comps_display,
                scoped_comps,
                stmt,
                env,
                outer_locals,
                inner_locals,
                used_comps,
            );
        }
        env.pop_scope();
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_try_stmt_purity(
        &mut self,
        policy: TryPolicy,
        comps_display: &str,
        scoped_comps: &HashSet<String>,
        stmt: &Stmt,
        env: &mut TypeEnv,
        outer_locals: &HashSet<String>,
        inner_locals: &mut HashSet<String>,
        used_comps: &mut HashSet<String>,
    ) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    value,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                let resolved = ty.clone().or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
                inner_locals.insert(name.clone());
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                if let Some(var_name) = root_ident_name(target) {
                    if !self.components.contains(var_name)
                        && outer_locals.contains(var_name)
                        && !inner_locals.contains(var_name)
                    {
                        self.push_error(
                            AuditRule::TryCatchPurity,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "cannot mutate outer variable/struct '{var_name}' inside 'try {policy} ({comps_display})'"
                            ),
                        );
                    }
                }
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    target,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    value,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                ..
            } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    target,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                self.verify_try_block_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    then_branch,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                self.verify_try_block_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    else_branch,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    condition,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                self.verify_try_block_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    then_branch,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.verify_try_block_purity(
                            policy,
                            comps_display,
                            scoped_comps,
                            b,
                            env,
                            outer_locals,
                            inner_locals,
                            used_comps,
                        ),
                        ElseBranch::If(nested) => self.verify_try_stmt_purity(
                            policy,
                            comps_display,
                            scoped_comps,
                            nested,
                            env,
                            outer_locals,
                            inner_locals,
                            used_comps,
                        ),
                    }
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    condition,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                self.verify_try_block_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    body,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParallelFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    start,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    end,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                env.push_scope();
                env.insert(var.clone(), Type::Int);
                let mut loop_inner = inner_locals.clone();
                loop_inner.insert(var.clone());
                for s in &body.stmts {
                    self.verify_try_stmt_purity(
                        policy,
                        comps_display,
                        scoped_comps,
                        s,
                        env,
                        outer_locals,
                        &mut loop_inner,
                        used_comps,
                    );
                }
                env.pop_scope();
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    scrutinee,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                for arm in arms {
                    env.push_scope();
                    let mut arm_inner = inner_locals.clone();
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(payload_ty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            env.insert(binding.clone(), payload_ty.clone());
                        }
                        arm_inner.insert(binding.clone());
                    }
                    for s in &arm.body.stmts {
                        self.verify_try_stmt_purity(
                            policy,
                            comps_display,
                            scoped_comps,
                            s,
                            env,
                            outer_locals,
                            &mut arm_inner,
                            used_comps,
                        );
                    }
                    env.pop_scope();
                }
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } | Stmt::Mock { body, .. } => {
                self.verify_try_block_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    body,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Stmt::Forall { params, body, .. } => {
                env.push_scope();
                let mut prop_inner = inner_locals.clone();
                for p in params {
                    env.insert(p.name.clone(), env.resolve_type(&p.ty));
                    prop_inner.insert(p.name.clone());
                }
                for s in &body.stmts {
                    self.verify_try_stmt_purity(
                        policy,
                        comps_display,
                        scoped_comps,
                        s,
                        env,
                        outer_locals,
                        &mut prop_inner,
                        used_comps,
                    );
                }
                env.pop_scope();
            }
            Stmt::TryCatch {
                policy: inner_policy,
                components: inner_comps,
                span,
                ..
            } => {
                let inner_display = inner_comps.join(", ");
                for ic in inner_comps {
                    if scoped_comps.contains(ic) {
                        used_comps.insert(ic.clone());
                    } else {
                        self.push_error(
                            AuditRule::TryCatchPurity,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "nested 'try {inner_policy} ({inner_display})' inside 'try {policy} ({comps_display})' introduces unlisted component '{ic}'"
                            ),
                        );
                    }
                }
            }
            Stmt::Return { value, .. } => {
                if let Some(e) = value {
                    self.verify_try_expr_purity(
                        policy,
                        comps_display,
                        scoped_comps,
                        e,
                        env,
                        outer_locals,
                        inner_locals,
                        used_comps,
                    );
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Fail { message, .. } => {
                if let Some(e) = message {
                    self.verify_try_expr_purity(
                        policy,
                        comps_display,
                        scoped_comps,
                        e,
                        env,
                        outer_locals,
                        inner_locals,
                        used_comps,
                    );
                }
            }
            Stmt::Expr { expr, .. } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    expr,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn verify_try_expr_purity(
        &mut self,
        policy: TryPolicy,
        comps_display: &str,
        scoped_comps: &HashSet<String>,
        expr: &Expr,
        env: &TypeEnv,
        outer_locals: &HashSet<String>,
        inner_locals: &HashSet<String>,
        used_comps: &mut HashSet<String>,
    ) {
        if let Some((comp, _)) = self.resolve_lease_intrinsic(expr) {
            if scoped_comps.contains(comp) {
                used_comps.insert(comp.to_string());
            } else {
                self.push_error(
                    AuditRule::TryCatchPurity,
                    self.source_path.clone(),
                    Some(expr.span()),
                    format!(
                        "statement inside 'try {policy} ({comps_display})' accesses component '{comp}'; only ({comps_display}) are permitted"
                    ),
                );
            }
            if let Expr::Call { args, .. } = expr {
                for arg in args {
                    self.verify_try_expr_purity(
                        policy,
                        comps_display,
                        scoped_comps,
                        arg,
                        env,
                        outer_locals,
                        inner_locals,
                        used_comps,
                    );
                }
            }
            return;
        }

        // Rule 5 for List<T> inside try <policy> (...):
        // - Mutating an outer list (.push/.set/.clear) is forbidden.
        // - Accessing a List<ForeignComponent> is forbidden.
        if let Expr::Call { callee, args, span } = expr {
            if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                if let Some(Type::List(elem_ty)) = env.infer_expr_type(object) {
                    if let Type::Named(comp) = elem_ty.as_ref() {
                        if self.components.contains(comp) {
                            if scoped_comps.contains(comp) {
                                used_comps.insert(comp.clone());
                            } else {
                                self.push_error(
                                    AuditRule::TryCatchPurity,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "statement inside 'try {policy} ({comps_display})' accesses List<{comp}>; only ({comps_display}) are permitted"
                                    ),
                                );
                            }
                        }
                    }
                    if matches!(field.as_str(), "push" | "set" | "clear") {
                        if let Expr::Ident(var_name, _) = object.as_ref() {
                            if outer_locals.contains(var_name) && !inner_locals.contains(var_name) {
                                self.push_error(
                                    AuditRule::TryCatchPurity,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "cannot mutate outer list '{var_name}' via '.{field}()' inside 'try {policy} ({comps_display})'"
                                    ),
                                );
                            }
                        }
                    }
                    for arg in args {
                        self.verify_try_expr_purity(
                            policy,
                            comps_display,
                            scoped_comps,
                            arg,
                            env,
                            outer_locals,
                            inner_locals,
                            used_comps,
                        );
                    }
                    return;
                }
            }
        }

        if let Some((comp, span)) = self.resolve_expr_component(expr, env) {
            if scoped_comps.contains(&comp) {
                used_comps.insert(comp);
            } else {
                self.push_error(
                    AuditRule::TryCatchPurity,
                    self.source_path.clone(),
                    Some(span),
                    format!(
                        "statement inside 'try {policy} ({comps_display})' accesses component '{comp}'; only ({comps_display}) are permitted"
                    ),
                );
                return;
            }
        }

        match expr {
            Expr::FieldAccess { object, .. } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    object,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Expr::Index { object, index, .. } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    object,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    index,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Expr::Alive { target, .. } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    target,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Expr::Unary { operand, .. } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    operand,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Expr::Cast { expr, .. } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    expr,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Expr::Binary { left, right, .. } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    left,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    right,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Expr::Call { callee, args, span } => {
                if let Expr::Ident(callee_name, _) = callee.as_ref() {
                    if self.extern_decls.contains(callee_name) {
                        self.push_error(
                            AuditRule::TryCatchPurity,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "cannot call extern '{callee_name}' inside 'try {policy} ({comps_display})'"
                            ),
                        );
                    }
                    if let Some(callee_decl) = self.fn_decls.get(callee_name).copied() {
                        for (param, arg) in callee_decl.params.iter().zip(args.iter()) {
                            if param.mode == ParamMode::InOut {
                                if let Some(root) = root_ident_name(arg) {
                                    if outer_locals.contains(root) && !inner_locals.contains(root) {
                                        self.push_error(
                                            AuditRule::TryCatchPurity,
                                            self.source_path.clone(),
                                            Some(arg.span()),
                                            format!(
                                                "cannot pass outer variable '{root}' to 'inout' parameter '{}' inside 'try {policy} ({comps_display})'",
                                                param.name
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    let mut foreign = BTreeSet::new();
                    if let Some(rs) = self.effective_reads.get(callee_name) {
                        for c in rs {
                            if scoped_comps.contains(c) {
                                used_comps.insert(c.clone());
                            } else if c != "OsFs" {
                                foreign.insert(c.clone());
                            }
                        }
                    }
                    if let Some(ws) = self.effective_writes.get(callee_name) {
                        for c in ws {
                            if scoped_comps.contains(c) {
                                used_comps.insert(c.clone());
                            } else if c != "OsFs" {
                                foreign.insert(c.clone());
                            }
                        }
                    }
                    for other in foreign {
                        self.push_error(
                            AuditRule::TryCatchPurity,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "call to '{callee_name}' inside 'try {policy} ({comps_display})' touches foreign component/resource '{other}'"
                            ),
                        );
                    }
                }
                for arg in args {
                    self.verify_try_expr_purity(
                        policy,
                        comps_display,
                        scoped_comps,
                        arg,
                        env,
                        outer_locals,
                        inner_locals,
                        used_comps,
                    );
                }
            }
            Expr::ArrayLit { elements, .. } => {
                for elem in elements {
                    self.verify_try_expr_purity(
                        policy,
                        comps_display,
                        scoped_comps,
                        elem,
                        env,
                        outer_locals,
                        inner_locals,
                        used_comps,
                    );
                }
            }
            Expr::ArrayRepeat { value, .. } | Expr::StrFrom { value, .. } => {
                self.verify_try_expr_purity(
                    policy,
                    comps_display,
                    scoped_comps,
                    value,
                    env,
                    outer_locals,
                    inner_locals,
                    used_comps,
                );
            }
            Expr::StructLit { fields, .. } => {
                for (_, val, _) in fields {
                    self.verify_try_expr_purity(
                        policy,
                        comps_display,
                        scoped_comps,
                        val,
                        env,
                        outer_locals,
                        inner_locals,
                        used_comps,
                    );
                }
            }
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StringLit(_, _)
            | Expr::ListNew { .. }
            | Expr::Path { .. }
            | Expr::Ident(_, _) => {}
        }
    }

    fn block_has_recovery_or_fail(
        &self,
        scoped_comps: &HashSet<String>,
        block: &Block,
        env: &mut TypeEnv,
    ) -> bool {
        let mut found = false;
        for stmt in &block.stmts {
            if self.stmt_has_recovery_or_fail(scoped_comps, stmt, env) {
                found = true;
            }
        }
        found
    }

    fn stmt_has_recovery_or_fail(
        &self,
        scoped_comps: &HashSet<String>,
        stmt: &Stmt,
        env: &mut TypeEnv,
    ) -> bool {
        match stmt {
            Stmt::Fail { .. } | Stmt::Return { .. } => true,
            Stmt::Break { .. } | Stmt::Continue { .. } => false,
            Stmt::Assign { target, .. } => self
                .resolve_expr_component(target, env)
                .is_some_and(|(c, _)| scoped_comps.contains(&c)),
            Stmt::Expr { expr, .. } => self.expr_recovers_component(scoped_comps, expr),
            Stmt::Let {
                name, ty, value, ..
            } => {
                let rec = self.expr_recovers_component(scoped_comps, value);
                let resolved = ty.clone().or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
                rec
            }
            Stmt::IfAlive {
                then_branch,
                else_branch,
                ..
            } => {
                let a = self.block_has_recovery_or_fail(scoped_comps, then_branch, env);
                let b = self.block_has_recovery_or_fail(scoped_comps, else_branch, env);
                a || b
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                let a = self.block_has_recovery_or_fail(scoped_comps, then_branch, env);
                let b = match else_branch {
                    Some(ElseBranch::Block(blk)) => {
                        self.block_has_recovery_or_fail(scoped_comps, blk, env)
                    }
                    Some(ElseBranch::If(nested)) => {
                        self.stmt_has_recovery_or_fail(scoped_comps, nested, env)
                    }
                    None => false,
                };
                a || b
            }
            Stmt::While { body, .. } => self.block_has_recovery_or_fail(scoped_comps, body, env),
            Stmt::ForRange { var, body, .. } | Stmt::ParallelFor { var, body, .. } => {
                env.push_scope();
                env.insert(var.clone(), Type::Int);
                let res = self.block_has_recovery_or_fail(scoped_comps, body, env);
                env.pop_scope();
                res
            }
            Stmt::Match { arms, .. } => {
                let mut found = false;
                for arm in arms {
                    env.push_scope();
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(payload_ty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            env.insert(binding.clone(), payload_ty.clone());
                        }
                    }
                    if self.block_has_recovery_or_fail(scoped_comps, &arm.body, env) {
                        found = true;
                    }
                    env.pop_scope();
                }
                found
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } | Stmt::Mock { body, .. } => {
                self.block_has_recovery_or_fail(scoped_comps, body, env)
            }
            Stmt::Forall { params, body, .. } => {
                env.push_scope();
                for p in params {
                    env.insert(p.name.clone(), env.resolve_type(&p.ty));
                }
                let res = self.block_has_recovery_or_fail(scoped_comps, body, env);
                env.pop_scope();
                res
            }
            Stmt::TryCatch {
                try_block,
                catch_block,
                ..
            } => {
                self.block_has_recovery_or_fail(scoped_comps, try_block, env)
                    || catch_block
                        .as_ref()
                        .is_some_and(|cb| self.block_has_recovery_or_fail(scoped_comps, cb, env))
            }
        }
    }

    fn expr_recovers_component(&self, scoped_comps: &HashSet<String>, expr: &Expr) -> bool {
        match expr {
            Expr::Call { callee, args, .. } => {
                if let Expr::Ident(name, _) = callee.as_ref() {
                    if self
                        .effective_writes
                        .get(name)
                        .is_some_and(|ws| ws.iter().any(|c| scoped_comps.contains(c)))
                    {
                        return true;
                    }
                }
                args.iter()
                    .any(|a| self.expr_recovers_component(scoped_comps, a))
            }
            Expr::Binary { left, right, .. } => {
                self.expr_recovers_component(scoped_comps, left)
                    || self.expr_recovers_component(scoped_comps, right)
            }
            Expr::Unary { operand, .. } => self.expr_recovers_component(scoped_comps, operand),
            _ => false,
        }
    }

    // ------------------------------------------------------------------------
    // Rule 6: Mandatory alive() Guards
    // ------------------------------------------------------------------------

    fn check_rule6_alive_guards(&mut self) {
        for item in &self.program.items {
            if let Item::Fn(f) = item {
                self.current_file = self.fn_source_file(&f.name);
                let mut env = self.make_type_env(f);
                let mut guarded = HashSet::new();
                self.check_alive_block(&f.body, &mut env, &mut guarded);
            }
        }
        self.current_file = self.source_path.clone();
    }

    fn check_alive_block(
        &mut self,
        block: &Block,
        env: &mut TypeEnv,
        guarded: &mut HashSet<String>,
    ) {
        env.push_scope();
        let mut branch_guarded = guarded.clone();
        for stmt in &block.stmts {
            self.check_alive_stmt(stmt, env, &mut branch_guarded);
        }
        env.pop_scope();
    }

    fn check_alive_stmt(
        &mut self,
        stmt: &Stmt,
        env: &mut TypeEnv,
        guarded: &mut HashSet<String>,
    ) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.check_alive_expr(value, env, guarded);
                let resolved = ty.clone().or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
                // New local shadowing invalidates any previous guard on that name.
                guarded.remove(name);
            }
            Stmt::Assign { target, value, .. } => {
                self.check_alive_expr(target, env, guarded);
                self.check_alive_expr(value, env, guarded);
                if let Expr::Ident(name, _) = target {
                    // Reassigning a lease variable invalidates its prior liveness proof.
                    guarded.remove(name);
                }
            }
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                ..
            } => {
                // Evaluate target itself (e.g., if it is a nested expression) without treating
                // `alive(proj)` as a dereference of `proj`.
                if !matches!(target, Expr::Ident(_, _)) {
                    self.check_alive_expr(target, env, guarded);
                }
                let mut then_guarded = guarded.clone();
                let mut else_guarded = guarded.clone();
                if let Expr::Ident(var_name, _) = target {
                    then_guarded.insert(var_name.clone());
                    else_guarded.remove(var_name);
                }
                self.check_alive_block(then_branch, env, &mut then_guarded);
                self.check_alive_block(else_branch, env, &mut else_guarded);
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.check_not_raw_lease_condition(condition, env, "'if (...)' condition");
                self.check_alive_expr(condition, env, guarded);
                self.check_alive_block(then_branch, env, guarded);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.check_alive_block(b, env, guarded),
                        ElseBranch::If(nested) => self.check_alive_stmt(nested, env, guarded),
                    }
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.check_not_raw_lease_condition(condition, env, "'while (...)' condition");
                self.check_alive_expr(condition, env, guarded);
                self.check_alive_block(body, env, guarded);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParallelFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.check_alive_expr(start, env, guarded);
                self.check_alive_expr(end, env, guarded);
                env.push_scope();
                env.insert(var.clone(), Type::Int);
                let mut loop_guarded = guarded.clone();
                loop_guarded.remove(var);
                for s in &body.stmts {
                    self.check_alive_stmt(s, env, &mut loop_guarded);
                }
                env.pop_scope();
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.check_alive_expr(scrutinee, env, guarded);
                for arm in arms {
                    env.push_scope();
                    let mut arm_guarded = guarded.clone();
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(payload_ty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            env.insert(binding.clone(), payload_ty.clone());
                        }
                        arm_guarded.remove(binding);
                    }
                    for s in &arm.body.stmts {
                        self.check_alive_stmt(s, env, &mut arm_guarded);
                    }
                    env.pop_scope();
                }
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } | Stmt::Mock { body, .. } => {
                self.check_alive_block(body, env, guarded);
            }
            Stmt::Forall { params, body, .. } => {
                env.push_scope();
                let mut prop_guarded = guarded.clone();
                for p in params {
                    env.insert(p.name.clone(), env.resolve_type(&p.ty));
                    prop_guarded.remove(&p.name);
                }
                for s in &body.stmts {
                    self.check_alive_stmt(s, env, &mut prop_guarded);
                }
                env.pop_scope();
            }
            Stmt::TryCatch {
                try_block,
                catch_binding,
                catch_block,
                ..
            } => {
                self.check_alive_block(try_block, env, guarded);
                if let Some(cb) = catch_block {
                    env.push_scope();
                    let mut catch_guarded = guarded.clone();
                    if let Some(binding) = catch_binding {
                        env.insert(binding.clone(), Type::String);
                        catch_guarded.remove(binding);
                    }
                    for s in &cb.stmts {
                        self.check_alive_stmt(s, env, &mut catch_guarded);
                    }
                    env.pop_scope();
                }
            }
            Stmt::Return { value, .. } => {
                if let Some(e) = value {
                    self.check_alive_expr(e, env, guarded);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Fail { message, .. } => {
                if let Some(e) = message {
                    self.check_alive_expr(e, env, guarded);
                }
            }
            Stmt::Expr { expr, .. } => {
                self.check_alive_expr(expr, env, guarded);
            }
        }
    }

    fn check_alive_expr(&mut self, expr: &Expr, env: &TypeEnv, guarded: &HashSet<String>) {
        if self.resolve_lease_intrinsic(expr).is_some() {
            if let Expr::Call { args, .. } = expr {
                for arg in args {
                    self.check_alive_expr(arg, env, guarded);
                }
            }
            return;
        }

        match expr {
            Expr::FieldAccess { object, field, span } => {
                match object.as_ref() {
                    Expr::Ident(name, _) => {
                        if self.lease_components.contains(name) {
                            self.push_error_with_help(
                                AuditRule::MandatoryAliveGuard,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "lease component '{name}.{field}' accessed directly without an 'if alive(...) {{ ... }} else {{ ... }}' guard"
                                ),
                                "wrap handle access in an alive guard: if alive(h) { ... } else { ... }",
                            );
                            return;
                        }
                        if let Some(Type::Named(ty_name)) = env.lookup(name) {
                            if self.lease_components.contains(ty_name) && !guarded.contains(name) {
                                self.push_error_with_help(
                                    AuditRule::MandatoryAliveGuard,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "lease component variable '{name}' (type '{ty_name}') accessed via '.{field}' outside an 'if alive({name}) {{ ... }} else {{ ... }}' live branch"
                                    ),
                                    format!(
                                        "guard '{name}' before accessing '.{field}': if alive({name}) {{ ... }} else {{ ... }}"
                                    ),
                                );
                                return;
                            }
                        }
                    }
                    other => {
                        if let Some(Type::Named(ty_name)) = env.infer_expr_type(other) {
                            if self.lease_components.contains(&ty_name) {
                                self.push_error_with_help(
                                    AuditRule::MandatoryAliveGuard,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "lease component handle of type '{ty_name}' retrieved from expression cannot be accessed via '.{field}' without an 'if alive(var) {{ ... }} else {{ ... }}' guard"
                                    ),
                                    format!(
                                        "bind the handle first, then guard it: let h = ...; if alive(h) {{ h.{field} ... }} else {{ ... }}"
                                    ),
                                );
                            }
                        }
                        self.check_alive_expr(other, env, guarded);
                    }
                }
            }
            Expr::Index {
                object,
                index,
                span,
            } => {
                if let Expr::Ident(name, _) = object.as_ref() {
                    if self.lease_components.contains(name) {
                        self.push_error_with_help(
                            AuditRule::MandatoryAliveGuard,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "lease component '{name}[...]' cannot be indexed directly without an 'if alive(...) {{ ... }} else {{ ... }}' guard"
                            ),
                            "obtain a lease handle and guard it: if alive(h) { ... } else { ... }",
                        );
                    }
                } else {
                    self.check_alive_expr(object, env, guarded);
                }
                self.check_alive_expr(index, env, guarded);
            }
            Expr::Alive { target, .. } => {
                if !matches!(target.as_ref(), Expr::Ident(_, _)) {
                    self.check_alive_expr(target, env, guarded);
                }
            }
            Expr::Unary { op, operand, .. } => {
                if *op == UnaryOp::Not {
                    self.check_not_raw_lease_condition(operand, env, "'!' boolean expression");
                }
                self.check_alive_expr(operand, env, guarded);
            }
            Expr::Cast { expr, .. } => {
                self.check_alive_expr(expr, env, guarded);
            }
            Expr::Binary {
                left, op, right, ..
            } => {
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    self.check_not_raw_lease_condition(left, env, "logical expression");
                    self.check_not_raw_lease_condition(right, env, "logical expression");
                }
                self.check_alive_expr(left, env, guarded);
                self.check_alive_expr(right, env, guarded);
            }
            Expr::Call { callee, args, .. } => {
                if !matches!(callee.as_ref(), Expr::Ident(_, _)) {
                    self.check_alive_expr(callee, env, guarded);
                }
                for arg in args {
                    self.check_alive_expr(arg, env, guarded);
                }
            }
            Expr::ArrayLit { elements, .. } => {
                for elem in elements {
                    self.check_alive_expr(elem, env, guarded);
                }
            }
            Expr::ArrayRepeat { value, .. } | Expr::StrFrom { value, .. } => {
                self.check_alive_expr(value, env, guarded);
            }
            Expr::StructLit { fields, .. } => {
                for (_, val, _) in fields {
                    self.check_alive_expr(val, env, guarded);
                }
            }
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StringLit(_, _)
            | Expr::ListNew { .. }
            | Expr::Path { .. }
            | Expr::Ident(_, _) => {}
        }
    }

    fn check_not_raw_lease_condition(&mut self, expr: &Expr, env: &TypeEnv, context: &str) {
        if let Some(Type::Named(ty_name)) = env.infer_expr_type(expr) {
            if self.lease_components.contains(&ty_name) {
                let (handle_desc, hint_var) = match expr {
                    Expr::Ident(name, _) => (format!("'{name}'"), name.as_str()),
                    _ => ("expression".to_string(), "x"),
                };
                self.push_error_with_help(
                    AuditRule::MandatoryAliveGuard,
                    self.source_path.clone(),
                    Some(expr.span()),
                    format!(
                        "lease component handle {handle_desc} (type '{ty_name}') cannot be used directly in {context} without 'alive(...)'; use 'if alive(...) {{ ... }} else {{ ... }}'"
                    ),
                    format!("check liveness explicitly: if alive({hint_var}) {{ ... }} else {{ ... }}"),
                );
            }
        }
    }

    // ------------------------------------------------------------------------
    // List<T> Element Type Safety
    // ------------------------------------------------------------------------

    fn validate_array_len(&mut self, len: &ArrayLen, span: Span) {
        match len {
            ArrayLen::Lit(0) => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(span),
                    "fixed-size array length must be a positive integer (> 0)",
                );
            }
            ArrayLen::Lit(_) => {}
            ArrayLen::Const(name) => match self.const_types.get(name) {
                Some(Type::Int) => match self.const_int_values.get(name) {
                    Some(&v) if v > 0 => {}
                    Some(&v) => {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(span),
                            format!(
                                "fixed-size array length const '{name}' must be positive (> 0), found {v}"
                            ),
                        );
                    }
                    None => {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(span),
                            format!(
                                "fixed-size array length const '{name}' must be a compile-time integer literal"
                            ),
                        );
                    }
                },
                Some(other) => {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(span),
                        format!(
                            "fixed-size array length const '{name}' must have type 'Int', found '{other}'"
                        ),
                    );
                }
                None => {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(span),
                        format!(
                            "unknown const '{name}' used as fixed-size array length"
                        ),
                    );
                }
            },
        }
    }

    fn validate_type_array_lens(&mut self, ty: &Type, span: Span) {
        match ty {
            Type::Array(inner, len) => {
                self.validate_array_len(len, span);
                self.validate_type_array_lens(inner, span);
            }
            Type::Slice(inner) => self.validate_type_array_lens(inner, span),
            Type::FixedStr(len) => {
                self.validate_array_len(len, span);
            }
            Type::List(inner) => self.validate_type_array_lens(inner, span),
            _ => {}
        }
    }

    fn type_contains_slice(ty: &Type) -> bool {
        match ty {
            Type::Slice(_) => true,
            Type::Array(inner, _) | Type::List(inner) => Self::type_contains_slice(inner),
            _ => false,
        }
    }

    fn reject_slice_type(&mut self, ty: &Type, context: &str, span: Span) {
        if Self::type_contains_slice(ty) {
            self.push_error(
                AuditRule::TypeSafety,
                self.source_path.clone(),
                Some(span),
                format!(
                    "unsized slice type '{ty}' is not allowed in {context}; slices are only supported in 'in' and 'inout' function parameters"
                ),
            );
        }
    }

    fn resolve_fixed_str_cap(&self, len: &ArrayLen) -> Option<usize> {
        match len {
            ArrayLen::Lit(n) if *n > 0 => Some(*n),
            ArrayLen::Const(name) => self
                .const_int_values
                .get(name)
                .copied()
                .filter(|&v| v > 0)
                .map(|v| v as usize),
            _ => None,
        }
    }

    fn check_fixed_str_literal_bounds(
        &mut self,
        expected_ty: &Type,
        value: &Expr,
        target_desc: &str,
        span: Span,
    ) {
        match expected_ty {
            Type::FixedStr(cap_len) => {
                let lit_str: Option<&str> = match value {
                    Expr::StringLit(s, _) => Some(s.as_str()),
                    Expr::Ident(c, _) => self.const_str_values.get(c).map(String::as_str),
                    _ => None,
                };
                if let (Some(cap), Some(s)) = (self.resolve_fixed_str_cap(cap_len), lit_str) {
                    if s.len() > cap {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(span),
                            format!(
                                "string literal of length {} exceeds fixed capacity Str<{cap}> for '{target_desc}'",
                                s.len()
                            ),
                        );
                    }
                }
            }
            Type::Array(elem_ty, _) => {
                if let Expr::ArrayLit { elements, .. } = value {
                    for (idx, elem) in elements.iter().enumerate() {
                        self.check_fixed_str_literal_bounds(
                            elem_ty,
                            elem,
                            &format!("{target_desc}[{idx}]"),
                            elem.span(),
                        );
                    }
                } else if let Expr::ArrayRepeat { value: elem, .. } = value {
                    self.check_fixed_str_literal_bounds(elem_ty, elem, target_desc, elem.span());
                }
            }
            _ => {}
        }
    }

    fn is_type_assignable(&self, expected: &Type, actual: &Type, env: &TypeEnv) -> bool {
        let exp = env.resolve_type(expected);
        let act = env.resolve_type(actual);
        if exp == act {
            return true;
        }
        match (&exp, &act) {
            (Type::FixedStr(_), Type::String | Type::FixedStr(_)) => true,
            (Type::String, Type::FixedStr(_)) => true,
            (Type::Array(e_elem, e_len), Type::Array(a_elem, a_len)) if e_len == a_len => {
                self.is_type_assignable(e_elem, a_elem, env)
            }
            (Type::Slice(e_elem), Type::Slice(a_elem)) => env.types_eq(e_elem, a_elem),
            (Type::Slice(e_elem), Type::Array(a_elem, _)) => env.types_eq(e_elem, a_elem),
            _ => false,
        }
    }

    fn check_list_type_safety(&mut self) {
        for item in &self.program.items {
            match item {
                Item::Component(c) | Item::LeaseComponent(c) => {
                    if let Some(cap) = &c.capacity {
                        self.validate_array_len(cap, c.span);
                        if matches!(item, Item::LeaseComponent(_)) {
                            if let Some(n) = self.resolve_fixed_str_cap(cap) {
                                if n > i32::MAX as usize {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(c.span),
                                        format!(
                                            "lease component '{}' capacity {} exceeds maximum supported lease pool size ({})",
                                            c.name,
                                            n,
                                            i32::MAX
                                        ),
                                    );
                                }
                            }
                        }
                    }
                    for f in &c.fields {
                        self.validate_type_array_lens(&f.ty, f.span);
                        self.reject_slice_type(&f.ty, &format!("component field '{}.{}'", c.name, f.name), f.span);
                    }
                }
                Item::Struct(s) => {
                    for f in &s.fields {
                        self.validate_type_array_lens(&f.ty, f.span);
                        self.reject_slice_type(&f.ty, &format!("struct field '{}.{}'", s.name, f.name), f.span);
                    }
                }
                Item::Enum(e) => {
                    for v in &e.variants {
                        if let Some(pty) = &v.payload {
                            self.validate_type_array_lens(pty, v.span);
                            self.reject_slice_type(pty, &format!("enum variant '{}::{}'", e.name, v.name), v.span);
                        }
                    }
                }
                Item::ExternFn(e) => {
                    for p in &e.params {
                        self.validate_type_array_lens(&p.ty, p.span);
                        if p.mode != ParamMode::Value {
                            match &p.ty {
                                Type::Slice(inner) if !Self::type_contains_slice(inner) => {}
                                _ => {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(p.span),
                                        format!(
                                            "'{}' parameter mode on extern fn '{}' is only supported for unsized slice types '[T]'",
                                            p.mode, e.name
                                        ),
                                    );
                                }
                            }
                        } else {
                            self.reject_slice_type(
                                &p.ty,
                                &format!("extern fn '{}' parameter '{}'", e.name, p.name),
                                p.span,
                            );
                        }
                    }
                    self.validate_type_array_lens(&e.return_type, e.span);
                    self.reject_slice_type(&e.return_type, &format!("extern fn '{}' return type", e.name), e.span);
                }
                Item::Fn(f) => {
                    self.current_file = self.fn_source_file(&f.name);
                    let mut env = self.make_type_env(f);
                    for p in &f.params {
                        self.validate_type_array_lens(&p.ty, p.span);
                        let resolved = env.resolve_type(&p.ty);
                        if p.mode == ParamMode::Value {
                            if matches!(&resolved, Type::Slice(_)) {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(p.span),
                                    format!(
                                        "slice parameter '{}' must use 'in' or 'inout' mode (e.g., 'in {resolved}' or 'inout {resolved}')",
                                        p.name
                                    ),
                                );
                            } else {
                                self.reject_slice_type(&resolved, &format!("parameter '{}'", p.name), p.span);
                            }
                        } else {
                            if let Type::Slice(inner) = &resolved {
                                if Self::type_contains_slice(inner) {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(p.span),
                                        format!(
                                            "nested unsized slice type '{resolved}' is not supported for parameter '{}'",
                                            p.name
                                        ),
                                    );
                                }
                            } else {
                                self.reject_slice_type(&resolved, &format!("parameter '{}'", p.name), p.span);
                            }
                            let is_ref_eligible = matches!(&resolved, Type::Array(_, _) | Type::Slice(_))
                                || matches!(&resolved, Type::Named(sn) if self.structs.contains_key(sn));
                            if !is_ref_eligible {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(p.span),
                                    format!(
                                        "'{}' parameter '{}' must have a value struct, fixed-size array '[T; N]', or slice '[T]' type, found '{resolved}'",
                                        p.mode, p.name
                                    ),
                                );
                            }
                        }
                    }
                    self.validate_type_array_lens(&f.return_type, f.span);
                    self.reject_slice_type(&f.return_type, "function return type", f.span);
                    self.check_list_types_block(&f.body, &f.return_type, &mut env);
                }
                Item::Const(c) => {
                    self.validate_type_array_lens(&c.ty, c.span);
                    self.reject_slice_type(&c.ty, &format!("const '{}'", c.name), c.span);
                }
                Item::Import(_) => {}
            }
        }
        self.current_file = self.source_path.clone();
    }

    fn check_list_types_block(&mut self, block: &Block, ret_ty: &Type, env: &mut TypeEnv) {
        env.push_scope();
        for stmt in &block.stmts {
            self.check_list_types_stmt(stmt, ret_ty, env);
        }
        env.pop_scope();
    }

    fn check_list_types_stmt(&mut self, stmt: &Stmt, ret_ty: &Type, env: &mut TypeEnv) {
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                if let Some(ann_ty) = ty {
                    self.validate_type_array_lens(ann_ty, *span);
                }
                if matches!(ty, Some(Type::Void)) {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(*span),
                        format!("local variable '{name}' cannot have type 'Void'"),
                    );
                }
                if let Expr::ListNew { elem_ty, .. } = value {
                    if let Some(et) = elem_ty {
                        self.validate_type_array_lens(et, *span);
                    }
                    match (ty, elem_ty) {
                        (None, None) => {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "cannot infer element type for 'List.new()' in binding '{name}'; annotate 'List<T>' or use 'List<T>.new()'"
                                ),
                            );
                        }
                        (Some(Type::List(ann)), Some(ctor)) if !env.types_eq(ann.as_ref(), ctor) => {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "type mismatch for '{name}': annotated 'List<{ann}>' but initialized with 'List<{ctor}>.new()'"
                                ),
                            );
                        }
                        (Some(other), _) if !matches!(other, Type::List(_)) => {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "type mismatch for '{name}': annotated '{other}' but initialized with 'List.new()'"
                                ),
                            );
                        }
                        _ => {}
                    }
                } else {
                    self.check_list_types_expr(value, env);
                    let inferred = env.infer_expr_type(value);
                    match (ty, &inferred) {
                        (Some(ann), Some(inf)) => {
                            if !self.is_type_assignable(ann, inf, env) {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "type mismatch for '{name}': annotated '{ann}' but initializer has type '{inf}'"
                                    ),
                                );
                            } else {
                                self.check_fixed_str_literal_bounds(ann, value, name, *span);
                            }
                        }
                        (None, None) => {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "cannot infer type for local variable '{name}' from initializer expression"
                                ),
                            );
                        }
                        (None, Some(Type::Void)) => {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "cannot bind 'Void' expression to local variable '{name}'"
                                ),
                            );
                        }
                        _ => {}
                    }
                }

                let resolved = ty
                    .as_ref()
                    .map(|t| env.resolve_type(t))
                    .or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    self.reject_slice_type(&t, &format!("local binding '{name}'"), *span);
                    env.insert(name.clone(), t);
                }
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                self.check_list_types_expr(target, env);
                self.check_list_types_expr(value, env);
                match target {
                    Expr::Ident(var_name, _) => {
                        if let (Some(expected_ty), Some(actual_ty)) =
                            (env.lookup(var_name).cloned(), env.infer_expr_type(value))
                        {
                            if !self.is_type_assignable(&expected_ty, &actual_ty, env) {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "type mismatch assigning to '{var_name}': expected '{expected_ty}', found '{actual_ty}'"
                                    ),
                                );
                            } else {
                                self.check_fixed_str_literal_bounds(
                                    &expected_ty,
                                    value,
                                    var_name,
                                    *span,
                                );
                            }
                        }
                    }
                    Expr::Index { object, .. } => {
                        if root_ident_name(target).is_none() {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                "cannot assign to indexed element of temporary expression",
                            );
                        }
                        if let Some(Type::Array(elem_ty, _) | Type::Slice(elem_ty)) =
                            env.infer_expr_type(object)
                        {
                            if let Some(actual_ty) = env.infer_expr_type(value) {
                                if !self.is_type_assignable(&elem_ty, &actual_ty, env) {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        format!(
                                            "type mismatch assigning to array element: expected '{elem_ty}', found '{actual_ty}'"
                                        ),
                                    );
                                } else {
                                    let desc = root_ident_name(target).unwrap_or("array");
                                    self.check_fixed_str_literal_bounds(
                                        &elem_ty,
                                        value,
                                        &format!("{desc}[...]"),
                                        *span,
                                    );
                                }
                            }
                        }
                    }
                    Expr::FieldAccess { object, field, .. } => {
                        if root_ident_name(target).is_none() {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "cannot assign to field '{field}' of temporary expression"
                                ),
                            );
                        }
                        if let Some(expected_ty) = env.infer_expr_type(target) {
                            if let Some(actual_ty) = env.infer_expr_type(value) {
                                if !self.is_type_assignable(&expected_ty, &actual_ty, env) {
                                    let owner = env
                                        .infer_expr_type(object)
                                        .map(|t| t.to_string())
                                        .or_else(|| {
                                            self.resolve_expr_component(target, env).map(|(c, _)| c)
                                        })
                                        .unwrap_or_else(|| "target".to_string());
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        format!(
                                            "type mismatch assigning to '{owner}.{field}': expected '{expected_ty}', found '{actual_ty}'"
                                        ),
                                    );
                                } else {
                                    let owner = self
                                        .resolve_expr_component(target, env)
                                        .map(|(c, _)| c)
                                        .or_else(|| root_ident_name(target).map(ToString::to_string))
                                        .unwrap_or_else(|| "target".to_string());
                                    self.check_fixed_str_literal_bounds(
                                        &expected_ty,
                                        value,
                                        &format!("{owner}.{field}"),
                                        *span,
                                    );
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                ..
            } => {
                self.check_list_types_expr(target, env);
                self.check_list_types_block(then_branch, ret_ty, env);
                self.check_list_types_block(else_branch, ret_ty, env);
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.check_list_types_expr(condition, env);
                self.check_list_types_block(then_branch, ret_ty, env);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.check_list_types_block(b, ret_ty, env),
                        ElseBranch::If(nested) => self.check_list_types_stmt(nested, ret_ty, env),
                    }
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.check_list_types_expr(condition, env);
                self.check_list_types_block(body, ret_ty, env);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParallelFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                let loop_kw = if matches!(stmt, Stmt::ParallelFor { .. }) {
                    "parallel_for"
                } else {
                    "for"
                };
                self.check_list_types_expr(start, env);
                self.check_list_types_expr(end, env);
                if let Some(st) = env.infer_expr_type(start) {
                    if st != Type::Int {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(start.span()),
                            format!(
                                "'{loop_kw}' range start expression must have type 'Int', found '{st}'"
                            ),
                        );
                    }
                }
                if let Some(et) = env.infer_expr_type(end) {
                    if et != Type::Int {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(end.span()),
                            format!(
                                "'{loop_kw}' range end expression must have type 'Int', found '{et}'"
                            ),
                        );
                    }
                }
                env.push_scope();
                if !(matches!(stmt, Stmt::ForRange { .. }) && var == "_") {
                    env.insert(var.clone(), Type::Int);
                }
                for s in &body.stmts {
                    self.check_list_types_stmt(s, ret_ty, env);
                }
                env.pop_scope();
            }
            Stmt::Match {
                scrutinee,
                arms,
                span,
            } => {
                self.check_list_types_expr(scrutinee, env);
                let enum_decl = match env.infer_expr_type(scrutinee) {
                    Some(Type::Named(ename)) => {
                        if let Some(&decl) = self.enums.get(&ename) {
                            Some(decl)
                        } else {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(scrutinee.span()),
                                format!(
                                    "'match' scrutinee has type '{ename}', which is not a declared 'enum'"
                                ),
                            );
                            None
                        }
                    }
                    Some(other) => {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(scrutinee.span()),
                            format!(
                                "'match' scrutinee must be an 'enum' type, found '{other}'"
                            ),
                        );
                        None
                    }
                    None => {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(scrutinee.span()),
                            "cannot infer enum type for 'match' scrutinee",
                        );
                        None
                    }
                };

                let mut covered: HashSet<String> = HashSet::new();
                for arm in arms {
                    let mut payload_ty: Option<Type> = None;
                    if let Some(decl) = enum_decl {
                        if arm.enum_name != decl.name {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(arm.span),
                                format!(
                                    "match arm uses enum '{}', expected '{}'",
                                    arm.enum_name, decl.name
                                ),
                            );
                        } else if let Some(variant) =
                            decl.variants.iter().find(|v| v.name == arm.variant_name)
                        {
                            if !covered.insert(arm.variant_name.clone()) {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(arm.span),
                                    format!(
                                        "duplicate match arm for '{}.{}'",
                                        decl.name, arm.variant_name
                                    ),
                                );
                            }
                            match (&variant.payload, &arm.binding) {
                                (Some(pty), Some(_)) => {
                                    payload_ty = Some(pty.clone());
                                }
                                (Some(pty), None) => {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(arm.span),
                                        format!(
                                            "match arm '{}.{}' must bind its '{pty}' payload",
                                            decl.name, arm.variant_name
                                        ),
                                    );
                                }
                                (None, Some(_)) => {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(arm.span),
                                        format!(
                                            "unit variant '{}.{}' has no payload to bind",
                                            decl.name, arm.variant_name
                                        ),
                                    );
                                }
                                (None, None) => {}
                            }
                        } else {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(arm.span),
                                format!(
                                    "unknown variant '{}.{}'",
                                    decl.name, arm.variant_name
                                ),
                            );
                        }
                    }

                    env.push_scope();
                    if let (Some(binding), Some(pty)) = (&arm.binding, payload_ty) {
                        env.insert(binding.clone(), pty);
                    }
                    for s in &arm.body.stmts {
                        self.check_list_types_stmt(s, ret_ty, env);
                    }
                    env.pop_scope();
                }

                if let Some(decl) = enum_decl {
                    for variant in &decl.variants {
                        if !covered.contains(&variant.name) {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "non-exhaustive 'match' on enum '{}': missing variant '{}.{}'",
                                    decl.name, decl.name, variant.name
                                ),
                            );
                        }
                    }
                }
            }
            Stmt::TryCatch {
                try_block,
                catch_binding,
                catch_block,
                ..
            } => {
                self.check_list_types_block(try_block, ret_ty, env);
                if let Some(cb) = catch_block {
                    env.push_scope();
                    if let Some(binding) = catch_binding {
                        env.insert(binding.clone(), Type::String);
                    }
                    for s in &cb.stmts {
                        self.check_list_types_stmt(s, ret_ty, env);
                    }
                    env.pop_scope();
                }
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } | Stmt::Mock { body, .. } => {
                self.check_list_types_block(body, ret_ty, env);
            }
            Stmt::Forall { params, body, .. } => {
                env.push_scope();
                for p in params {
                    env.insert(p.name.clone(), env.resolve_type(&p.ty));
                }
                for s in &body.stmts {
                    self.check_list_types_stmt(s, &Type::Bool, env);
                }
                env.pop_scope();
            }
            Stmt::Return { value, span } => {
                if let Some(e) = value {
                    self.check_list_types_expr(e, env);
                    self.check_fixed_str_literal_bounds(ret_ty, e, "return", *span);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Fail { message, .. } => {
                if let Some(e) = message {
                    self.check_list_types_expr(e, env);
                }
            }
            Stmt::Expr { expr, .. } => {
                self.check_list_types_expr(expr, env);
            }
        }
    }

    fn check_list_types_expr(&mut self, expr: &Expr, env: &TypeEnv) {
        match expr {
            Expr::Call { callee, args, span } => {
                for arg in args {
                    self.check_list_types_expr(arg, env);
                }
                if let Expr::Path { segments, .. } = callee.as_ref() {
                    if segments.len() == 2 {
                        let enum_name = &segments[0];
                        let field = &segments[1];
                        if let Some(&decl) = self.enums.get(enum_name) {
                            if let Some(variant) = decl.variants.iter().find(|v| v.name == *field) {
                                match &variant.payload {
                                    Some(expected_ty) => {
                                        if args.len() != 1 {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(*span),
                                                format!(
                                                    "enum variant '{enum_name}::{field}' expects 1 payload argument ('{expected_ty}'), found {}",
                                                    args.len()
                                                ),
                                            );
                                        } else if let Some(actual_ty) = env.infer_expr_type(&args[0])
                                        {
                                            if !env.types_eq(&actual_ty, expected_ty) {
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(args[0].span()),
                                                    format!(
                                                        "type mismatch in '{enum_name}::{field}(...)': expected '{expected_ty}', found '{actual_ty}'"
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                    None => {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            format!(
                                                "unit variant '{enum_name}::{field}' takes no payload arguments"
                                            ),
                                        );
                                    }
                                }
                            } else {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!("unknown enum variant '{enum_name}::{field}'"),
                                );
                            }
                            return;
                        }
                    }
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(*span),
                        format!(
                            "unknown module or enum path '{}'",
                            segments.join("::")
                        ),
                    );
                    return;
                }
                if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                    // Check enum payload constructor: `EnumName.Variant(val)`
                    if let Expr::Ident(enum_name, _) = object.as_ref() {
                        if let Some(&decl) = self.enums.get(enum_name) {
                            if let Some(variant) = decl.variants.iter().find(|v| v.name == *field) {
                                match &variant.payload {
                                    Some(expected_ty) => {
                                        if args.len() != 1 {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(*span),
                                                format!(
                                                    "enum variant '{enum_name}.{field}' expects 1 payload argument ('{expected_ty}'), found {}",
                                                    args.len()
                                                ),
                                            );
                                        } else if let Some(actual_ty) = env.infer_expr_type(&args[0])
                                        {
                                            if actual_ty != *expected_ty {
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(args[0].span()),
                                                    format!(
                                                        "type mismatch in '{enum_name}.{field}(...)': expected '{expected_ty}', found '{actual_ty}'"
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                    None => {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            format!(
                                                "unit variant '{enum_name}.{field}' takes no payload arguments"
                                            ),
                                        );
                                    }
                                }
                            } else {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!("unknown enum variant '{enum_name}.{field}'"),
                                );
                            }
                            return;
                        }
                    }

                    self.check_list_types_expr(object, env);
                    if let Some(Type::List(elem_ty)) = env.infer_expr_type(object) {
                        match field.as_str() {
                            "push" => {
                                if args.len() != 1 {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        format!(
                                            "'List<{elem_ty}>.push' expects 1 argument, found {}",
                                            args.len()
                                        ),
                                    );
                                } else if let Some(actual) = env.infer_expr_type(&args[0]) {
                                    if actual != *elem_ty {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(args[0].span()),
                                            format!(
                                                "type mismatch in 'List<{elem_ty}>.push(...)': expected '{elem_ty}', found '{actual}'"
                                            ),
                                        );
                                    }
                                }
                            }
                            "set" => {
                                if args.len() != 2 {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        format!(
                                            "'List<{elem_ty}>.set' expects 2 arguments (index, val), found {}",
                                            args.len()
                                        ),
                                    );
                                } else {
                                    if let Some(idx_ty) = env.infer_expr_type(&args[0]) {
                                        if idx_ty != Type::Int {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(args[0].span()),
                                                format!(
                                                    "type mismatch in 'List<{elem_ty}>.set(index, ...)': index must be 'Int', found '{idx_ty}'"
                                                ),
                                            );
                                        }
                                    }
                                    if let Some(val_ty) = env.infer_expr_type(&args[1]) {
                                        if val_ty != *elem_ty {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(args[1].span()),
                                                format!(
                                                    "type mismatch in 'List<{elem_ty}>.set(..., val)': expected '{elem_ty}', found '{val_ty}'"
                                                ),
                                            );
                                        }
                                    }
                                }
                            }
                            "get" => {
                                if args.len() != 1 {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        format!(
                                            "'List<{elem_ty}>.get' expects 1 argument (index), found {}",
                                            args.len()
                                        ),
                                    );
                                } else if let Some(idx_ty) = env.infer_expr_type(&args[0]) {
                                    if idx_ty != Type::Int {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(args[0].span()),
                                            format!(
                                                "type mismatch in 'List<{elem_ty}>.get(index)': index must be 'Int', found '{idx_ty}'"
                                            ),
                                        );
                                    }
                                }
                            }
                            "len" | "clear" => {
                                if !args.is_empty() {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        format!(
                                            "'List<{elem_ty}>.{field}' expects 0 arguments, found {}",
                                            args.len()
                                        ),
                                    );
                                }
                            }
                            other => {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "unknown method '.{other}' on 'List<{elem_ty}>' (supported: push, get, set, len, clear)"
                                    ),
                                );
                            }
                        }
                    } else if let Some(obj_ty) = env.infer_expr_type(object) {
                        if matches!(obj_ty, Type::String | Type::FixedStr(_)) {
                            let is_fixed = matches!(obj_ty, Type::FixedStr(_));
                            match field.as_str() {
                                "copy" if is_fixed => {
                                    if args.len() != 1 {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            format!(
                                                "'{obj_ty}.copy' expects 1 argument (String or Str<M>), found {}",
                                                args.len()
                                            ),
                                        );
                                    } else {
                                        if let Some(t) = env.infer_expr_type(&args[0]) {
                                            if !matches!(t, Type::String | Type::FixedStr(_)) {
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(args[0].span()),
                                                    format!(
                                                        "type mismatch in '{obj_ty}.copy(...)': expected 'String' or 'Str<M>', found '{t}'"
                                                    ),
                                                );
                                            }
                                        }
                                        let desc = root_ident_name(object).unwrap_or("Str");
                                        self.check_fixed_str_literal_bounds(
                                            &obj_ty, &args[0], desc, *span,
                                        );
                                    }
                                }
                                "len" => {
                                    if !args.is_empty() {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            format!(
                                                "'{obj_ty}.len' expects 0 arguments, found {}",
                                                args.len()
                                            ),
                                        );
                                    }
                                }
                                "slice" => {
                                    if args.len() != 2 {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            format!(
                                                "'{obj_ty}.slice' expects 2 arguments (start, end), found {}",
                                                args.len()
                                            ),
                                        );
                                    } else {
                                        for (label, arg) in [("start", &args[0]), ("end", &args[1])] {
                                            if let Some(t) = env.infer_expr_type(arg) {
                                                if t != Type::Int {
                                                    self.push_error(
                                                        AuditRule::TypeSafety,
                                                        self.source_path.clone(),
                                                        Some(arg.span()),
                                                        format!(
                                                            "type mismatch in '{obj_ty}.slice': '{label}' must be 'Int', found '{t}'"
                                                        ),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                                "contains" | "starts_with" | "find" => {
                                    if args.len() != 1 {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            format!(
                                                "'{obj_ty}.{field}' expects 1 argument (String), found {}",
                                                args.len()
                                            ),
                                        );
                                    } else if let Some(t) = env.infer_expr_type(&args[0]) {
                                        if !matches!(t, Type::String | Type::FixedStr(_)) {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(args[0].span()),
                                                format!(
                                                    "type mismatch in '{obj_ty}.{field}': expected 'String', found '{t}'"
                                                ),
                                            );
                                        }
                                    }
                                }
                                "find_from" => {
                                    if args.len() != 2 {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            format!(
                                                "'{obj_ty}.find_from' expects 2 arguments (sub: String, start: Int), found {}",
                                                args.len()
                                            ),
                                        );
                                    } else {
                                        if let Some(t0) = env.infer_expr_type(&args[0]) {
                                            if !matches!(t0, Type::String | Type::FixedStr(_)) {
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(args[0].span()),
                                                    format!(
                                                        "type mismatch in '{obj_ty}.find_from' arg 1 (sub): expected 'String', found '{t0}'"
                                                    ),
                                                );
                                            }
                                        }
                                        if let Some(t1) = env.infer_expr_type(&args[1]) {
                                            if t1 != Type::Int {
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(args[1].span()),
                                                    format!(
                                                        "type mismatch in '{obj_ty}.find_from' arg 2 (start): expected 'Int', found '{t1}'"
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                }
                                "char_at" | "byte_at" => {
                                    if args.len() != 1 {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            format!(
                                                "'{obj_ty}.{field}' expects 1 argument (index), found {}",
                                                args.len()
                                            ),
                                        );
                                    } else if let Some(t) = env.infer_expr_type(&args[0]) {
                                        if t != Type::Int {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(args[0].span()),
                                                format!(
                                                    "type mismatch in '{obj_ty}.{field}': index must be 'Int', found '{t}'"
                                                ),
                                            );
                                        }
                                    }
                                }
                                other => {
                                    let supported = if is_fixed {
                                        "len, copy, slice, contains, starts_with, find, find_from, char_at, byte_at"
                                    } else {
                                        "len, slice, contains, starts_with, find, find_from, char_at, byte_at"
                                    };
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        format!(
                                            "unknown method '.{other}' on '{obj_ty}' (supported: {supported})"
                                        ),
                                    );
                                }
                            }
                        } else if matches!(obj_ty, Type::Slice(_) | Type::Array(_, _)) {
                            match field.as_str() {
                                "len" => {
                                    if !args.is_empty() {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            format!(
                                                "'{obj_ty}.len' expects 0 arguments, found {}",
                                                args.len()
                                            ),
                                        );
                                    }
                                }
                                other => {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        format!(
                                            "unknown method '.{other}' on '{obj_ty}' (supported: len)"
                                        ),
                                    );
                                }
                            }
                        }
                    }
                } else if let Expr::Ident(fn_name, _) = callee.as_ref() {
                    match fn_name.as_str() {
                        "int_to_str" => {
                            if args.len() != 1 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'int_to_str' expects 1 argument (Int), found {}",
                                        args.len()
                                    ),
                                );
                            } else if let Some(t) = env.infer_expr_type(&args[0]) {
                                if t != Type::Int {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(args[0].span()),
                                        format!(
                                            "type mismatch in 'int_to_str(...)': expected 'Int', found '{t}'"
                                        ),
                                    );
                                }
                            }
                        }
                        "float_to_str" => {
                            if args.len() != 1 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'float_to_str' expects 1 argument (Float), found {}",
                                        args.len()
                                    ),
                                );
                            } else if let Some(t) = env.infer_expr_type(&args[0]) {
                                if t != Type::Float {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(args[0].span()),
                                        format!(
                                            "type mismatch in 'float_to_str(...)': expected 'Float', found '{t}'"
                                        ),
                                    );
                                }
                            }
                        }
                        "float_to_str_fixed" => {
                            if args.len() != 2 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'float_to_str_fixed' expects 2 arguments (val: Float, decimals: Int), found {}",
                                        args.len()
                                    ),
                                );
                            } else {
                                if let Some(t0) = env.infer_expr_type(&args[0]) {
                                    if t0 != Type::Float {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(args[0].span()),
                                            format!(
                                                "type mismatch in 'float_to_str_fixed(...)' arg 1 (val): expected 'Float', found '{t0}'"
                                            ),
                                        );
                                    }
                                }
                                if let Some(t1) = env.infer_expr_type(&args[1]) {
                                    if t1 != Type::Int {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(args[1].span()),
                                            format!(
                                                "type mismatch in 'float_to_str_fixed(...)' arg 2 (decimals): expected 'Int', found '{t1}'"
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                        "str_to_int" => {
                            if args.len() != 1 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'str_to_int' expects 1 argument (String), found {}",
                                        args.len()
                                    ),
                                );
                            } else if let Some(t) = env.infer_expr_type(&args[0]) {
                                if !matches!(t, Type::String | Type::FixedStr(_)) {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(args[0].span()),
                                        format!(
                                            "type mismatch in 'str_to_int(...)': expected 'String', found '{t}'"
                                        ),
                                    );
                                }
                            }
                        }
                        "assert" => {
                            if args.is_empty() || args.len() > 2 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'assert' expects 1 or 2 arguments (cond: Bool[, msg: String]), found {}",
                                        args.len()
                                    ),
                                );
                            } else {
                                if let Some(t0) = env.infer_expr_type(&args[0]) {
                                    if t0 != Type::Bool {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(args[0].span()),
                                            format!(
                                                "type mismatch in 'assert(...)' condition: expected 'Bool', found '{t0}'"
                                            ),
                                        );
                                    }
                                }
                                if args.len() == 2 {
                                    if let Some(t1) = env.infer_expr_type(&args[1]) {
                                        if !matches!(t1, Type::String | Type::FixedStr(_)) {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(args[1].span()),
                                                format!(
                                                    "type mismatch in 'assert(...)' message: expected 'String' or 'Str<N>', found '{t1}'"
                                                ),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        "file_read" | "file_read_bytes" => {
                            if args.len() != 1 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'{fn_name}' expects 1 argument (path: String), found {}",
                                        args.len()
                                    ),
                                );
                            } else if let Some(t) = env.infer_expr_type(&args[0]) {
                                if !matches!(t, Type::String | Type::FixedStr(_)) {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(args[0].span()),
                                        format!(
                                            "type mismatch in '{fn_name}(...)': expected 'String' or 'Str<N>', found '{t}'"
                                        ),
                                    );
                                }
                            }
                        }
                        "file_write" => {
                            if args.len() != 2 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'file_write' expects 2 arguments (path: String, content: String), found {}",
                                        args.len()
                                    ),
                                );
                            } else {
                                if let Some(t0) = env.infer_expr_type(&args[0]) {
                                    if !matches!(t0, Type::String | Type::FixedStr(_)) {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(args[0].span()),
                                            format!(
                                                "type mismatch in 'file_write(...)' arg 1 (path): expected 'String' or 'Str<N>', found '{t0}'"
                                            ),
                                        );
                                    }
                                }
                                if let Some(t1) = env.infer_expr_type(&args[1]) {
                                    if !matches!(t1, Type::String | Type::FixedStr(_)) {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(args[1].span()),
                                            format!(
                                                "type mismatch in 'file_write(...)' arg 2 (content): expected 'String' or 'Str<N>', found '{t1}'"
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                        "file_write_bytes" => {
                            if args.len() != 2 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'file_write_bytes' expects 2 arguments (path: String, data: [Int; N] or List<Int>), found {}",
                                        args.len()
                                    ),
                                );
                            } else {
                                if let Some(t0) = env.infer_expr_type(&args[0]) {
                                    if !matches!(t0, Type::String | Type::FixedStr(_)) {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(args[0].span()),
                                            format!(
                                                "type mismatch in 'file_write_bytes(...)' arg 1 (path): expected 'String' or 'Str<N>', found '{t0}'"
                                            ),
                                        );
                                    }
                                }
                                if let Some(t1) = env.infer_expr_type(&args[1]) {
                                    let resolved = env.resolve_type(&t1);
                                    let is_int_bytes = matches!(
                                        &resolved,
                                        Type::Array(inner, _)
                                            | Type::Slice(inner)
                                            | Type::List(inner)
                                            if matches!(inner.as_ref(), Type::Int)
                                    );
                                    if !is_int_bytes {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(args[1].span()),
                                            format!(
                                                "type mismatch in 'file_write_bytes(...)' arg 2 (data): expected '[Int; N]', '[Int]', or 'List<Int>', found '{resolved}'"
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                        "sqrt" | "sin" | "cos" | "tan" | "floor" | "ceil" | "round" | "trunc"
                        | "asin" | "acos" | "log" | "exp" => {
                            if args.len() != 1 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'{fn_name}' expects 1 argument (Float), found {}",
                                        args.len()
                                    ),
                                );
                            } else if let Some(t) = env.infer_expr_type(&args[0]) {
                                if t != Type::Float {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(args[0].span()),
                                        format!(
                                            "type mismatch in '{fn_name}(...)': expected 'Float', found '{t}'"
                                        ),
                                    );
                                }
                            }
                        }
                        "atan2" | "pow" | "fmod" => {
                            if args.len() != 2 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'{fn_name}' expects 2 arguments (Float, Float), found {}",
                                        args.len()
                                    ),
                                );
                            } else {
                                for (idx, arg) in args.iter().enumerate() {
                                    if let Some(t) = env.infer_expr_type(arg) {
                                        if t != Type::Float {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(arg.span()),
                                                format!(
                                                    "type mismatch in '{fn_name}(...)' argument {}: expected 'Float', found '{t}'",
                                                    idx + 1
                                                ),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        "to_float" => {
                            if args.len() != 1 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'to_float' expects 1 argument (Int), found {}",
                                        args.len()
                                    ),
                                );
                            } else if let Some(t) = env.infer_expr_type(&args[0]) {
                                if t != Type::Int {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(args[0].span()),
                                        format!(
                                            "type mismatch in 'to_float(...)': expected 'Int', found '{t}'"
                                        ),
                                    );
                                }
                            }
                        }
                        "to_int" => {
                            if args.len() != 1 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'to_int' expects 1 argument (Float), found {}",
                                        args.len()
                                    ),
                                );
                            } else if let Some(t) = env.infer_expr_type(&args[0]) {
                                if t != Type::Float {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(args[0].span()),
                                        format!(
                                            "type mismatch in 'to_int(...)': expected 'Float', found '{t}'"
                                        ),
                                    );
                                }
                            }
                        }
                        "abs" => {
                            if args.len() != 1 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'abs' expects 1 argument (Int or Float), found {}",
                                        args.len()
                                    ),
                                );
                            } else if let Some(t) = env.infer_expr_type(&args[0]) {
                                if !matches!(t, Type::Int | Type::Float) {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(args[0].span()),
                                        format!(
                                            "type mismatch in 'abs(...)': expected 'Int' or 'Float', found '{t}'"
                                        ),
                                    );
                                }
                            }
                        }
                        "min" | "max" => {
                            if args.len() != 2 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'{fn_name}' expects 2 arguments (a, b), found {}",
                                        args.len()
                                    ),
                                );
                            } else {
                                let t0 = env.infer_expr_type(&args[0]);
                                let t1 = env.infer_expr_type(&args[1]);
                                for (arg, ty) in [(&args[0], &t0), (&args[1], &t1)] {
                                    if let Some(t) = ty {
                                        if !matches!(t, Type::Int | Type::Float) {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(arg.span()),
                                                format!(
                                                    "type mismatch in '{fn_name}(...)': expected 'Int' or 'Float', found '{t}'"
                                                ),
                                            );
                                        }
                                    }
                                }
                                if let (Some(a), Some(b)) = (t0, t1) {
                                    if matches!(a, Type::Int | Type::Float)
                                        && matches!(b, Type::Int | Type::Float)
                                        && a != b
                                    {
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            format!(
                                                "type mismatch in '{fn_name}(...)': arguments must have matching numeric types, found '{a}' and '{b}'"
                                            ),
                                        );
                                    }
                                }
                            }
                        }
                        "clamp" => {
                            if args.len() != 3 {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "'clamp' expects 3 arguments (val, min, max), found {}",
                                        args.len()
                                    ),
                                );
                            } else {
                                let t0 = env.infer_expr_type(&args[0]);
                                let t1 = env.infer_expr_type(&args[1]);
                                let t2 = env.infer_expr_type(&args[2]);
                                for (arg, ty) in [(&args[0], &t0), (&args[1], &t1), (&args[2], &t2)] {
                                    if let Some(t) = ty {
                                        if !matches!(t, Type::Int | Type::Float) {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(arg.span()),
                                                format!(
                                                    "type mismatch in 'clamp(...)': expected 'Int' or 'Float', found '{t}'"
                                                ),
                                            );
                                        }
                                    }
                                }
                                if let Some(base) = t0.filter(|t| matches!(t, Type::Int | Type::Float))
                                {
                                    for (arg, ty) in [(&args[1], t1), (&args[2], t2)] {
                                        if let Some(t) = ty {
                                            if matches!(t, Type::Int | Type::Float) && t != base {
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(arg.span()),
                                                    format!(
                                                        "type mismatch in 'clamp(...)': expected '{base}' to match first argument, found '{t}'"
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {
                            if let Some(&fdecl) = self
                                .fn_decls
                                .get(fn_name)
                                .or_else(|| self.bridge_fn_decls.get(fn_name))
                            {
                                for (param, arg) in fdecl.params.iter().zip(args.iter()) {
                                    self.check_fixed_str_literal_bounds(
                                        &param.ty,
                                        arg,
                                        &format!("{fn_name}({})", param.name),
                                        arg.span(),
                                    );
                                    let expected_ty = env.resolve_type(&param.ty);
                                    if matches!(&expected_ty, Type::Slice(_)) {
                                        if let Some(actual_ty) = env.infer_expr_type(arg) {
                                            if !self.is_type_assignable(&expected_ty, &actual_ty, env) {
                                                let callee_disp = self.display_fn_name(fn_name);
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(arg.span()),
                                                    format!(
                                                        "type mismatch for slice parameter '{}' of '{callee_disp}': expected '{expected_ty}', found '{actual_ty}'",
                                                        param.name
                                                    ),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    self.check_list_types_expr(callee, env);
                }
            }
            Expr::Path { segments, span } => {
                if segments.len() == 2 {
                    let enum_name = &segments[0];
                    let field = &segments[1];
                    if let Some(&decl) = self.enums.get(enum_name) {
                        if let Some(variant) = decl.variants.iter().find(|v| v.name == *field) {
                            if let Some(pty) = &variant.payload {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "enum variant '{enum_name}::{field}' requires a payload of type '{pty}'"
                                    ),
                                );
                            }
                        } else {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!("unknown enum variant '{enum_name}::{field}'"),
                            );
                        }
                        return;
                    }
                }
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    format!("unknown module or enum path '{}'", segments.join("::")),
                );
            }
            Expr::FieldAccess {
                object,
                field,
                span,
            } => {
                if let Expr::Ident(enum_name, _) = object.as_ref() {
                    if let Some(&decl) = self.enums.get(enum_name) {
                        if let Some(variant) = decl.variants.iter().find(|v| v.name == *field) {
                            if let Some(pty) = &variant.payload {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "enum variant '{enum_name}.{field}' requires a payload of type '{pty}'"
                                    ),
                                );
                            }
                        } else {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!("unknown enum variant '{enum_name}.{field}'"),
                            );
                        }
                        return;
                    }
                }
                self.check_list_types_expr(object, env);
                match env.infer_expr_type(object) {
                    Some(Type::String) => {
                        if field == "len" {
                            self.push_error_with_help(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                "field access '.len' is not supported on 'String'; use 'str::str_len()' from 'std/str.aware' (or '.len()')",
                                "replace '.len' with 'str::str_len(s)' (importing 'std/str.aware') or call '.len()'",
                            );
                        } else {
                            self.push_error_with_help(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "unknown field '.{field}' on 'String' ('String' has no fields)"
                                ),
                                "use 'std/str.aware' helpers (such as 'str::str_len()') or string methods like '.len()'",
                            );
                        }
                    }
                    Some(Type::FixedStr(cap)) => {
                        if field == "len" {
                            self.push_error_with_help(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "field access '.len' is not supported on 'Str<{cap}>'; use '.len()' or 'str::str_len()'"
                                ),
                                "call '.len()' as a method instead of accessing '.len' as a field",
                            );
                        } else {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!("unknown field '.{field}' on 'Str<{cap}>'"),
                            );
                        }
                    }
                    Some(Type::Named(sname)) => {
                        if self.structs.contains_key(&sname)
                            && !self
                                .struct_field_types
                                .contains_key(&(sname.clone(), field.clone()))
                        {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!("unknown field '{field}' on struct '{sname}'"),
                            );
                        }
                    }
                    _ => {}
                }
            }
            Expr::StructLit { name, fields, span } => {
                for (_, val, _) in fields {
                    self.check_list_types_expr(val, env);
                }
                let Some(&decl) = self.structs.get(name) else {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(*span),
                        format!("unknown struct '{name}' in struct literal"),
                    );
                    return;
                };
                let mut provided = HashSet::new();
                for (fname, val, fspan) in fields {
                    if !provided.insert(fname.clone()) {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(*fspan),
                            format!("duplicate field '{fname}' in struct literal '{name}'"),
                        );
                    }
                    if let Some(expected_ty) =
                        self.struct_field_types.get(&(name.clone(), fname.clone())).cloned()
                    {
                        if let Some(actual_ty) = env.infer_expr_type(val) {
                            if !self.is_type_assignable(&expected_ty, &actual_ty, env) {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(val.span()),
                                    format!(
                                        "type mismatch for field '{name}.{fname}': expected '{expected_ty}', found '{actual_ty}'"
                                    ),
                                );
                            } else {
                                self.check_fixed_str_literal_bounds(
                                    &expected_ty,
                                    val,
                                    &format!("{name}.{fname}"),
                                    val.span(),
                                );
                            }
                        }
                    } else {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(*fspan),
                            format!("unknown field '{fname}' in struct literal '{name}'"),
                        );
                    }
                }
                for req in &decl.fields {
                    if !provided.contains(&req.name) {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "struct literal '{name}' is missing required field '{}'",
                                req.name
                            ),
                        );
                    }
                }
            }
            Expr::ArrayLit { elements, .. } => {
                for elem in elements {
                    self.check_list_types_expr(elem, env);
                }
                if let Some(first_ty) = elements.first().and_then(|e| env.infer_expr_type(e)) {
                    for elem in elements.iter().skip(1) {
                        if let Some(et) = env.infer_expr_type(elem) {
                            if !env.types_eq(&et, &first_ty) {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(elem.span()),
                                    format!(
                                        "type mismatch in array literal: expected '{first_ty}', found '{et}'"
                                    ),
                                );
                            }
                        }
                    }
                }
            }
            Expr::StrFrom { len, value, span } => {
                self.validate_array_len(len, *span);
                self.check_list_types_expr(value, env);
                if let Some(actual_ty) = env.infer_expr_type(value) {
                    if !matches!(actual_ty, Type::String | Type::FixedStr(_)) {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(value.span()),
                            format!(
                                "type mismatch in 'Str<{len}>.from(...)': expected 'String' or 'Str<M>', found '{actual_ty}'"
                            ),
                        );
                    }
                }
                self.check_fixed_str_literal_bounds(
                    &Type::FixedStr(len.clone()),
                    value,
                    &format!("Str<{len}>.from"),
                    *span,
                );
            }
            Expr::ArrayRepeat { value, len, span } => {
                self.check_list_types_expr(value, env);
                self.validate_array_len(len, *span);
            }
            Expr::Index { object, index, .. } => {
                self.check_list_types_expr(object, env);
                self.check_list_types_expr(index, env);
                if matches!(
                    env.infer_expr_type(object),
                    Some(Type::Array(_, _) | Type::Slice(_))
                ) {
                    if let Some(idx_ty) = env.infer_expr_type(index) {
                        if idx_ty != Type::Int {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(index.span()),
                                format!(
                                    "array index must have type 'Int', found '{idx_ty}'"
                                ),
                            );
                        }
                    }
                }
            }
            Expr::Alive { target, .. } => self.check_list_types_expr(target, env),
            Expr::Unary { op, operand, span } => {
                self.check_list_types_expr(operand, env);
                if *op == UnaryOp::BitNot {
                    if let Some(t) = env.infer_expr_type(operand) {
                        if t != Type::Int {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "bitwise NOT '~' requires an 'Int' operand, found '{t}'"
                                ),
                            );
                        }
                    }
                }
            }
            Expr::Cast {
                expr,
                target_ty,
                span,
            } => {
                self.check_list_types_expr(expr, env);
                if !matches!(target_ty, Type::Int | Type::Float) {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(*span),
                        format!(
                            "invalid cast target '{target_ty}': only 'as Int' and 'as Float' are supported"
                        ),
                    );
                    return;
                }
                if let Some(src_ty) = env.infer_expr_type(expr) {
                    if !matches!(src_ty, Type::Int | Type::Float) {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "invalid cast from '{src_ty}' to '{target_ty}': only numeric casts between 'Int' and 'Float' are supported"
                            ),
                        );
                    }
                }
            }
            Expr::Binary {
                left,
                op,
                right,
                span,
            } => {
                self.check_list_types_expr(left, env);
                self.check_list_types_expr(right, env);
                if let (Some(lt), Some(rt)) = (env.infer_expr_type(left), env.infer_expr_type(right))
                {
                    if matches!(
                        op,
                        BinaryOp::BitAnd
                            | BinaryOp::BitOr
                            | BinaryOp::BitXor
                            | BinaryOp::Shl
                            | BinaryOp::Shr
                    ) {
                        if lt != Type::Int || rt != Type::Int {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "bitwise operator requires 'Int' operands, found '{lt}' and '{rt}'"
                                ),
                            );
                        }
                    } else if matches!(op, BinaryOp::Eq | BinaryOp::Neq)
                        && (matches!(&lt, Type::Named(n) if self.enums.contains_key(n))
                            || matches!(&rt, Type::Named(n) if self.enums.contains_key(n)))
                        && lt != rt
                    {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(*span),
                            format!("cannot compare enum '{lt}' with '{rt}'"),
                        );
                    } else if (matches!(lt, Type::String | Type::FixedStr(_))
                        || matches!(rt, Type::String | Type::FixedStr(_)))
                        && !(matches!(lt, Type::String | Type::FixedStr(_))
                            && matches!(rt, Type::String | Type::FixedStr(_)))
                    {
                        match op {
                            BinaryOp::Add => {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "cannot concatenate '{lt}' with '{rt}'; convert with 'int_to_str(...)'"
                                    ),
                                );
                            }
                            BinaryOp::Eq | BinaryOp::Neq => {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!("cannot compare '{lt}' with '{rt}'"),
                                );
                            }
                            _ => {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!("unsupported string operator on '{lt}' and '{rt}'"),
                                );
                            }
                        }
                    }
                }
            }
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StringLit(_, _)
            | Expr::ListNew { .. }
            | Expr::Ident(_, _) => {}
        }
    }

    // ------------------------------------------------------------------------
    // Rule 2: Unread Variables & Dead-End Writes
    // ------------------------------------------------------------------------

    fn check_rule2_unread_and_dead_writes(&mut self) {
        let fns: Vec<&'a FnDecl> = self
            .program
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .collect();

        let mut intra_dead_field_spans: HashSet<Span> = HashSet::new();

        for f in fns {
            let fn_file = self.fn_source_file(&f.name);
            let is_reachable = self.reachable_fns.contains(&f.name);
            let mut tracker = LivenessTracker::new(
                f,
                &self.components,
                &self.comp_field_types,
                &self.structs,
                &self.struct_field_types,
                &self.enum_variants,
                &self.fn_decls,
                &self.extra_fn_return_types,
                &self.const_types,
                &self.const_int_values,
                &self.effective_reads,
            );
            tracker.analyze_function();

            for err in tracker.collect_errors(&fn_file, &mut intra_dead_field_spans) {
                self.errors.push(err);
            }

            if is_reachable {
                self.global_field_reads.extend(tracker.field_reads);
                self.global_field_writes.extend(
                    tracker
                        .field_writes
                        .into_iter()
                        .map(|(c, fld, sp)| (c, fld, sp, fn_file.clone())),
                );
                self.global_struct_field_reads
                    .extend(tracker.struct_field_reads);
                self.global_struct_field_writes.extend(
                    tracker
                        .struct_field_writes
                        .into_iter()
                        .map(|(sn, fld, sp)| (sn, fld, sp, fn_file.clone())),
                );
            }
        }

        // Program-wide dead-end component field writes (written in reachable code, never read anywhere).
        let mut reported_fields: HashSet<(String, String)> = HashSet::new();
        for (comp, field, span, file) in &self.global_field_writes.clone() {
            if !self
                .global_field_reads
                .contains(&(comp.clone(), field.clone()))
                && !intra_dead_field_spans.contains(span)
                && reported_fields.insert((comp.clone(), field.clone()))
            {
                self.push_error_with_help(
                    AuditRule::UnreadOrDeadWrite,
                    file.clone(),
                    Some(*span),
                    format!(
                        "dead-end write to component field '{comp}.{field}': field is never read anywhere in the reachable program"
                    ),
                    format!(
                        "read '{comp}.{field}' in a reachable function or remove the unused write/field"
                    ),
                );
            }
        }

        // Program-wide unread struct fields (initialized/written in reachable code, never read anywhere).
        // Imported `std/` and `lib/` library structs (e.g., `StrVec.data`, `Pool.sparse`) are exempt so
        // callers that only use a subset of a library type's API do not get spurious unread-field errors;
        // all user-defined structs remain strictly checked.
        let mut reported_struct_fields: HashSet<(String, String)> = HashSet::new();
        for (sname, field, span, file) in &self.global_struct_field_writes.clone() {
            if !self.std_struct_names.contains(sname)
                && !self
                    .global_struct_field_reads
                    .contains(&(sname.clone(), field.clone()))
                && !intra_dead_field_spans.contains(span)
                && reported_struct_fields.insert((sname.clone(), field.clone()))
            {
                let disp_struct = demangle_mod_symbol(sname);
                self.push_error_with_help(
                    AuditRule::UnreadOrDeadWrite,
                    file.clone(),
                    Some(*span),
                    format!(
                        "unread struct field '{disp_struct}.{field}': field is written but never read anywhere in the reachable program"
                    ),
                    format!(
                        "read '{disp_struct}.{field}' in a reachable function or remove the unused field"
                    ),
                );
            }
        }
    }

    // ------------------------------------------------------------------------
    // Struct & Enum Definition Validation (Duplicate Fields & Value Cycles)
    // ------------------------------------------------------------------------

    fn check_struct_and_enum_defs(&mut self) {
        let mut type_deps: HashMap<String, Vec<(String, Span)>> = HashMap::new();
        let mut type_order: Vec<String> = Vec::new();
        let mut seen_types: HashSet<String> = HashSet::new();

        for item in &self.program.items {
            match item {
                Item::Struct(s) => {
                    let mut seen_fields = HashSet::new();
                    let mut deps = Vec::new();
                    for f in &s.fields {
                        if !seen_fields.insert(f.name.clone()) {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(f.span),
                                format!("duplicate field '{}' in struct '{}'", f.name, s.name),
                            );
                        }
                        collect_user_type_deps(&f.ty, &self.structs, &self.enums, f.span, &mut deps);
                    }
                    if seen_types.insert(s.name.clone()) {
                        type_order.push(s.name.clone());
                    }
                    type_deps.insert(s.name.clone(), deps);
                }
                Item::Enum(e) => {
                    let mut deps = Vec::new();
                    for v in &e.variants {
                        if let Some(pty) = &v.payload {
                            collect_user_type_deps(pty, &self.structs, &self.enums, v.span, &mut deps);
                        }
                    }
                    if seen_types.insert(e.name.clone()) {
                        type_order.push(e.name.clone());
                    }
                    type_deps.insert(e.name.clone(), deps);
                }
                _ => {}
            }
        }

        let mut color: HashMap<String, u8> = HashMap::new(); // 0=unvisited, 1=visiting, 2=done
        let mut stack: Vec<String> = Vec::new();
        let mut reported_cycles: HashSet<String> = HashSet::new();

        for name in &type_order {
            if color.get(name).copied().unwrap_or(0) == 0 {
                self.dfs_check_value_type_cycle(
                    name,
                    &type_deps,
                    &mut color,
                    &mut stack,
                    &mut reported_cycles,
                );
            }
        }
    }

    fn dfs_check_value_type_cycle(
        &mut self,
        node: &str,
        type_deps: &HashMap<String, Vec<(String, Span)>>,
        color: &mut HashMap<String, u8>,
        stack: &mut Vec<String>,
        reported: &mut HashSet<String>,
    ) {
        color.insert(node.to_string(), 1);
        stack.push(node.to_string());

        if let Some(deps) = type_deps.get(node) {
            for (dep, span) in deps {
                let state = color.get(dep).copied().unwrap_or(0);
                if state == 1 {
                    if let Some(pos) = stack.iter().position(|n| n == dep) {
                        let mut chain: Vec<String> = stack[pos..].to_vec();
                        chain.push(dep.clone());
                        let key = chain.join(" -> ");
                        if reported.insert(key.clone()) {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "cyclic stack-allocated value type definition detected: {key}"
                                ),
                            );
                        }
                    }
                } else if state == 0 {
                    self.dfs_check_value_type_cycle(dep, type_deps, color, stack, reported);
                }
            }
        }

        stack.pop();
        color.insert(node.to_string(), 2);
    }

    // ------------------------------------------------------------------------
    // Top-Level Const Validation, Immutability & Loop Control (break/continue)
    // ------------------------------------------------------------------------

    fn check_consts_and_loop_control(&mut self) {
        let mut seen_consts: HashSet<String> = HashSet::new();
        for item in &self.program.items {
            let Item::Const(c) = item else { continue };
            if !seen_consts.insert(c.name.clone()) {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(c.span),
                    format!("duplicate top-level constant '{}'", c.name),
                );
            }
            if !matches!(c.ty, Type::Int | Type::Float | Type::Bool | Type::String) {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(c.span),
                    format!(
                        "const '{}' has unsupported type '{}'; constants must be Int, Float, Bool, or String",
                        c.name, c.ty
                    ),
                );
                continue;
            }
            match const_literal_type(&c.value) {
                Some(lit_ty) => {
                    if lit_ty != c.ty {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(c.value.span()),
                            format!(
                                "type mismatch for const '{}': annotated '{}' but literal has type '{}'",
                                c.name, c.ty, lit_ty
                            ),
                        );
                    }
                }
                None => {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(c.value.span()),
                        format!(
                            "const '{}' initializer must be a literal value (Int, Float, Bool, or String)",
                            c.name
                        ),
                    );
                }
            }
        }

        let fns: Vec<&'a FnDecl> = self
            .program
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .collect();
        for f in fns {
            self.current_file = self.fn_source_file(&f.name);
            let mut env = self.make_type_env(f);
            let mut root_scope: HashMap<String, LocalBinding> = HashMap::new();
            for p in &f.params {
                root_scope.insert(
                    p.name.clone(),
                    LocalBinding {
                        mutable: p.mode == ParamMode::InOut,
                        is_param: true,
                        param_mode: p.mode,
                        ty: Some(p.ty.clone()),
                    },
                );
            }
            let mut locals: Vec<HashMap<String, LocalBinding>> = vec![root_scope];
            self.check_loop_and_const_in_block(&f.body, 0, &mut locals, &mut env);
        }
        self.current_file = self.source_path.clone();
    }

    fn check_loop_and_const_in_block(
        &mut self,
        block: &Block,
        loop_depth: usize,
        locals: &mut Vec<HashMap<String, LocalBinding>>,
        env: &mut TypeEnv,
    ) {
        locals.push(HashMap::new());
        env.push_scope();
        for stmt in &block.stmts {
            self.check_loop_and_const_in_stmt(stmt, loop_depth, locals, env);
        }
        env.pop_scope();
        locals.pop();
    }

    fn check_loop_and_const_in_stmt(
        &mut self,
        stmt: &Stmt,
        loop_depth: usize,
        locals: &mut Vec<HashMap<String, LocalBinding>>,
        env: &mut TypeEnv,
    ) {
        match stmt {
            Stmt::Let {
                name,
                mutable,
                ty,
                value,
                ..
            } => {
                self.check_ref_calls_in_expr(value, locals, env);
                let resolved = ty.clone().or_else(|| env.infer_expr_type(value));
                if let Some(t) = &resolved {
                    env.insert(name.clone(), t.clone());
                }
                if let Some(top) = locals.last_mut() {
                    top.insert(
                        name.clone(),
                        LocalBinding {
                            mutable: *mutable,
                            is_param: false,
                            param_mode: ParamMode::Value,
                            ty: resolved,
                        },
                    );
                }
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                self.check_ref_calls_in_expr(target, locals, env);
                self.check_ref_calls_in_expr(value, locals, env);
                if let Some(root) = root_ident_name(target) {
                    let binding = locals.iter().rev().find_map(|s| s.get(root)).cloned();
                    match binding {
                        None => {
                            if self.const_types.contains_key(root) {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!("cannot assign to immutable constant '{root}'"),
                                );
                            }
                        }
                        Some(b) => match target {
                            Expr::Ident(_, _) => {
                                if matches!(&b.ty, Some(Type::Slice(_))) {
                                    let msg = if b.param_mode == ParamMode::In {
                                        format!("cannot mutate read-only 'in' slice parameter '{root}'")
                                    } else {
                                        format!(
                                            "cannot reassign slice parameter '{root}' directly; mutate elements with '{root}[i] = ...' instead"
                                        )
                                    };
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        msg,
                                    );
                                } else if !b.mutable {
                                    let msg = if b.param_mode == ParamMode::In {
                                        format!("cannot mutate read-only 'in' parameter '{root}'")
                                    } else if b.is_param {
                                        format!("cannot assign to immutable parameter '{root}'")
                                    } else {
                                        format!(
                                            "cannot assign to immutable binding '{root}'; declare it with 'let mut {root}'"
                                        )
                                    };
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        msg,
                                    );
                                }
                            }
                            Expr::FieldAccess { .. } | Expr::Index { .. } => {
                                let is_value_struct = matches!(
                                    &b.ty,
                                    Some(Type::Named(sname)) if self.structs.contains_key(sname)
                                );
                                let is_fixed_array = matches!(&b.ty, Some(Type::Array(_, _)));
                                let is_slice = matches!(&b.ty, Some(Type::Slice(_)));
                                if (is_value_struct || is_fixed_array || is_slice) && !b.mutable {
                                    let kind = if is_slice {
                                        "slice"
                                    } else if is_fixed_array {
                                        "array"
                                    } else {
                                        "struct"
                                    };
                                    let target_noun = if is_fixed_array || is_slice {
                                        "element"
                                    } else {
                                        "field"
                                    };
                                    let msg = if b.param_mode == ParamMode::In {
                                        format!(
                                            "cannot mutate {target_noun} of read-only 'in' {kind} parameter '{root}'"
                                        )
                                    } else if b.is_param {
                                        format!(
                                            "cannot mutate {target_noun} of immutable {kind} parameter '{root}'"
                                        )
                                    } else {
                                        format!(
                                            "cannot mutate {target_noun} of immutable {kind} binding '{root}'; declare it with 'let mut {root}'"
                                        )
                                    };
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        msg,
                                    );
                                }
                            }
                            _ => {}
                        },
                    }
                }
            }
            Stmt::Break { span } => {
                if loop_depth == 0 {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(*span),
                        "'break' is only valid inside a 'while' or 'for' loop",
                    );
                }
            }
            Stmt::Continue { span } => {
                if loop_depth == 0 {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(*span),
                        "'continue' is only valid inside a 'while' or 'for' loop",
                    );
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.check_ref_calls_in_expr(condition, locals, env);
                self.check_loop_and_const_in_block(body, loop_depth + 1, locals, env);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParallelFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.check_ref_calls_in_expr(start, locals, env);
                self.check_ref_calls_in_expr(end, locals, env);
                let is_wildcard = matches!(stmt, Stmt::ForRange { .. }) && var == "_";
                let mut scope = HashMap::new();
                if !is_wildcard {
                    scope.insert(
                        var.clone(),
                        LocalBinding {
                            mutable: false,
                            is_param: false,
                            param_mode: ParamMode::Value,
                            ty: Some(Type::Int),
                        },
                    );
                }
                locals.push(scope);
                env.push_scope();
                if !is_wildcard {
                    env.insert(var.clone(), Type::Int);
                }
                for s in &body.stmts {
                    self.check_loop_and_const_in_stmt(s, loop_depth + 1, locals, env);
                }
                env.pop_scope();
                locals.pop();
            }
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                ..
            } => {
                self.check_ref_calls_in_expr(target, locals, env);
                self.check_loop_and_const_in_block(then_branch, loop_depth, locals, env);
                self.check_loop_and_const_in_block(else_branch, loop_depth, locals, env);
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.check_ref_calls_in_expr(condition, locals, env);
                self.check_loop_and_const_in_block(then_branch, loop_depth, locals, env);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => {
                            self.check_loop_and_const_in_block(b, loop_depth, locals, env)
                        }
                        ElseBranch::If(nested) => {
                            self.check_loop_and_const_in_stmt(nested, loop_depth, locals, env)
                        }
                    }
                }
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.check_ref_calls_in_expr(scrutinee, locals, env);
                for arm in arms {
                    let mut scope = HashMap::new();
                    env.push_scope();
                    if let Some(binding) = &arm.binding {
                        let pty = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                            .and_then(|o| o.clone());
                        if let Some(t) = &pty {
                            env.insert(binding.clone(), t.clone());
                        }
                        scope.insert(
                            binding.clone(),
                            LocalBinding {
                                mutable: false,
                                is_param: false,
                                param_mode: ParamMode::Value,
                                ty: pty,
                            },
                        );
                    }
                    locals.push(scope);
                    for s in &arm.body.stmts {
                        self.check_loop_and_const_in_stmt(s, loop_depth, locals, env);
                    }
                    locals.pop();
                    env.pop_scope();
                }
            }
            Stmt::TryCatch {
                try_block,
                catch_binding,
                catch_block,
                ..
            } => {
                self.check_loop_and_const_in_block(try_block, loop_depth, locals, env);
                if let Some(cb) = catch_block {
                    let mut scope = HashMap::new();
                    env.push_scope();
                    if let Some(binding) = catch_binding {
                        env.insert(binding.clone(), Type::String);
                        scope.insert(
                            binding.clone(),
                            LocalBinding {
                                mutable: false,
                                is_param: false,
                                param_mode: ParamMode::Value,
                                ty: Some(Type::String),
                            },
                        );
                    }
                    locals.push(scope);
                    for s in &cb.stmts {
                        self.check_loop_and_const_in_stmt(s, loop_depth, locals, env);
                    }
                    locals.pop();
                    env.pop_scope();
                }
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } | Stmt::Mock { body, .. } => {
                self.check_loop_and_const_in_block(body, loop_depth, locals, env);
            }
            Stmt::Forall { params, body, .. } => {
                let mut scope = HashMap::new();
                env.push_scope();
                for p in params {
                    let resolved = env.resolve_type(&p.ty);
                    env.insert(p.name.clone(), resolved.clone());
                    scope.insert(
                        p.name.clone(),
                        LocalBinding {
                            mutable: false,
                            is_param: true,
                            param_mode: ParamMode::Value,
                            ty: Some(resolved),
                        },
                    );
                }
                locals.push(scope);
                for s in &body.stmts {
                    // `forall` is outlined into its own evaluator, so `break`/`continue` cannot target outer loops.
                    self.check_loop_and_const_in_stmt(s, 0, locals, env);
                }
                locals.pop();
                env.pop_scope();
            }
            Stmt::Return { value, .. } => {
                if let Some(e) = value {
                    self.check_ref_calls_in_expr(e, locals, env);
                }
            }
            Stmt::Fail { message, .. } => {
                if let Some(e) = message {
                    self.check_ref_calls_in_expr(e, locals, env);
                }
            }
            Stmt::Expr { expr, .. } => {
                self.check_ref_calls_in_expr(expr, locals, env);
                if let Expr::Call { callee, span, .. } = expr {
                    if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                        if field == "copy"
                            && matches!(env.infer_expr_type(object), Some(Type::FixedStr(_)))
                        {
                            if let Some(root) = root_ident_name(object) {
                                if let Some(b) =
                                    locals.iter().rev().find_map(|s| s.get(root)).cloned()
                                {
                                    if !b.mutable {
                                        let msg = if b.param_mode == ParamMode::In {
                                            format!(
                                                "cannot mutate read-only 'in' parameter '{root}' via '.copy()'"
                                            )
                                        } else if b.is_param {
                                            format!(
                                                "cannot mutate immutable parameter '{root}' via '.copy()'"
                                            )
                                        } else {
                                            format!(
                                                "cannot mutate immutable binding '{root}' via '.copy()'; declare it with 'let mut {root}'"
                                            )
                                        };
                                        self.push_error(
                                            AuditRule::TypeSafety,
                                            self.source_path.clone(),
                                            Some(*span),
                                            msg,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn check_ref_calls_in_expr(
        &mut self,
        expr: &Expr,
        locals: &[HashMap<String, LocalBinding>],
        env: &TypeEnv,
    ) {
        match expr {
            Expr::Call { callee, args, .. } => {
                if let Expr::Ident(callee_name, _) = callee.as_ref() {
                    if let Some(callee_decl) = self
                        .fn_decls
                        .get(callee_name)
                        .or_else(|| self.bridge_fn_decls.get(callee_name))
                        .copied()
                    {
                        let callee_disp = self.display_fn_name(callee_name);
                        let mut seen_in: Vec<PlacePath> = Vec::new();
                        let mut seen_inout: Vec<PlacePath> = Vec::new();

                        for (param, arg) in callee_decl.params.iter().zip(args.iter()) {
                            match param.mode {
                                ParamMode::Value => {}
                                ParamMode::In => {
                                    if let Some(path) =
                                        extract_place_path(arg, &self.const_int_values)
                                    {
                                        if locals
                                            .iter()
                                            .rev()
                                            .any(|s| s.contains_key(&path.root))
                                        {
                                            if let Some(prev) = seen_inout
                                                .iter()
                                                .find(|p| place_paths_overlap(p, &path))
                                            {
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(arg.span()),
                                                    format!(
                                                        "aliasing error in call to '{callee_disp}': '{}' overlaps '{}' and cannot be passed as both 'in' and 'inout' in the same call",
                                                        path.display(),
                                                        prev.display()
                                                    ),
                                                );
                                            }
                                            seen_in.push(path);
                                        }
                                    }
                                }
                                ParamMode::InOut => {
                                    let place_path =
                                        extract_place_path(arg, &self.const_int_values);
                                    let binding = place_path.as_ref().and_then(|path| {
                                        locals
                                            .iter()
                                            .rev()
                                            .find_map(|s| s.get(&path.root))
                                            .map(|b| (path.clone(), b.clone()))
                                    });
                                    match binding {
                                        None => {
                                            self.push_error(
                                                AuditRule::TypeSafety,
                                                self.source_path.clone(),
                                                Some(arg.span()),
                                                format!(
                                                    "'inout' parameter '{}' of '{callee_disp}' requires a mutable local binding or 'inout' parameter",
                                                    param.name
                                                ),
                                            );
                                        }
                                        Some((path, b)) => {
                                            let root = &path.root;
                                            if !b.mutable {
                                                let msg = if b.param_mode == ParamMode::In {
                                                    format!(
                                                        "cannot pass read-only 'in' parameter '{root}' to 'inout' parameter '{}' of '{callee_disp}'",
                                                        param.name
                                                    )
                                                } else if b.is_param {
                                                    format!(
                                                        "cannot pass immutable parameter '{root}' to 'inout' parameter '{}' of '{callee_disp}'",
                                                        param.name
                                                    )
                                                } else {
                                                    format!(
                                                        "cannot pass immutable binding '{root}' to 'inout' parameter '{}' of '{callee_disp}'; declare it with 'let mut {root}'",
                                                        param.name
                                                    )
                                                };
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(arg.span()),
                                                    msg,
                                                );
                                            }
                                            if let Some(prev) = seen_inout
                                                .iter()
                                                .find(|p| place_paths_overlap(p, &path))
                                            {
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(arg.span()),
                                                    format!(
                                                        "aliasing error in call to '{callee_disp}': '{}' overlaps '{}' and cannot be passed to multiple 'inout' parameters in the same call",
                                                        path.display(),
                                                        prev.display()
                                                    ),
                                                );
                                            } else if let Some(prev) = seen_in
                                                .iter()
                                                .find(|p| place_paths_overlap(p, &path))
                                            {
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(arg.span()),
                                                    format!(
                                                        "aliasing error in call to '{callee_disp}': '{}' overlaps '{}' and cannot be passed as both 'in' and 'inout' in the same call",
                                                        path.display(),
                                                        prev.display()
                                                    ),
                                                );
                                            }
                                            seen_inout.push(path);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                self.check_ref_calls_in_expr(callee, locals, env);
                for arg in args {
                    self.check_ref_calls_in_expr(arg, locals, env);
                }
            }
            Expr::FieldAccess { object, .. }
            | Expr::Unary {
                operand: object, ..
            }
            | Expr::Cast { expr: object, .. }
            | Expr::Alive { target: object, .. }
            | Expr::ArrayRepeat { value: object, .. }
            | Expr::StrFrom { value: object, .. } => {
                self.check_ref_calls_in_expr(object, locals, env);
            }
            Expr::Index { object, index, .. } => {
                self.check_ref_calls_in_expr(object, locals, env);
                self.check_ref_calls_in_expr(index, locals, env);
            }
            Expr::Binary { left, right, .. } => {
                self.check_ref_calls_in_expr(left, locals, env);
                self.check_ref_calls_in_expr(right, locals, env);
            }
            Expr::StructLit { fields, .. } => {
                for (_, val, _) in fields {
                    self.check_ref_calls_in_expr(val, locals, env);
                }
            }
            Expr::ArrayLit { elements, .. } => {
                for e in elements {
                    self.check_ref_calls_in_expr(e, locals, env);
                }
            }
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StringLit(_, _)
            | Expr::Ident(_, _)
            | Expr::Path { .. }
            | Expr::ListNew { .. } => {}
        }
    }

    // ------------------------------------------------------------------------
    // Non-Blocking Performance Warnings
    // ------------------------------------------------------------------------

    fn check_performance_warnings(&mut self) {
        let fns: Vec<&'a FnDecl> = self
            .program
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .collect();
        for f in fns {
            self.current_file = self.fn_source_file(&f.name);
            self.check_perf_warnings_in_block(&f.body, 0);
        }
        self.current_file = self.source_path.clone();
    }

    fn check_perf_warnings_in_block(&mut self, block: &Block, loop_depth: usize) {
        for stmt in &block.stmts {
            self.check_perf_warnings_in_stmt(stmt, loop_depth);
        }
    }

    fn check_perf_warnings_in_stmt(&mut self, stmt: &Stmt, loop_depth: usize) {
        match stmt {
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ParallelFor { body, .. } => {
                self.check_perf_warnings_in_block(body, loop_depth + 1);
            }
            Stmt::IfAlive {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_perf_warnings_in_block(then_branch, loop_depth);
                self.check_perf_warnings_in_block(else_branch, loop_depth);
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_perf_warnings_in_block(then_branch, loop_depth);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.check_perf_warnings_in_block(b, loop_depth),
                        ElseBranch::If(nested) => {
                            self.check_perf_warnings_in_stmt(nested, loop_depth);
                        }
                    }
                }
            }
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    self.check_perf_warnings_in_block(&arm.body, loop_depth);
                }
            }
            Stmt::TryCatch {
                policy,
                components,
                try_block,
                catch_block,
                span,
                ..
            } => {
                if *policy == TryPolicy::Rollback && loop_depth > 0 {
                    let comps_display = components.join(", ");
                    self.push_warning(
                        self.source_path.clone(),
                        Some(*span),
                        format!(
                            "'try rollback ({comps_display})' inside a loop snapshots component table(s) on every iteration; consider 'skip' or 'clamp' for large component tables"
                        ),
                    );
                }
                self.check_perf_warnings_in_block(try_block, loop_depth);
                if let Some(cb) = catch_block {
                    self.check_perf_warnings_in_block(cb, loop_depth);
                }
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } | Stmt::Mock { body, .. } => {
                self.check_perf_warnings_in_block(body, loop_depth);
            }
            Stmt::Forall { body, .. } => {
                self.check_perf_warnings_in_block(body, loop_depth + 1);
            }
            Stmt::Let { .. }
            | Stmt::Assign { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Return { .. }
            | Stmt::Fail { .. }
            | Stmt::Expr { .. } => {}
        }
    }

    // ------------------------------------------------------------------------
    // Pure, Race-Free `parallel_for` Audit Pass
    // ------------------------------------------------------------------------

    fn check_parallel_for_safety(&mut self) {
        let fns: Vec<&'a FnDecl> = self
            .program
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .collect();
        for f in fns {
            self.current_file = self.fn_source_file(&f.name);
            let mut env = self.make_type_env(f);
            let mut outer_scopes: Vec<HashSet<String>> = vec![f
                .params
                .iter()
                .map(|p| p.name.clone())
                .collect()];
            self.scan_parallel_for_block(&f.body, &mut outer_scopes, &mut env);
        }
        self.current_file = self.source_path.clone();
    }

    fn scan_parallel_for_block(
        &mut self,
        block: &Block,
        outer_scopes: &mut Vec<HashSet<String>>,
        env: &mut TypeEnv,
    ) {
        outer_scopes.push(HashSet::new());
        env.push_scope();
        for stmt in &block.stmts {
            self.scan_parallel_for_stmt(stmt, outer_scopes, env);
        }
        env.pop_scope();
        outer_scopes.pop();
    }

    fn scan_parallel_for_stmt(
        &mut self,
        stmt: &Stmt,
        outer_scopes: &mut Vec<HashSet<String>>,
        env: &mut TypeEnv,
    ) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                let resolved = ty
                    .as_ref()
                    .map(|t| env.resolve_type(t))
                    .or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
                if let Some(top) = outer_scopes.last_mut() {
                    top.insert(name.clone());
                }
            }
            Stmt::IfAlive {
                then_branch,
                else_branch,
                ..
            } => {
                self.scan_parallel_for_block(then_branch, outer_scopes, env);
                self.scan_parallel_for_block(else_branch, outer_scopes, env);
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.scan_parallel_for_block(then_branch, outer_scopes, env);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.scan_parallel_for_block(b, outer_scopes, env),
                        ElseBranch::If(nested) => {
                            self.scan_parallel_for_stmt(nested, outer_scopes, env);
                        }
                    }
                }
            }
            Stmt::While { body, .. } => {
                self.scan_parallel_for_block(body, outer_scopes, env);
            }
            Stmt::ForRange { var, body, .. } => {
                if var == "_" {
                    outer_scopes.push(HashSet::new());
                } else {
                    outer_scopes.push(HashSet::from([var.clone()]));
                }
                env.push_scope();
                if var != "_" {
                    env.insert(var.clone(), Type::Int);
                }
                for s in &body.stmts {
                    self.scan_parallel_for_stmt(s, outer_scopes, env);
                }
                env.pop_scope();
                outer_scopes.pop();
            }
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    let mut scope = HashSet::new();
                    env.push_scope();
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(pty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            env.insert(binding.clone(), pty.clone());
                        }
                        scope.insert(binding.clone());
                    }
                    outer_scopes.push(scope);
                    for s in &arm.body.stmts {
                        self.scan_parallel_for_stmt(s, outer_scopes, env);
                    }
                    outer_scopes.pop();
                    env.pop_scope();
                }
            }
            Stmt::TryCatch {
                try_block,
                catch_binding,
                catch_block,
                ..
            } => {
                self.scan_parallel_for_block(try_block, outer_scopes, env);
                if let Some(cb) = catch_block {
                    let mut scope = HashSet::new();
                    env.push_scope();
                    if let Some(binding) = catch_binding {
                        env.insert(binding.clone(), Type::String);
                        scope.insert(binding.clone());
                    }
                    outer_scopes.push(scope);
                    for s in &cb.stmts {
                        self.scan_parallel_for_stmt(s, outer_scopes, env);
                    }
                    outer_scopes.pop();
                    env.pop_scope();
                }
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } | Stmt::Mock { body, .. } => {
                self.scan_parallel_for_block(body, outer_scopes, env);
            }
            Stmt::Forall { params, body, .. } => {
                let mut sc = HashSet::new();
                env.push_scope();
                for p in params {
                    env.insert(p.name.clone(), env.resolve_type(&p.ty));
                    sc.insert(p.name.clone());
                }
                outer_scopes.push(sc);
                for s in &body.stmts {
                    self.scan_parallel_for_stmt(s, outer_scopes, env);
                }
                outer_scopes.pop();
                env.pop_scope();
            }
            Stmt::ParallelFor { var, body, .. } => {
                let mut outer_vars: HashSet<String> = HashSet::new();
                for sc in outer_scopes.iter() {
                    outer_vars.extend(sc.iter().cloned());
                }
                let mut inner_scopes: Vec<HashSet<String>> = vec![HashSet::from([var.clone()])];
                let mut written_bases: Vec<PlacePath> = Vec::new();

                env.push_scope();
                env.insert(var.clone(), Type::Int);
                for s in &body.stmts {
                    self.audit_par_stmt_purity_and_writes(
                        s,
                        var,
                        0,
                        &outer_vars,
                        &mut inner_scopes,
                        &mut written_bases,
                        env,
                    );
                }
                if !written_bases.is_empty() {
                    let mut read_inner_scopes: Vec<HashSet<String>> =
                        vec![HashSet::from([var.clone()])];
                    for s in &body.stmts {
                        self.audit_par_stmt_read_aliasing(
                            s,
                            var,
                            &outer_vars,
                            &mut read_inner_scopes,
                            &written_bases,
                            env,
                        );
                    }
                }
                env.pop_scope();
            }
            Stmt::Assign { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Return { .. }
            | Stmt::Fail { .. }
            | Stmt::Expr { .. } => {}
        }
    }

    fn is_outer_unshadowed(
        name: &str,
        outer_vars: &HashSet<String>,
        inner_scopes: &[HashSet<String>],
    ) -> bool {
        outer_vars.contains(name) && !inner_scopes.iter().any(|s| s.contains(name))
    }

    fn fn_has_parallel_unsafe_ops(
        &self,
        fn_name: &str,
        visiting: &mut HashSet<String>,
    ) -> Option<&'static str> {
        if !visiting.insert(fn_name.to_string()) {
            return None;
        }
        let Some(&decl) = self.fn_decls.get(fn_name) else {
            visiting.remove(fn_name);
            return None;
        };
        let mut env = self.make_type_env(decl);
        let res = self.block_has_parallel_unsafe_ops(&decl.body, &mut env, visiting);
        visiting.remove(fn_name);
        res
    }

    fn block_has_parallel_unsafe_ops(
        &self,
        block: &Block,
        env: &mut TypeEnv,
        visiting: &mut HashSet<String>,
    ) -> Option<&'static str> {
        env.push_scope();
        for stmt in &block.stmts {
            if let Some(reason) = self.stmt_has_parallel_unsafe_ops(stmt, env, visiting) {
                env.pop_scope();
                return Some(reason);
            }
        }
        env.pop_scope();
        None
    }

    fn stmt_has_parallel_unsafe_ops(
        &self,
        stmt: &Stmt,
        env: &mut TypeEnv,
        visiting: &mut HashSet<String>,
    ) -> Option<&'static str> {
        match stmt {
            Stmt::Brief { .. } => Some("'brief' arena block"),
            Stmt::Loan { .. } => Some("'loan' heap block"),
            Stmt::Mock { .. } => Some("'mock' bridge override block"),
            Stmt::Forall { .. } => Some("'forall' property test block"),
            Stmt::TryCatch { .. } => Some("'try' frame"),
            Stmt::Fail { .. } => Some("'fail' statement"),
            Stmt::ParallelFor { .. } => Some("nested 'parallel_for'"),
            Stmt::IfAlive { .. } => Some("'if alive' lease guard"),
            Stmt::Let {
                name, ty, value, ..
            } => {
                if let Some(r) = self.expr_has_parallel_unsafe_ops(value, env, visiting) {
                    return Some(r);
                }
                let resolved = ty
                    .as_ref()
                    .map(|t| env.resolve_type(t))
                    .or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
                None
            }
            Stmt::Assign { target, value, .. } => self
                .expr_has_parallel_unsafe_ops(target, env, visiting)
                .or_else(|| self.expr_has_parallel_unsafe_ops(value, env, visiting)),
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => self
                .expr_has_parallel_unsafe_ops(condition, env, visiting)
                .or_else(|| self.block_has_parallel_unsafe_ops(then_branch, env, visiting))
                .or_else(|| {
                    else_branch.as_ref().and_then(|eb| match eb {
                        ElseBranch::Block(b) => self.block_has_parallel_unsafe_ops(b, env, visiting),
                        ElseBranch::If(nested) => {
                            self.stmt_has_parallel_unsafe_ops(nested, env, visiting)
                        }
                    })
                }),
            Stmt::While {
                condition, body, ..
            } => self
                .expr_has_parallel_unsafe_ops(condition, env, visiting)
                .or_else(|| self.block_has_parallel_unsafe_ops(body, env, visiting)),
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                if let Some(r) = self
                    .expr_has_parallel_unsafe_ops(start, env, visiting)
                    .or_else(|| self.expr_has_parallel_unsafe_ops(end, env, visiting))
                {
                    return Some(r);
                }
                env.push_scope();
                env.insert(var.clone(), Type::Int);
                let res = self.block_has_parallel_unsafe_ops(body, env, visiting);
                env.pop_scope();
                res
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                if let Some(r) = self.expr_has_parallel_unsafe_ops(scrutinee, env, visiting) {
                    return Some(r);
                }
                for arm in arms {
                    env.push_scope();
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(pty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            env.insert(binding.clone(), pty.clone());
                        }
                    }
                    let res = self.block_has_parallel_unsafe_ops(&arm.body, env, visiting);
                    env.pop_scope();
                    if res.is_some() {
                        return res;
                    }
                }
                None
            }
            Stmt::Return { value, .. } => value
                .as_ref()
                .and_then(|e| self.expr_has_parallel_unsafe_ops(e, env, visiting)),
            Stmt::Expr { expr, .. } => self.expr_has_parallel_unsafe_ops(expr, env, visiting),
            Stmt::Break { .. } | Stmt::Continue { .. } => None,
        }
    }

    fn expr_has_parallel_unsafe_ops(
        &self,
        expr: &Expr,
        env: &TypeEnv,
        visiting: &mut HashSet<String>,
    ) -> Option<&'static str> {
        match expr {
            Expr::ListNew { .. } => Some("'List.new()' heap allocation"),
            Expr::Binary {
                left, op, right, ..
            } => {
                if *op == BinaryOp::Add
                    && (matches!(
                        env.infer_expr_type(left),
                        Some(Type::String | Type::FixedStr(_))
                    ) || matches!(
                        env.infer_expr_type(right),
                        Some(Type::String | Type::FixedStr(_))
                    ))
                {
                    return Some("temporary string concatenation");
                }
                self.expr_has_parallel_unsafe_ops(left, env, visiting)
                    .or_else(|| self.expr_has_parallel_unsafe_ops(right, env, visiting))
            }
            Expr::Call { callee, args, .. } => {
                for a in args {
                    if let Some(r) = self.expr_has_parallel_unsafe_ops(a, env, visiting) {
                        return Some(r);
                    }
                }
                match callee.as_ref() {
                    Expr::Ident(fn_name, _) => {
                        if matches!(
                            fn_name.as_str(),
                            "int_to_str" | "float_to_str" | "float_to_str_fixed"
                        ) {
                            return Some("temporary string formatting");
                        }
                        if fn_name == "assert" {
                            return Some("'assert' failure check");
                        }
                        if self.fn_decls.contains_key(fn_name) {
                            return self.fn_has_parallel_unsafe_ops(fn_name, visiting);
                        }
                        None
                    }
                    Expr::FieldAccess { object, field, .. } => {
                        if let Some(r) = self.expr_has_parallel_unsafe_ops(object, env, visiting) {
                            return Some(r);
                        }
                        match env.infer_expr_type(object) {
                            Some(Type::List(_))
                                if matches!(field.as_str(), "push" | "set" | "clear") =>
                            {
                                Some("heap 'List' mutation")
                            }
                            Some(Type::String | Type::FixedStr(_))
                                if matches!(field.as_str(), "slice" | "char_at") =>
                            {
                                Some("temporary string slicing")
                            }
                            _ => None,
                        }
                    }
                    other => self.expr_has_parallel_unsafe_ops(other, env, visiting),
                }
            }
            Expr::ArrayLit { elements, .. } => elements
                .iter()
                .find_map(|e| self.expr_has_parallel_unsafe_ops(e, env, visiting)),
            Expr::ArrayRepeat { value, .. }
            | Expr::StrFrom { value, .. }
            | Expr::Unary { operand: value, .. }
            | Expr::Cast { expr: value, .. }
            | Expr::Alive { target: value, .. }
            | Expr::FieldAccess { object: value, .. } => {
                self.expr_has_parallel_unsafe_ops(value, env, visiting)
            }
            Expr::Index { object, index, .. } => self
                .expr_has_parallel_unsafe_ops(object, env, visiting)
                .or_else(|| self.expr_has_parallel_unsafe_ops(index, env, visiting)),
            Expr::StructLit { fields, .. } => fields
                .iter()
                .find_map(|(_, e, _)| self.expr_has_parallel_unsafe_ops(e, env, visiting)),
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn audit_par_stmt_purity_and_writes(
        &mut self,
        stmt: &Stmt,
        loop_var: &str,
        inner_seq_loop_depth: usize,
        outer_vars: &HashSet<String>,
        inner_scopes: &mut Vec<HashSet<String>>,
        written_bases: &mut Vec<PlacePath>,
        env: &mut TypeEnv,
    ) {
        match stmt {
            Stmt::ParallelFor { span, .. } => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "nested 'parallel_for' is not allowed inside another 'parallel_for'",
                );
            }
            Stmt::Return { span, .. } => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "'return' is not allowed inside a 'parallel_for' body",
                );
            }
            Stmt::Break { span } => {
                if inner_seq_loop_depth == 0 {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(*span),
                        "'break' is not allowed inside a 'parallel_for' body",
                    );
                }
            }
            Stmt::Continue { span } => {
                if inner_seq_loop_depth == 0 {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(*span),
                        "'continue' is not allowed inside a 'parallel_for' body",
                    );
                }
            }
            Stmt::Brief { span, .. } => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "'brief' arena blocks are not allowed inside 'parallel_for'",
                );
            }
            Stmt::Loan { span, .. } => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "'loan' heap blocks are not allowed inside 'parallel_for'",
                );
            }
            Stmt::Mock { span, .. } => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "'mock' bridge override blocks are not allowed inside 'parallel_for'",
                );
            }
            Stmt::Forall { span, .. } => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "'forall' property test blocks are not allowed inside 'parallel_for'",
                );
            }
            Stmt::TryCatch { span, .. } => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "'try' blocks are not allowed inside 'parallel_for'",
                );
            }
            Stmt::Fail { span, .. } => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "'fail' is not allowed inside 'parallel_for'",
                );
            }
            Stmt::IfAlive { span, .. } => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "'if alive(...)' lease guards are not allowed inside 'parallel_for' (worker body must be pure r [] w [])",
                );
            }
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.audit_par_expr_purity(
                    value,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                let resolved = ty
                    .as_ref()
                    .map(|t| env.resolve_type(t))
                    .or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
                if let Some(top) = inner_scopes.last_mut() {
                    top.insert(name.clone());
                }
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                self.audit_par_expr_purity(
                    value,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                if let Some(root) = root_ident_name(target) {
                    if self.components.contains(root) {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(*span),
                            format!(
                                "component write to '{root}' is not allowed inside 'parallel_for' (worker body must be pure r [] w [])"
                            ),
                        );
                    } else if Self::is_outer_unshadowed(root, outer_vars, inner_scopes) {
                        match extract_parallel_indexed_base(
                            target,
                            loop_var,
                            &self.const_int_values,
                        ) {
                            Ok(base_path) => {
                                written_bases.push(base_path);
                            }
                            Err(msg) => {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    msg,
                                );
                            }
                        }
                    }
                }
                self.audit_par_target_subexprs(
                    target,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.audit_par_expr_purity(
                    condition,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                inner_scopes.push(HashSet::new());
                env.push_scope();
                for s in &then_branch.stmts {
                    self.audit_par_stmt_purity_and_writes(
                        s,
                        loop_var,
                        inner_seq_loop_depth,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
                env.pop_scope();
                inner_scopes.pop();
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => {
                            inner_scopes.push(HashSet::new());
                            env.push_scope();
                            for s in &b.stmts {
                                self.audit_par_stmt_purity_and_writes(
                                    s,
                                    loop_var,
                                    inner_seq_loop_depth,
                                    outer_vars,
                                    inner_scopes,
                                    written_bases,
                                    env,
                                );
                            }
                            env.pop_scope();
                            inner_scopes.pop();
                        }
                        ElseBranch::If(nested) => {
                            self.audit_par_stmt_purity_and_writes(
                                nested,
                                loop_var,
                                inner_seq_loop_depth,
                                outer_vars,
                                inner_scopes,
                                written_bases,
                                env,
                            );
                        }
                    }
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.audit_par_expr_purity(
                    condition,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                inner_scopes.push(HashSet::new());
                env.push_scope();
                for s in &body.stmts {
                    self.audit_par_stmt_purity_and_writes(
                        s,
                        loop_var,
                        inner_seq_loop_depth + 1,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
                env.pop_scope();
                inner_scopes.pop();
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.audit_par_expr_purity(
                    start,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                self.audit_par_expr_purity(
                    end,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                inner_scopes.push(HashSet::from([var.clone()]));
                env.push_scope();
                env.insert(var.clone(), Type::Int);
                for s in &body.stmts {
                    self.audit_par_stmt_purity_and_writes(
                        s,
                        loop_var,
                        inner_seq_loop_depth + 1,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
                env.pop_scope();
                inner_scopes.pop();
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.audit_par_expr_purity(
                    scrutinee,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                for arm in arms {
                    let mut scope = HashSet::new();
                    env.push_scope();
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(pty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            env.insert(binding.clone(), pty.clone());
                        }
                        scope.insert(binding.clone());
                    }
                    inner_scopes.push(scope);
                    for s in &arm.body.stmts {
                        self.audit_par_stmt_purity_and_writes(
                            s,
                            loop_var,
                            inner_seq_loop_depth,
                            outer_vars,
                            inner_scopes,
                            written_bases,
                            env,
                        );
                    }
                    inner_scopes.pop();
                    env.pop_scope();
                }
            }
            Stmt::Expr { expr, .. } => {
                self.audit_par_expr_purity(
                    expr,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
        }
    }

    fn audit_par_target_subexprs(
        &mut self,
        target: &Expr,
        loop_var: &str,
        outer_vars: &HashSet<String>,
        inner_scopes: &[HashSet<String>],
        written_bases: &mut Vec<PlacePath>,
        env: &TypeEnv,
    ) {
        match target {
            Expr::FieldAccess { object, .. } => {
                self.audit_par_target_subexprs(
                    object,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            Expr::Index { object, index, .. } => {
                self.audit_par_target_subexprs(
                    object,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                self.audit_par_expr_purity(
                    index,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            _ => {}
        }
    }

    fn audit_par_expr_purity(
        &mut self,
        expr: &Expr,
        loop_var: &str,
        outer_vars: &HashSet<String>,
        inner_scopes: &[HashSet<String>],
        written_bases: &mut Vec<PlacePath>,
        env: &TypeEnv,
    ) {
        match expr {
            Expr::ListNew { span, .. } => {
                self.push_error(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "heap 'List.new()' allocation is not allowed inside 'parallel_for'",
                );
            }
            Expr::FieldAccess { object, span, .. } => {
                if let Some((comp, _)) = self.resolve_expr_component(expr, env) {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(*span),
                        format!(
                            "component access '{comp}' is not allowed inside 'parallel_for' (worker body must be pure r [] w [])"
                        ),
                    );
                }
                self.audit_par_expr_purity(
                    object,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            Expr::Binary {
                left,
                op,
                right,
                span,
            } => {
                if *op == BinaryOp::Add
                    && (matches!(
                        env.infer_expr_type(left),
                        Some(Type::String | Type::FixedStr(_))
                    ) || matches!(
                        env.infer_expr_type(right),
                        Some(Type::String | Type::FixedStr(_))
                    ))
                {
                    self.push_error(
                        AuditRule::TypeSafety,
                        self.source_path.clone(),
                        Some(*span),
                        "temporary string concatenation '+' is not allowed inside 'parallel_for'",
                    );
                }
                self.audit_par_expr_purity(
                    left,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                self.audit_par_expr_purity(
                    right,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            Expr::Call { callee, args, span } => {
                for a in args {
                    self.audit_par_expr_purity(
                        a,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
                match callee.as_ref() {
                    Expr::Ident(fn_name, _) => {
                        if fn_name == "assert" {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                "'assert(...)' is not allowed inside 'parallel_for'",
                            );
                            return;
                        }
                        if matches!(
                            fn_name.as_str(),
                            "int_to_str" | "float_to_str" | "float_to_str_fixed"
                        ) {
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "temporary string formatter '{fn_name}(...)' is not allowed inside 'parallel_for'"
                                ),
                            );
                            return;
                        }
                        let reads_non_empty = self
                            .effective_reads
                            .get(fn_name)
                            .is_some_and(|s| !s.is_empty());
                        let writes_non_empty = self
                            .effective_writes
                            .get(fn_name)
                            .is_some_and(|s| !s.is_empty());
                        if reads_non_empty || writes_non_empty || self.extern_decls.contains(fn_name)
                        {
                            let disp = self.display_fn_name(fn_name);
                            self.push_error(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "impure call to '{disp}' is not allowed inside 'parallel_for' (worker body must be pure r [] w [])"
                                ),
                            );
                        } else if let Some(&decl) = self.fn_decls.get(fn_name) {
                            let mut visiting = HashSet::new();
                            if let Some(reason) =
                                self.fn_has_parallel_unsafe_ops(fn_name, &mut visiting)
                            {
                                let disp = self.display_fn_name(fn_name);
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "call to '{disp}' is not allowed inside 'parallel_for' because it uses {reason}"
                                    ),
                                );
                            }
                            for (param, arg) in decl.params.iter().zip(args.iter()) {
                                if param.mode == ParamMode::InOut {
                                    if let Some(root) = root_ident_name(arg) {
                                        if Self::is_outer_unshadowed(root, outer_vars, inner_scopes)
                                        {
                                            match extract_parallel_indexed_base(
                                                arg,
                                                loop_var,
                                                &self.const_int_values,
                                            ) {
                                                Ok(base_path) => written_bases.push(base_path),
                                                Err(msg) => {
                                                    self.push_error(
                                                        AuditRule::TypeSafety,
                                                        self.source_path.clone(),
                                                        Some(arg.span()),
                                                        msg,
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Expr::FieldAccess { object, field, .. } => {
                        if let Expr::Ident(name, _) = object.as_ref() {
                            if self.components.contains(name) {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "component call '{name}.{field}(...)' is not allowed inside 'parallel_for'"
                                    ),
                                );
                                return;
                            }
                        }
                        self.audit_par_expr_purity(
                            object,
                            loop_var,
                            outer_vars,
                            inner_scopes,
                            written_bases,
                            env,
                        );
                        match env.infer_expr_type(object) {
                            Some(Type::List(_))
                                if matches!(field.as_str(), "push" | "set" | "clear") =>
                            {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "heap 'List' mutation '.{field}()' is not allowed inside 'parallel_for'"
                                    ),
                                );
                            }
                            Some(Type::String | Type::FixedStr(_))
                                if matches!(field.as_str(), "slice" | "char_at") =>
                            {
                                self.push_error(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    format!(
                                        "temporary string method '.{field}()' is not allowed inside 'parallel_for'"
                                    ),
                                );
                            }
                            Some(Type::FixedStr(_)) if field == "copy" => {
                                if let Some(root) = root_ident_name(object) {
                                    if Self::is_outer_unshadowed(root, outer_vars, inner_scopes) {
                                        match extract_parallel_indexed_base(
                                            object,
                                            loop_var,
                                            &self.const_int_values,
                                        ) {
                                            Ok(base_path) => written_bases.push(base_path),
                                            Err(msg) => {
                                                self.push_error(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(*span),
                                                    msg,
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    other => {
                        self.audit_par_expr_purity(
                            other,
                            loop_var,
                            outer_vars,
                            inner_scopes,
                            written_bases,
                            env,
                        );
                    }
                }
            }
            Expr::ArrayLit { elements, .. } => {
                for e in elements {
                    self.audit_par_expr_purity(
                        e,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
            }
            Expr::ArrayRepeat { value, .. }
            | Expr::StrFrom { value, .. }
            | Expr::Unary { operand: value, .. }
            | Expr::Cast { expr: value, .. }
            | Expr::Alive { target: value, .. } => {
                self.audit_par_expr_purity(
                    value,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            Expr::Index { object, index, .. } => {
                self.audit_par_expr_purity(
                    object,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                self.audit_par_expr_purity(
                    index,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            Expr::StructLit { fields, .. } => {
                for (_, e, _) in fields {
                    self.audit_par_expr_purity(
                        e,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn audit_par_stmt_read_aliasing(
        &mut self,
        stmt: &Stmt,
        loop_var: &str,
        outer_vars: &HashSet<String>,
        inner_scopes: &mut Vec<HashSet<String>>,
        written_bases: &[PlacePath],
        env: &mut TypeEnv,
    ) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.audit_par_expr_read_aliasing(
                    value,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                let resolved = ty
                    .as_ref()
                    .map(|t| env.resolve_type(t))
                    .or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
                if let Some(top) = inner_scopes.last_mut() {
                    top.insert(name.clone());
                }
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                self.audit_par_expr_read_aliasing(
                    value,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                if *op != AssignOp::Assign {
                    self.audit_par_expr_read_aliasing(
                        target,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                } else {
                    self.audit_par_target_index_reads(
                        target,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.audit_par_expr_read_aliasing(
                    condition,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                inner_scopes.push(HashSet::new());
                env.push_scope();
                for s in &then_branch.stmts {
                    self.audit_par_stmt_read_aliasing(
                        s,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
                env.pop_scope();
                inner_scopes.pop();
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => {
                            inner_scopes.push(HashSet::new());
                            env.push_scope();
                            for s in &b.stmts {
                                self.audit_par_stmt_read_aliasing(
                                    s,
                                    loop_var,
                                    outer_vars,
                                    inner_scopes,
                                    written_bases,
                                    env,
                                );
                            }
                            env.pop_scope();
                            inner_scopes.pop();
                        }
                        ElseBranch::If(nested) => {
                            self.audit_par_stmt_read_aliasing(
                                nested,
                                loop_var,
                                outer_vars,
                                inner_scopes,
                                written_bases,
                                env,
                            );
                        }
                    }
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.audit_par_expr_read_aliasing(
                    condition,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                inner_scopes.push(HashSet::new());
                env.push_scope();
                for s in &body.stmts {
                    self.audit_par_stmt_read_aliasing(
                        s,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
                env.pop_scope();
                inner_scopes.pop();
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.audit_par_expr_read_aliasing(
                    start,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                self.audit_par_expr_read_aliasing(
                    end,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                inner_scopes.push(HashSet::from([var.clone()]));
                env.push_scope();
                env.insert(var.clone(), Type::Int);
                for s in &body.stmts {
                    self.audit_par_stmt_read_aliasing(
                        s,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
                env.pop_scope();
                inner_scopes.pop();
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.audit_par_expr_read_aliasing(
                    scrutinee,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                for arm in arms {
                    let mut scope = HashSet::new();
                    env.push_scope();
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(pty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            env.insert(binding.clone(), pty.clone());
                        }
                        scope.insert(binding.clone());
                    }
                    inner_scopes.push(scope);
                    for s in &arm.body.stmts {
                        self.audit_par_stmt_read_aliasing(
                            s,
                            loop_var,
                            outer_vars,
                            inner_scopes,
                            written_bases,
                            env,
                        );
                    }
                    inner_scopes.pop();
                    env.pop_scope();
                }
            }
            Stmt::Expr { expr, .. } => {
                self.audit_par_expr_read_aliasing(
                    expr,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            _ => {}
        }
    }

    fn audit_par_target_index_reads(
        &mut self,
        target: &Expr,
        loop_var: &str,
        outer_vars: &HashSet<String>,
        inner_scopes: &[HashSet<String>],
        written_bases: &[PlacePath],
        env: &TypeEnv,
    ) {
        match target {
            Expr::FieldAccess { object, .. } => {
                self.audit_par_target_index_reads(
                    object,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            Expr::Index { object, index, .. } => {
                self.audit_par_target_index_reads(
                    object,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                self.audit_par_expr_read_aliasing(
                    index,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            _ => {}
        }
    }

    fn audit_par_expr_read_aliasing(
        &mut self,
        expr: &Expr,
        loop_var: &str,
        outer_vars: &HashSet<String>,
        inner_scopes: &[HashSet<String>],
        written_bases: &[PlacePath],
        env: &TypeEnv,
    ) {
        // `.len()` on an array/slice reads only immutable length metadata, never elements.
        if let Expr::Call { callee, args, .. } = expr {
            if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                if field == "len"
                    && args.is_empty()
                    && matches!(
                        env.infer_expr_type(object),
                        Some(Type::Array(_, _) | Type::Slice(_))
                    )
                {
                    return;
                }
            }
        }

        if let Some(path) = extract_place_path(expr, &self.const_int_values) {
            if Self::is_outer_unshadowed(&path.root, outer_vars, inner_scopes) {
                if let Some(wb) = written_bases.iter().find(|wb| place_paths_overlap(&path, wb)) {
                    // Safe only when indexed at the exact loop variable `loop_var`.
                    let is_safe_same_idx =
                        extract_parallel_indexed_base(expr, loop_var, &self.const_int_values)
                            .is_ok_and(|read_base| place_paths_overlap(&read_base, wb));
                    if !is_safe_same_idx {
                        self.push_error(
                            AuditRule::TypeSafety,
                            self.source_path.clone(),
                            Some(expr.span()),
                            format!(
                                "data race in 'parallel_for': '{}' overlaps written array/slice '{}' and cannot be read at a non-'{}' index or passed whole",
                                path.display(),
                                wb.display(),
                                loop_var
                            ),
                        );
                    }
                    self.audit_par_target_index_reads(
                        expr,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                    return;
                }
            }
            self.audit_par_target_index_reads(
                expr,
                loop_var,
                outer_vars,
                inner_scopes,
                written_bases,
                env,
            );
            return;
        }

        match expr {
            Expr::Call { callee, args, .. } => {
                if let Expr::FieldAccess { object, .. } = callee.as_ref() {
                    self.audit_par_expr_read_aliasing(
                        object,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
                for a in args {
                    self.audit_par_expr_read_aliasing(
                        a,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
            }
            Expr::ArrayLit { elements, .. } => {
                for e in elements {
                    self.audit_par_expr_read_aliasing(
                        e,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
            }
            Expr::ArrayRepeat { value, .. }
            | Expr::StrFrom { value, .. }
            | Expr::Unary { operand: value, .. }
            | Expr::Cast { expr: value, .. }
            | Expr::Alive { target: value, .. }
            | Expr::FieldAccess { object: value, .. } => {
                self.audit_par_expr_read_aliasing(
                    value,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            Expr::Binary { left, right, .. } => {
                self.audit_par_expr_read_aliasing(
                    left,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                self.audit_par_expr_read_aliasing(
                    right,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            Expr::Index { object, index, .. } => {
                self.audit_par_expr_read_aliasing(
                    object,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
                self.audit_par_expr_read_aliasing(
                    index,
                    loop_var,
                    outer_vars,
                    inner_scopes,
                    written_bases,
                    env,
                );
            }
            Expr::StructLit { fields, .. } => {
                for (_, e, _) in fields {
                    self.audit_par_expr_read_aliasing(
                        e,
                        loop_var,
                        outer_vars,
                        inner_scopes,
                        written_bases,
                        env,
                    );
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------------
    // Swappable Test Bridges `mock (bridge_fn => stub_fn, ...) { ... }`
    // ------------------------------------------------------------------------

    fn check_mock_blocks(&mut self) {
        let fns: Vec<&FnDecl> = self
            .program
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .collect();

        for f in fns {
            let fn_file = self.fn_source_file(&f.name);
            let env = self.make_type_env(f);
            self.check_mock_in_block(&f.body, &fn_file, &env);
        }
    }

    fn check_mock_in_block(&mut self, block: &Block, fn_file: &str, env: &TypeEnv) {
        for stmt in &block.stmts {
            self.check_mock_in_stmt(stmt, fn_file, env);
        }
    }

    fn check_mock_in_stmt(&mut self, stmt: &Stmt, fn_file: &str, env: &TypeEnv) {
        match stmt {
            Stmt::Mock {
                bindings,
                body,
                span,
            } => {
                if !self.test_mode {
                    self.push_error_with_help(
                        AuditRule::OsBridge,
                        fn_file.to_string(),
                        Some(*span),
                        "'mock (...)' bridge overrides are only allowed in test builds (run with 'awarec test' or pass '--test')",
                        format!(
                            "re-run with 'awarec test {fn_file}' or pass '--test' when building test code"
                        ),
                    );
                }
                if self.is_approved_bridge_file {
                    self.push_error(
                        AuditRule::OsBridge,
                        fn_file.to_string(),
                        Some(*span),
                        "'mock (...)' bridge overrides are forbidden inside /os_bridge/ files",
                    );
                }

                let mut seen_bridges: HashSet<&str> = HashSet::new();
                for b in bindings {
                    if !seen_bridges.insert(b.bridge_fn.as_str()) {
                        self.push_error(
                            AuditRule::TypeSafety,
                            fn_file.to_string(),
                            Some(b.bridge_span),
                            format!(
                                "duplicate bridge target '{}' in the same 'mock (...)' block",
                                b.bridge_fn
                            ),
                        );
                        continue;
                    }

                    let bridge_decl = if self.bridge_exports.contains_key(&b.bridge_fn) {
                        self.bridge_fn_decls.get(&b.bridge_fn).copied()
                    } else {
                        None
                    };
                    if bridge_decl.is_none() {
                        if self.fn_decls.contains_key(&b.bridge_fn) {
                            self.push_error(
                                AuditRule::OsBridge,
                                fn_file.to_string(),
                                Some(b.bridge_span),
                                format!(
                                    "cannot mock core function '{}': 'mock' may only override bridge.lock-approved /os_bridge/ functions",
                                    self.display_fn_name(&b.bridge_fn)
                                ),
                            );
                        } else {
                            self.push_error_with_help(
                                AuditRule::OsBridge,
                                fn_file.to_string(),
                                Some(b.bridge_span),
                                format!(
                                    "cannot mock '{}': function is not an approved /os_bridge/ export listed in bridge.lock",
                                    b.bridge_fn
                                ),
                                "check the bridge function name, import its 'os_bridge/*.aware' file, or run 'awarec lock' if you added a new bridge export",
                            );
                        }
                    }

                    let stub_disp = self.display_fn_name(&b.stub_fn);
                    let stub_decl = self.fn_decls.get(&b.stub_fn).copied();
                    if stub_decl.is_none() {
                        if self.extern_decls.contains(&b.stub_fn) {
                            self.push_error(
                                AuditRule::OsBridge,
                                fn_file.to_string(),
                                Some(b.stub_span),
                                format!(
                                    "mock stub '{stub_disp}' cannot be a raw extern function"
                                ),
                            );
                        } else if self.bridge_exports.contains_key(&b.stub_fn) {
                            self.push_error(
                                AuditRule::TypeSafety,
                                fn_file.to_string(),
                                Some(b.stub_span),
                                format!(
                                    "mock stub '{stub_disp}' must be a local or imported Aware function, not an /os_bridge/ function"
                                ),
                            );
                        } else {
                            self.push_error(
                                AuditRule::TypeSafety,
                                fn_file.to_string(),
                                Some(b.stub_span),
                                format!("mock stub '{stub_disp}' is not a declared function"),
                            );
                        }
                    }

                    if let (Some(b_decl), Some(s_decl)) = (bridge_decl, stub_decl) {
                        let sig_help = format!(
                            "expected: {}\nfound:    {}",
                            format_fn_sig(&b.bridge_fn, b_decl, env),
                            format_fn_sig(&stub_disp, s_decl, env)
                        );
                        if b_decl.params.len() != s_decl.params.len() {
                            self.push_error_with_help(
                                AuditRule::TypeSafety,
                                fn_file.to_string(),
                                Some(b.span),
                                format!(
                                    "mock signature mismatch for '{} => {stub_disp}': bridge expects {} parameter(s), stub has {}",
                                    b.bridge_fn,
                                    b_decl.params.len(),
                                    s_decl.params.len()
                                ),
                                sig_help.clone(),
                            );
                        } else {
                            for (idx, (bp, sp)) in
                                b_decl.params.iter().zip(s_decl.params.iter()).enumerate()
                            {
                                if bp.mode != sp.mode {
                                    self.push_error_with_help(
                                        AuditRule::TypeSafety,
                                        fn_file.to_string(),
                                        Some(b.span),
                                        format!(
                                            "mock signature mismatch for '{} => {stub_disp}': parameter {} ('{}') expects '{}' passing mode, stub uses '{}'",
                                            b.bridge_fn,
                                            idx + 1,
                                            bp.name,
                                            bp.mode,
                                            sp.mode
                                        ),
                                        sig_help.clone(),
                                    );
                                }
                                if !env.types_eq(&bp.ty, &sp.ty) {
                                    self.push_error_with_help(
                                        AuditRule::TypeSafety,
                                        fn_file.to_string(),
                                        Some(b.span),
                                        format!(
                                            "mock signature mismatch for '{} => {stub_disp}': parameter {} ('{}') expects type '{}', stub has '{}'",
                                            b.bridge_fn,
                                            idx + 1,
                                            bp.name,
                                            env.resolve_type(&bp.ty),
                                            env.resolve_type(&sp.ty)
                                        ),
                                        sig_help.clone(),
                                    );
                                }
                            }
                        }

                        if !env.types_eq(&b_decl.return_type, &s_decl.return_type) {
                            self.push_error_with_help(
                                AuditRule::TypeSafety,
                                fn_file.to_string(),
                                Some(b.span),
                                format!(
                                    "mock signature mismatch for '{} => {stub_disp}': bridge returns '{}', stub returns '{}'",
                                    b.bridge_fn,
                                    env.resolve_type(&b_decl.return_type),
                                    env.resolve_type(&s_decl.return_type)
                                ),
                                sig_help,
                            );
                        }
                    }
                }

                self.check_mock_in_block(body, fn_file, env);
            }
            Stmt::IfAlive {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_mock_in_block(then_branch, fn_file, env);
                self.check_mock_in_block(else_branch, fn_file, env);
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_mock_in_block(then_branch, fn_file, env);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.check_mock_in_block(b, fn_file, env),
                        ElseBranch::If(nested) => self.check_mock_in_stmt(nested, fn_file, env),
                    }
                }
            }
            Stmt::While { body, .. }
            | Stmt::ForRange { body, .. }
            | Stmt::ParallelFor { body, .. }
            | Stmt::Brief { body, .. }
            | Stmt::Loan { body, .. }
            | Stmt::Forall { body, .. } => {
                self.check_mock_in_block(body, fn_file, env);
            }
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    self.check_mock_in_block(&arm.body, fn_file, env);
                }
            }
            Stmt::TryCatch {
                try_block,
                catch_block,
                ..
            } => {
                self.check_mock_in_block(try_block, fn_file, env);
                if let Some(cb) = catch_block {
                    self.check_mock_in_block(cb, fn_file, env);
                }
            }
            Stmt::Let { .. }
            | Stmt::Assign { .. }
            | Stmt::Return { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Fail { .. }
            | Stmt::Expr { .. } => {}
        }
    }

    // ------------------------------------------------------------------------
    // Property-Based Testing `forall (x: Int, ...) [runs = N] [seed = S] { ... }`
    // ------------------------------------------------------------------------

    fn check_forall_blocks(&mut self) {
        let fns: Vec<&FnDecl> = self
            .program
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .collect();

        for f in fns {
            let fn_file = self.fn_source_file(&f.name);
            let mut env = self.make_type_env(f);
            self.check_forall_in_block(&f.body, &fn_file, &mut env, false);
        }
    }

    fn check_forall_in_block(
        &mut self,
        block: &Block,
        fn_file: &str,
        env: &mut TypeEnv,
        inside_forall: bool,
    ) {
        env.push_scope();
        for stmt in &block.stmts {
            self.check_forall_in_stmt(stmt, fn_file, env, inside_forall);
        }
        env.pop_scope();
    }

    fn check_forall_in_stmt(
        &mut self,
        stmt: &Stmt,
        fn_file: &str,
        env: &mut TypeEnv,
        inside_forall: bool,
    ) {
        match stmt {
            Stmt::Forall {
                params,
                runs,
                body,
                span,
                ..
            } => {
                if !self.test_mode {
                    self.push_error_with_help(
                        AuditRule::OsBridge,
                        fn_file.to_string(),
                        Some(*span),
                        "'forall (...)' property tests are only allowed in test builds (run with 'awarec test' or pass '--test')",
                        format!(
                            "re-run with 'awarec test {fn_file}' or pass '--test' when building test code"
                        ),
                    );
                }
                if self.is_approved_bridge_file {
                    self.push_error(
                        AuditRule::OsBridge,
                        fn_file.to_string(),
                        Some(*span),
                        "'forall (...)' property tests are forbidden inside /os_bridge/ files",
                    );
                }
                if let Some(0) = runs {
                    self.push_error(
                        AuditRule::TypeSafety,
                        fn_file.to_string(),
                        Some(*span),
                        "forall 'runs' must be a positive integer (>= 1)",
                    );
                }

                let mut seen_names: HashSet<&str> = HashSet::new();
                env.push_scope();
                for p in params {
                    if !seen_names.insert(p.name.as_str()) {
                        self.push_error(
                            AuditRule::TypeSafety,
                            fn_file.to_string(),
                            Some(p.span),
                            format!("duplicate parameter '{}' in 'forall (...)'", p.name),
                        );
                        continue;
                    }
                    let resolved = env.resolve_type(&p.ty);
                    if !matches!(
                        resolved,
                        Type::Int | Type::Float | Type::Bool | Type::String
                    ) {
                        self.push_error(
                            AuditRule::TypeSafety,
                            fn_file.to_string(),
                            Some(p.span),
                            format!(
                                "unsupported generated parameter type '{resolved}' for '{}' in 'forall (...)' (supported types: Int, Float, Bool, String)",
                                p.name
                            ),
                        );
                    }
                    env.insert(p.name.clone(), resolved);
                }
                for s in &body.stmts {
                    self.check_forall_in_stmt(s, fn_file, env, true);
                }
                env.pop_scope();
            }
            Stmt::Return { value, span } => {
                if inside_forall {
                    match value {
                        None => {
                            self.push_error(
                                AuditRule::TypeSafety,
                                fn_file.to_string(),
                                Some(*span),
                                "'return' inside 'forall (...)' must return a 'Bool' value (use 'return true;' or 'return false;')",
                            );
                        }
                        Some(expr) => {
                            if let Some(t) = env.infer_expr_type(expr) {
                                if t != Type::Bool {
                                    self.push_error(
                                        AuditRule::TypeSafety,
                                        fn_file.to_string(),
                                        Some(*span),
                                        format!(
                                            "type mismatch in 'forall' return: expected 'Bool', found '{t}'"
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            Stmt::Let {
                name, ty, value, ..
            } => {
                let resolved = ty
                    .as_ref()
                    .map(|t| env.resolve_type(t))
                    .or_else(|| env.infer_expr_type(value));
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
            }
            Stmt::IfAlive {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_forall_in_block(then_branch, fn_file, env, inside_forall);
                self.check_forall_in_block(else_branch, fn_file, env, inside_forall);
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.check_forall_in_block(then_branch, fn_file, env, inside_forall);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => {
                            self.check_forall_in_block(b, fn_file, env, inside_forall);
                        }
                        ElseBranch::If(nested) => {
                            self.check_forall_in_stmt(nested, fn_file, env, inside_forall);
                        }
                    }
                }
            }
            Stmt::While { body, .. }
            | Stmt::Brief { body, .. }
            | Stmt::Loan { body, .. }
            | Stmt::Mock { body, .. } => {
                self.check_forall_in_block(body, fn_file, env, inside_forall);
            }
            Stmt::ForRange { var, body, .. } | Stmt::ParallelFor { var, body, .. } => {
                env.push_scope();
                if !(matches!(stmt, Stmt::ForRange { .. }) && var == "_") {
                    env.insert(var.clone(), Type::Int);
                }
                for s in &body.stmts {
                    self.check_forall_in_stmt(s, fn_file, env, inside_forall);
                }
                env.pop_scope();
            }
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    env.push_scope();
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(pty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            env.insert(binding.clone(), pty.clone());
                        }
                    }
                    for s in &arm.body.stmts {
                        self.check_forall_in_stmt(s, fn_file, env, inside_forall);
                    }
                    env.pop_scope();
                }
            }
            Stmt::TryCatch {
                try_block,
                catch_binding,
                catch_block,
                ..
            } => {
                self.check_forall_in_block(try_block, fn_file, env, inside_forall);
                if let Some(cb) = catch_block {
                    env.push_scope();
                    if let Some(binding) = catch_binding {
                        env.insert(binding.clone(), Type::String);
                    }
                    for s in &cb.stmts {
                        self.check_forall_in_stmt(s, fn_file, env, inside_forall);
                    }
                    env.pop_scope();
                }
            }
            Stmt::Assign { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Fail { .. }
            | Stmt::Expr { .. } => {}
        }
    }

    // ------------------------------------------------------------------------
    // Scoped Temporary Memory `brief { ... }`: Loop Requirement & Escape Analysis
    // ------------------------------------------------------------------------

    fn check_brief_rules(&mut self) {
        let fns: Vec<&'a FnDecl> = self
            .program
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .collect();
        for f in fns {
            self.current_file = self.fn_source_file(&f.name);
            let mut env = self.make_type_env(f);
            let mut root_scope: HashMap<String, BriefVarInfo> = HashMap::new();
            for p in &f.params {
                root_scope.insert(
                    p.name.clone(),
                    BriefVarInfo {
                        brief_decl_depth: 0,
                        brief_taint: None,
                        loan_decl_depth: 0,
                        loan_taint: None,
                    },
                );
            }
            let mut scopes = vec![root_scope];
            let mut loop_spans = Vec::new();
            self.check_brief_block(
                &f.body,
                &f.return_type,
                0,
                0,
                &mut loop_spans,
                &mut scopes,
                &mut env,
            );
        }
        self.current_file = self.source_path.clone();
    }

    #[allow(clippy::too_many_arguments)]
    fn check_brief_block(
        &mut self,
        block: &Block,
        ret_ty: &Type,
        brief_depth: usize,
        loan_depth: usize,
        loop_spans: &mut Vec<Span>,
        scopes: &mut Vec<HashMap<String, BriefVarInfo>>,
        env: &mut TypeEnv,
    ) {
        scopes.push(HashMap::new());
        env.push_scope();
        for stmt in &block.stmts {
            self.check_brief_stmt(
                stmt,
                ret_ty,
                brief_depth,
                loan_depth,
                loop_spans,
                scopes,
                env,
            );
        }
        env.pop_scope();
        scopes.pop();
    }

    #[allow(clippy::too_many_arguments)]
    fn check_brief_stmt(
        &mut self,
        stmt: &Stmt,
        ret_ty: &Type,
        brief_depth: usize,
        loan_depth: usize,
        loop_spans: &mut Vec<Span>,
        scopes: &mut Vec<HashMap<String, BriefVarInfo>>,
        env: &mut TypeEnv,
    ) {
        match stmt {
            Stmt::Brief { body, .. } => {
                self.check_brief_block(
                    body,
                    ret_ty,
                    brief_depth + 1,
                    loan_depth,
                    loop_spans,
                    scopes,
                    env,
                );
            }
            Stmt::Loan { body, .. } => {
                self.check_brief_block(
                    body,
                    ret_ty,
                    brief_depth,
                    loan_depth + 1,
                    loop_spans,
                    scopes,
                    env,
                );
            }
            Stmt::Mock { body, .. } => {
                self.check_brief_block(
                    body,
                    ret_ty,
                    brief_depth,
                    loan_depth,
                    loop_spans,
                    scopes,
                    env,
                );
            }
            Stmt::Forall { params, body, .. } => {
                env.push_scope();
                let mut sc = HashMap::new();
                for p in params {
                    let resolved = env.resolve_type(&p.ty);
                    env.insert(p.name.clone(), resolved);
                    sc.insert(
                        p.name.clone(),
                        BriefVarInfo {
                            brief_decl_depth: brief_depth,
                            brief_taint: None,
                            loan_decl_depth: loan_depth,
                            loan_taint: None,
                        },
                    );
                }
                scopes.push(sc);
                for s in &body.stmts {
                    self.check_brief_stmt(
                        s,
                        &Type::Bool,
                        brief_depth,
                        loan_depth,
                        loop_spans,
                        scopes,
                        env,
                    );
                }
                scopes.pop();
                env.pop_scope();
            }
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.check_brief_expr(value, brief_depth, loan_depth, loop_spans, scopes, env);
                let resolved = ty
                    .as_ref()
                    .map(|t| env.resolve_type(t))
                    .or_else(|| env.infer_expr_type(value));
                let (brief_taint, loan_taint) = if matches!(resolved, Some(Type::FixedStr(_))) {
                    (None, None)
                } else {
                    self.expr_scoped_taint(value, brief_depth, loan_depth, scopes, env)
                };
                if let Some(t) = resolved {
                    env.insert(name.clone(), t);
                }
                if let Some(top) = scopes.last_mut() {
                    top.insert(
                        name.clone(),
                        BriefVarInfo {
                            brief_decl_depth: brief_depth,
                            brief_taint,
                            loan_decl_depth: loan_depth,
                            loan_taint,
                        },
                    );
                }
            }
            Stmt::Assign {
                target,
                value,
                span,
                ..
            } => {
                self.check_brief_expr(target, brief_depth, loan_depth, loop_spans, scopes, env);
                self.check_brief_expr(value, brief_depth, loan_depth, loop_spans, scopes, env);

                let target_ty = env.infer_expr_type(target);
                if matches!(target_ty, Some(Type::FixedStr(_))) {
                    // Copying into a fixed-size `Str<N>` is always persistent and safe.
                    return;
                }

                let (brief_taint, loan_taint) =
                    self.expr_scoped_taint(value, brief_depth, loan_depth, scopes, env);

                if let Some(val_depth) = brief_taint {
                    if val_depth > 0 {
                        if let Some((comp, _)) = self.resolve_expr_component(target, env) {
                            self.push_error_with_help(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "brief-scoped value cannot be assigned directly to component '{comp}'; copy into a fixed-size 'Str<N>' field instead"
                                ),
                                "declare the component field as 'Str<N>' (e.g., Str<64>) and copy inside the 'brief' block",
                            );
                        } else if let Some(root) = root_ident_name(target) {
                            if let Some(info) =
                                scopes.iter_mut().rev().find_map(|s| s.get_mut(root))
                            {
                                if val_depth > info.brief_decl_depth {
                                    self.push_error_with_help(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        format!(
                                            "brief-scoped value cannot escape into outer variable '{root}' declared outside 'brief'; copy into a fixed-size 'Str<N>' instead"
                                        ),
                                        format!(
                                            "declare '{root}' as 'Str<N>' (e.g., let mut {root}: Str<64> = \"\";) to persist text outside 'brief'"
                                        ),
                                    );
                                } else {
                                    info.brief_taint = Some(
                                        info.brief_taint.map_or(val_depth, |old| old.max(val_depth)),
                                    );
                                }
                            }
                        }
                    }
                }

                if let Some(val_depth) = loan_taint {
                    if val_depth > 0 {
                        if let Some((comp, _)) = self.resolve_expr_component(target, env) {
                            self.push_error_with_help(
                                AuditRule::TypeSafety,
                                self.source_path.clone(),
                                Some(*span),
                                format!(
                                    "loan-scoped value cannot be assigned directly to component '{comp}'; copy into a fixed-size 'Str<N>' field instead"
                                ),
                                "declare the component field as 'Str<N>' (e.g., Str<64>) or parse the value before exiting 'loan'",
                            );
                        } else if let Some(root) = root_ident_name(target) {
                            if let Some(info) =
                                scopes.iter_mut().rev().find_map(|s| s.get_mut(root))
                            {
                                if val_depth > info.loan_decl_depth {
                                    self.push_error_with_help(
                                        AuditRule::TypeSafety,
                                        self.source_path.clone(),
                                        Some(*span),
                                        format!(
                                            "loan-scoped value cannot escape into outer variable '{root}' declared outside 'loan'; copy into a fixed-size 'Str<N>' instead"
                                        ),
                                        format!(
                                            "declare '{root}' as 'Str<N>' (e.g., let mut {root}: Str<64> = \"\";) or parse before exiting 'loan'"
                                        ),
                                    );
                                } else {
                                    info.loan_taint = Some(
                                        info.loan_taint.map_or(val_depth, |old| old.max(val_depth)),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                ..
            } => {
                self.check_brief_expr(target, brief_depth, loan_depth, loop_spans, scopes, env);
                self.check_brief_block(
                    then_branch,
                    ret_ty,
                    brief_depth,
                    loan_depth,
                    loop_spans,
                    scopes,
                    env,
                );
                self.check_brief_block(
                    else_branch,
                    ret_ty,
                    brief_depth,
                    loan_depth,
                    loop_spans,
                    scopes,
                    env,
                );
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.check_brief_expr(condition, brief_depth, loan_depth, loop_spans, scopes, env);
                self.check_brief_block(
                    then_branch,
                    ret_ty,
                    brief_depth,
                    loan_depth,
                    loop_spans,
                    scopes,
                    env,
                );
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.check_brief_block(
                            b,
                            ret_ty,
                            brief_depth,
                            loan_depth,
                            loop_spans,
                            scopes,
                            env,
                        ),
                        ElseBranch::If(nested) => self.check_brief_stmt(
                            nested,
                            ret_ty,
                            brief_depth,
                            loan_depth,
                            loop_spans,
                            scopes,
                            env,
                        ),
                    }
                }
            }
            Stmt::While {
                condition,
                body,
                span,
            } => {
                loop_spans.push(*span);
                self.check_brief_expr(condition, brief_depth, loan_depth, loop_spans, scopes, env);
                self.check_brief_block(
                    body,
                    ret_ty,
                    brief_depth,
                    loan_depth,
                    loop_spans,
                    scopes,
                    env,
                );
                loop_spans.pop();
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                span,
                ..
            }
            | Stmt::ParallelFor {
                var,
                start,
                end,
                body,
                span,
                ..
            } => {
                self.check_brief_expr(start, brief_depth, loan_depth, loop_spans, scopes, env);
                self.check_brief_expr(end, brief_depth, loan_depth, loop_spans, scopes, env);
                let is_wildcard = matches!(stmt, Stmt::ForRange { .. }) && var == "_";
                loop_spans.push(*span);
                let mut loop_scope = HashMap::new();
                if !is_wildcard {
                    loop_scope.insert(
                        var.clone(),
                        BriefVarInfo {
                            brief_decl_depth: brief_depth,
                            brief_taint: None,
                            loan_decl_depth: loan_depth,
                            loan_taint: None,
                        },
                    );
                }
                scopes.push(loop_scope);
                env.push_scope();
                if !is_wildcard {
                    env.insert(var.clone(), Type::Int);
                }
                for s in &body.stmts {
                    self.check_brief_stmt(
                        s,
                        ret_ty,
                        brief_depth,
                        loan_depth,
                        loop_spans,
                        scopes,
                        env,
                    );
                }
                env.pop_scope();
                scopes.pop();
                loop_spans.pop();
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.check_brief_expr(scrutinee, brief_depth, loan_depth, loop_spans, scopes, env);
                let (scrut_brief, scrut_loan) =
                    self.expr_scoped_taint(scrutinee, brief_depth, loan_depth, scopes, env);
                for arm in arms {
                    let mut scope = HashMap::new();
                    env.push_scope();
                    if let Some(binding) = &arm.binding {
                        let pty = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                            .and_then(|o| o.clone())
                            .map(|t| env.resolve_type(&t));
                        let (b_taint, l_taint) = if matches!(
                            pty,
                            Some(Type::Int | Type::Float | Type::Bool | Type::Void | Type::FixedStr(_))
                        ) {
                            (None, None)
                        } else {
                            (scrut_brief, scrut_loan)
                        };
                        if let Some(t) = pty {
                            env.insert(binding.clone(), t);
                        }
                        scope.insert(
                            binding.clone(),
                            BriefVarInfo {
                                brief_decl_depth: brief_depth,
                                brief_taint: b_taint,
                                loan_decl_depth: loan_depth,
                                loan_taint: l_taint,
                            },
                        );
                    }
                    scopes.push(scope);
                    for s in &arm.body.stmts {
                        self.check_brief_stmt(
                            s,
                            ret_ty,
                            brief_depth,
                            loan_depth,
                            loop_spans,
                            scopes,
                            env,
                        );
                    }
                    scopes.pop();
                    env.pop_scope();
                }
            }
            Stmt::TryCatch {
                try_block,
                catch_binding,
                catch_block,
                ..
            } => {
                self.check_brief_block(
                    try_block,
                    ret_ty,
                    brief_depth,
                    loan_depth,
                    loop_spans,
                    scopes,
                    env,
                );
                if let Some(cb) = catch_block {
                    let mut scope = HashMap::new();
                    env.push_scope();
                    if let Some(binding) = catch_binding {
                        env.insert(binding.clone(), Type::String);
                        scope.insert(
                            binding.clone(),
                            BriefVarInfo {
                                brief_decl_depth: brief_depth,
                                brief_taint: None,
                                loan_decl_depth: loan_depth,
                                loan_taint: None,
                            },
                        );
                    }
                    scopes.push(scope);
                    for s in &cb.stmts {
                        self.check_brief_stmt(
                            s,
                            ret_ty,
                            brief_depth,
                            loan_depth,
                            loop_spans,
                            scopes,
                            env,
                        );
                    }
                    scopes.pop();
                    env.pop_scope();
                }
            }
            Stmt::Return { value, span } => {
                if let Some(e) = value {
                    self.check_brief_expr(e, brief_depth, loan_depth, loop_spans, scopes, env);
                    let ret_is_fixed = matches!(env.resolve_type(ret_ty), Type::FixedStr(_));
                    if !ret_is_fixed {
                        let (brief_taint, loan_taint) =
                            self.expr_scoped_taint(e, brief_depth, loan_depth, scopes, env);
                        if let Some(td) = brief_taint {
                            if td > 0 {
                                self.push_error_with_help(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    "brief-scoped value cannot escape function via 'return'; copy into a fixed-size 'Str<N>' first",
                                    "return a fixed-size 'Str<N>' (e.g., Str<64>) copied before exiting 'brief'",
                                );
                            }
                        }
                        if let Some(td) = loan_taint {
                            if td > 0 {
                                self.push_error_with_help(
                                    AuditRule::TypeSafety,
                                    self.source_path.clone(),
                                    Some(*span),
                                    "loan-scoped value cannot escape function via 'return'; copy into a fixed-size 'Str<N>' first",
                                    "return a fixed-size 'Str<N>' (e.g., Str<64>) or parsed value before exiting 'loan'",
                                );
                            }
                        }
                    }
                }
            }
            Stmt::Fail { message, .. } => {
                if let Some(e) = message {
                    self.check_brief_expr(e, brief_depth, loan_depth, loop_spans, scopes, env);
                }
            }
            Stmt::Expr { expr, .. } => {
                self.check_brief_expr(expr, brief_depth, loan_depth, loop_spans, scopes, env);
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    fn is_temp_string_expr(&self, expr: &Expr, env: &TypeEnv) -> bool {
        match expr {
            Expr::Binary {
                left,
                op: BinaryOp::Add,
                right,
                ..
            } => {
                matches!(
                    env.infer_expr_type(left),
                    Some(Type::String | Type::FixedStr(_))
                ) || matches!(
                    env.infer_expr_type(right),
                    Some(Type::String | Type::FixedStr(_))
                )
            }
            Expr::Call { callee, .. } => match callee.as_ref() {
                Expr::Ident(name, _) => matches!(
                    name.as_str(),
                    "int_to_str" | "float_to_str" | "float_to_str_fixed"
                ),
                Expr::FieldAccess { object, field, .. } => {
                    matches!(field.as_str(), "slice" | "char_at")
                        && matches!(
                            env.infer_expr_type(object),
                            Some(Type::String | Type::FixedStr(_))
                        )
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn merge_taint(
        a: (Option<usize>, Option<usize>),
        b: (Option<usize>, Option<usize>),
    ) -> (Option<usize>, Option<usize>) {
        let mb = match (a.0, b.0) {
            (Some(x), Some(y)) => Some(x.max(y)),
            (x, y) => x.or(y),
        };
        let ml = match (a.1, b.1) {
            (Some(x), Some(y)) => Some(x.max(y)),
            (x, y) => x.or(y),
        };
        (mb, ml)
    }

    fn expr_scoped_taint(
        &self,
        expr: &Expr,
        brief_depth: usize,
        loan_depth: usize,
        scopes: &[HashMap<String, BriefVarInfo>],
        env: &TypeEnv,
    ) -> (Option<usize>, Option<usize>) {
        if matches!(
            env.infer_expr_type(expr),
            Some(Type::Int | Type::Float | Type::Bool | Type::Void | Type::FixedStr(_))
        ) {
            return (None, None);
        }
        // `file_read(...)` always allocates in the enclosing `loan { ... }` block.
        if let Expr::Call { callee, .. } = expr {
            if matches!(callee.as_ref(), Expr::Ident(name, _) if name == "file_read") {
                return (None, if loan_depth > 0 { Some(loan_depth) } else { None });
            }
        }
        if self.is_temp_string_expr(expr, env) {
            if brief_depth > 0 {
                return (Some(brief_depth), None);
            }
            if loan_depth > 0 {
                return (None, Some(loan_depth));
            }
        }
        match expr {
            Expr::StringLit(_, _)
            | Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::ListNew { .. }
            | Expr::StrFrom { .. }
            | Expr::Path { .. } => (None, None),
            Expr::Ident(name, _) => scopes
                .iter()
                .rev()
                .find_map(|s| s.get(name))
                .map(|info| (info.brief_taint, info.loan_taint))
                .unwrap_or((None, None)),
            Expr::StructLit { name, fields, .. } => {
                let mut acc = (None, None);
                for (fname, fexpr, _) in fields {
                    let is_fixed = matches!(
                        self.struct_field_types
                            .get(&(name.clone(), fname.clone()))
                            .map(|t| env.resolve_type(t)),
                        Some(Type::FixedStr(_))
                    );
                    if !is_fixed {
                        let ft = self.expr_scoped_taint(fexpr, brief_depth, loan_depth, scopes, env);
                        acc = Self::merge_taint(acc, ft);
                    }
                }
                acc
            }
            Expr::ArrayLit { elements, .. } => {
                let mut acc = (None, None);
                for e in elements {
                    let et = self.expr_scoped_taint(e, brief_depth, loan_depth, scopes, env);
                    acc = Self::merge_taint(acc, et);
                }
                acc
            }
            Expr::ArrayRepeat { value, .. } => {
                self.expr_scoped_taint(value, brief_depth, loan_depth, scopes, env)
            }
            Expr::FieldAccess { object, .. } | Expr::Index { object, .. } => {
                self.expr_scoped_taint(object, brief_depth, loan_depth, scopes, env)
            }
            Expr::Call { callee, args, .. } => {
                if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                    if field == "get" && matches!(env.infer_expr_type(object), Some(Type::List(_)))
                    {
                        return self.expr_scoped_taint(object, brief_depth, loan_depth, scopes, env);
                    }
                }
                // Enum payload constructor carries payload taint
                let is_enum_ctor = match callee.as_ref() {
                    Expr::Path { segments, .. } => {
                        segments.len() == 2 && self.enums.contains_key(&segments[0])
                    }
                    Expr::FieldAccess { object, .. } => matches!(
                        object.as_ref(),
                        Expr::Ident(n, _) if self.enums.contains_key(n)
                    ),
                    _ => false,
                };
                if is_enum_ctor {
                    let mut acc = (None, None);
                    for arg in args {
                        let at = self.expr_scoped_taint(arg, brief_depth, loan_depth, scopes, env);
                        acc = Self::merge_taint(acc, at);
                    }
                    return acc;
                }
                (None, None)
            }
            Expr::Unary { operand, .. } | Expr::Cast { expr: operand, .. } => {
                self.expr_scoped_taint(operand, brief_depth, loan_depth, scopes, env)
            }
            Expr::Binary { left, right, .. } => {
                let lt = self.expr_scoped_taint(left, brief_depth, loan_depth, scopes, env);
                let rt = self.expr_scoped_taint(right, brief_depth, loan_depth, scopes, env);
                Self::merge_taint(lt, rt)
            }
            Expr::Alive { .. } => (None, None),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_brief_expr(
        &mut self,
        expr: &Expr,
        brief_depth: usize,
        loan_depth: usize,
        loop_spans: &[Span],
        scopes: &mut [HashMap<String, BriefVarInfo>],
        env: &TypeEnv,
    ) {
        if let Expr::Call { callee, span, .. } = expr {
            if matches!(callee.as_ref(), Expr::Ident(name, _) if name == "file_read")
                && loan_depth == 0
            {
                self.push_error_with_help(
                    AuditRule::TypeSafety,
                    self.source_path.clone(),
                    Some(*span),
                    "file_read(...) requires an enclosing 'loan { ... }' block because the file size is unknown at compile time",
                    "wrap in a 'loan' block: loan { let data = file_read(path); ... }",
                );
            }
        }

        if self.is_temp_string_expr(expr, env)
            && !loop_spans.is_empty()
            && brief_depth == 0
            && loan_depth == 0
        {
            let loop_line = loop_spans.last().map(|s| s.line).unwrap_or(0);
            self.push_error_with_help(
                AuditRule::TypeSafety,
                self.source_path.clone(),
                Some(expr.span()),
                format!(
                    "temporary string construction inside a loop (line {loop_line}) must be wrapped in a 'brief {{ ... }}' block"
                ),
                "wrap temporary string construction in a scratch scope: brief { ... }",
            );
        }

        match expr {
            Expr::Call { callee, args, span } => {
                // Check List.push / List.set escaping a brief- or loan-scoped value into an outer list
                if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                    if let Some(Type::List(elem_ty)) = env.infer_expr_type(object) {
                        if !matches!(elem_ty.as_ref(), Type::FixedStr(_))
                            && matches!(field.as_str(), "push" | "set")
                        {
                            let val_arg = if field == "push" {
                                args.first()
                            } else {
                                args.get(1)
                            };
                            if let (Some(arg), Some(list_name)) =
                                (val_arg, root_ident_name(object))
                            {
                                let (bt, lt) = self.expr_scoped_taint(
                                    arg,
                                    brief_depth,
                                    loan_depth,
                                    scopes,
                                    env,
                                );
                                if let Some(val_depth) = bt {
                                    if val_depth > 0 {
                                        if let Some(info) = scopes
                                            .iter_mut()
                                            .rev()
                                            .find_map(|s| s.get_mut(list_name))
                                        {
                                            if val_depth > info.brief_decl_depth {
                                                self.push_error_with_help(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(*span),
                                                    format!(
                                                        "brief-scoped value cannot escape into outer list '{list_name}' declared outside 'brief'; copy into a fixed-size 'Str<N>' instead"
                                                    ),
                                                    format!(
                                                        "change '{list_name}' to 'List<Str<N>>' (e.g., List<Str<64>>) before pushing values created inside 'brief'"
                                                    ),
                                                );
                                            } else {
                                                info.brief_taint = Some(
                                                    info.brief_taint
                                                        .map_or(val_depth, |old| old.max(val_depth)),
                                                );
                                            }
                                        }
                                    }
                                }
                                if let Some(val_depth) = lt {
                                    if val_depth > 0 {
                                        if let Some(info) = scopes
                                            .iter_mut()
                                            .rev()
                                            .find_map(|s| s.get_mut(list_name))
                                        {
                                            if val_depth > info.loan_decl_depth {
                                                self.push_error_with_help(
                                                    AuditRule::TypeSafety,
                                                    self.source_path.clone(),
                                                    Some(*span),
                                                    format!(
                                                        "loan-scoped value cannot escape into outer list '{list_name}' declared outside 'loan'; copy into a fixed-size 'Str<N>' instead"
                                                    ),
                                                    format!(
                                                        "change '{list_name}' to 'List<Str<N>>' (e.g., List<Str<64>>) before pushing values created inside 'loan'"
                                                    ),
                                                );
                                            } else {
                                                info.loan_taint = Some(
                                                    info.loan_taint
                                                        .map_or(val_depth, |old| old.max(val_depth)),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                self.check_brief_expr(callee, brief_depth, loan_depth, loop_spans, scopes, env);
                for arg in args {
                    self.check_brief_expr(arg, brief_depth, loan_depth, loop_spans, scopes, env);
                }
            }
            Expr::FieldAccess { object, .. }
            | Expr::Unary {
                operand: object, ..
            }
            | Expr::Cast { expr: object, .. }
            | Expr::Alive { target: object, .. }
            | Expr::ArrayRepeat { value: object, .. }
            | Expr::StrFrom { value: object, .. } => {
                self.check_brief_expr(object, brief_depth, loan_depth, loop_spans, scopes, env);
            }
            Expr::Index { object, index, .. } => {
                self.check_brief_expr(object, brief_depth, loan_depth, loop_spans, scopes, env);
                self.check_brief_expr(index, brief_depth, loan_depth, loop_spans, scopes, env);
            }
            Expr::Binary { left, right, .. } => {
                self.check_brief_expr(left, brief_depth, loan_depth, loop_spans, scopes, env);
                self.check_brief_expr(right, brief_depth, loan_depth, loop_spans, scopes, env);
            }
            Expr::StructLit { fields, .. } => {
                for (_, val, _) in fields {
                    self.check_brief_expr(val, brief_depth, loan_depth, loop_spans, scopes, env);
                }
            }
            Expr::ArrayLit { elements, .. } => {
                for e in elements {
                    self.check_brief_expr(e, brief_depth, loan_depth, loop_spans, scopes, env);
                }
            }
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StringLit(_, _)
            | Expr::Ident(_, _)
            | Expr::Path { .. }
            | Expr::ListNew { .. } => {}
        }
    }
}

#[derive(Debug, Clone)]
struct BriefVarInfo {
    brief_decl_depth: usize,
    brief_taint: Option<usize>,
    loan_decl_depth: usize,
    loan_taint: Option<usize>,
}

#[derive(Debug, Clone)]
struct LocalBinding {
    mutable: bool,
    is_param: bool,
    param_mode: ParamMode,
    ty: Option<Type>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PlaceStep {
    Field(String),
    ConstIndex(i64),
    DynamicIndex,
}

#[derive(Debug, Clone)]
struct PlacePath {
    root: String,
    steps: Vec<PlaceStep>,
}

impl PlacePath {
    fn display(&self) -> String {
        let mut out = self.root.clone();
        for step in &self.steps {
            match step {
                PlaceStep::Field(f) => {
                    out.push('.');
                    out.push_str(f);
                }
                PlaceStep::ConstIndex(i) => {
                    out.push('[');
                    out.push_str(&i.to_string());
                    out.push(']');
                }
                PlaceStep::DynamicIndex => {
                    out.push_str("[...]");
                }
            }
        }
        out
    }
}

fn extract_place_path(
    expr: &Expr,
    const_int_values: &HashMap<String, i64>,
) -> Option<PlacePath> {
    match expr {
        Expr::Ident(name, _) => Some(PlacePath {
            root: name.clone(),
            steps: Vec::new(),
        }),
        Expr::FieldAccess { object, field, .. } => {
            let mut p = extract_place_path(object, const_int_values)?;
            p.steps.push(PlaceStep::Field(field.clone()));
            Some(p)
        }
        Expr::Index { object, index, .. } => {
            let mut p = extract_place_path(object, const_int_values)?;
            let step = match index.as_ref() {
                Expr::IntLit(v, _) => PlaceStep::ConstIndex(*v),
                Expr::Ident(c, _) => match const_int_values.get(c) {
                    Some(&v) => PlaceStep::ConstIndex(v),
                    None => PlaceStep::DynamicIndex,
                },
                _ => PlaceStep::DynamicIndex,
            };
            p.steps.push(step);
            Some(p)
        }
        _ => None,
    }
}

/// Returns `true` if two local place paths may refer to overlapping memory.
/// Disjoint struct fields (e.g. `f.order` vs `f.tris`) and distinct constant
/// indices (e.g. `arr[0]` vs `arr[1]`) return `false`; identical paths,
/// parent/child prefixes (`f` vs `f.a`), and dynamic indices (`arr[i]` vs
/// `arr[j]`) conservatively return `true`.
fn place_paths_overlap(a: &PlacePath, b: &PlacePath) -> bool {
    if a.root != b.root {
        return false;
    }
    for (sa, sb) in a.steps.iter().zip(b.steps.iter()) {
        match (sa, sb) {
            (PlaceStep::Field(fa), PlaceStep::Field(fb)) => {
                if fa != fb {
                    return false;
                }
            }
            (PlaceStep::ConstIndex(ia), PlaceStep::ConstIndex(ib)) => {
                if ia != ib {
                    return false;
                }
            }
            (PlaceStep::DynamicIndex, _) | (_, PlaceStep::DynamicIndex) => {
                return true;
            }
            _ => return true,
        }
    }
    true
}

/// Validates that an outer place expression inside `parallel_for <loop_var>` is
/// indexed at the exact loop variable `loop_var` (e.g. `out[i]`, `out[i].x`,
/// `f.order[i]`) and returns the `PlacePath` of the indexed array/slice base.
fn extract_parallel_indexed_base(
    expr: &Expr,
    loop_var: &str,
    const_int_values: &HashMap<String, i64>,
) -> Result<PlacePath, String> {
    let mut spine: Vec<&Expr> = Vec::new();
    let mut cur = expr;
    loop {
        spine.push(cur);
        match cur {
            Expr::Ident(_, _) => break,
            Expr::FieldAccess { object, .. } | Expr::Index { object, .. } => {
                cur = object;
            }
            _ => {
                return Err(format!(
                    "cannot mutate non-indexable outer target inside 'parallel_for'; writes must target 'arr[{loop_var}]'"
                ));
            }
        }
    }
    spine.reverse(); // root -> leaf
    let root_name = root_ident_name(expr).unwrap_or("target");

    for node in spine {
        if let Expr::Index { object, index, .. } = node {
            let base_path = extract_place_path(object, const_int_values).ok_or_else(|| {
                format!(
                    "cannot write outer target '{root_name}' inside 'parallel_for'; writes must target 'arr[{loop_var}]'"
                )
            })?;
            if matches!(index.as_ref(), Expr::Ident(id, _) if id == loop_var) {
                return Ok(base_path);
            }
            return Err(format!(
                "cannot write outer array/slice '{}' at non-loop index inside 'parallel_for'; writes must use the exact loop index '{loop_var}'",
                base_path.display()
            ));
        }
    }

    let full_disp = extract_place_path(expr, const_int_values)
        .map(|p| p.display())
        .unwrap_or_else(|| root_name.to_string());
    Err(format!(
        "cannot mutate outer variable '{full_disp}' inside 'parallel_for'; only index-local writes 'arr[{loop_var}] = ...' on mutable arrays/slices are allowed"
    ))
}

fn collect_user_type_deps(
    ty: &Type,
    structs: &HashMap<String, &StructDecl>,
    enums: &HashMap<String, &EnumDecl>,
    span: Span,
    out: &mut Vec<(String, Span)>,
) {
    match ty {
        Type::Named(name) => {
            if structs.contains_key(name) || enums.contains_key(name) {
                out.push((name.clone(), span));
            }
        }
        Type::List(inner) | Type::Array(inner, _) | Type::Slice(inner) => {
            collect_user_type_deps(inner, structs, enums, span, out)
        }
        _ => {}
    }
}

fn const_int_literal_value(expr: &Expr) -> Option<i64> {
    match expr {
        Expr::IntLit(v, _) => Some(*v),
        Expr::Unary {
            op: UnaryOp::Neg,
            operand,
            ..
        } => match operand.as_ref() {
            Expr::IntLit(v, _) => v.checked_neg(),
            _ => None,
        },
        _ => None,
    }
}

fn const_literal_type(expr: &Expr) -> Option<Type> {
    match expr {
        Expr::IntLit(_, _) => Some(Type::Int),
        Expr::FloatLit(_, _) => Some(Type::Float),
        Expr::BoolLit(_, _) => Some(Type::Bool),
        Expr::StringLit(_, _) => Some(Type::String),
        Expr::Unary {
            op: UnaryOp::Neg,
            operand,
            ..
        } => match operand.as_ref() {
            Expr::IntLit(_, _) => Some(Type::Int),
            Expr::FloatLit(_, _) => Some(Type::Float),
            _ => None,
        },
        Expr::Unary {
            op: UnaryOp::Not,
            operand,
            ..
        } => match operand.as_ref() {
            Expr::BoolLit(_, _) => Some(Type::Bool),
            _ => None,
        },
        _ => None,
    }
}

fn root_ident_name(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Ident(name, _) => Some(name.as_str()),
        Expr::FieldAccess { object, .. } | Expr::Index { object, .. } => root_ident_name(object),
        _ => None,
    }
}

// ============================================================================
// Lexical Type Environment Helper
// ============================================================================

#[derive(Debug, Clone)]
struct TypeEnv {
    scopes: Vec<HashMap<String, Type>>,
    fn_return_types: HashMap<String, Type>,
    const_int_values: HashMap<String, i64>,
    comp_field_types: HashMap<(String, String), Type>,
    struct_field_types: HashMap<(String, String), Type>,
    enum_variants: HashMap<(String, String), Option<Type>>,
}

impl TypeEnv {
    #[allow(clippy::too_many_arguments)]
    fn from_fn(
        f: &FnDecl,
        fn_decls: &HashMap<String, &FnDecl>,
        extra_fn_return_types: &HashMap<String, Type>,
        const_types: &HashMap<String, Type>,
        const_int_values: &HashMap<String, i64>,
        comp_field_types: &HashMap<(String, String), Type>,
        struct_field_types: &HashMap<(String, String), Type>,
        enum_variants: &HashMap<(String, String), Option<Type>>,
    ) -> Self {
        let mut root = const_types.clone();
        for p in &f.params {
            root.insert(p.name.clone(), p.ty.clone());
        }
        let mut fn_return_types: HashMap<String, Type> = extra_fn_return_types.clone();
        for (k, v) in fn_decls {
            fn_return_types.insert(k.clone(), v.return_type.clone());
        }
        Self {
            scopes: vec![root],
            fn_return_types,
            const_int_values: const_int_values.clone(),
            comp_field_types: comp_field_types.clone(),
            struct_field_types: struct_field_types.clone(),
            enum_variants: enum_variants.clone(),
        }
    }

    fn resolve_array_len(&self, len: &ArrayLen) -> ArrayLen {
        match len {
            ArrayLen::Lit(n) => ArrayLen::Lit(*n),
            ArrayLen::Const(name) => match self.const_int_values.get(name) {
                Some(&v) if v > 0 => ArrayLen::Lit(v as usize),
                _ => ArrayLen::Const(name.clone()),
            },
        }
    }

    fn resolve_type(&self, ty: &Type) -> Type {
        match ty {
            Type::FixedStr(len) => Type::FixedStr(self.resolve_array_len(len)),
            Type::List(inner) => Type::List(Box::new(self.resolve_type(inner))),
            Type::Array(inner, len) => Type::Array(
                Box::new(self.resolve_type(inner)),
                self.resolve_array_len(len),
            ),
            Type::Slice(inner) => Type::Slice(Box::new(self.resolve_type(inner))),
            other => other.clone(),
        }
    }

    fn types_eq(&self, a: &Type, b: &Type) -> bool {
        self.resolve_type(a) == self.resolve_type(b)
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    fn insert(&mut self, name: String, ty: Type) {
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name, ty);
        }
    }

    fn lookup(&self, name: &str) -> Option<&Type> {
        for scope in self.scopes.iter().rev() {
            if let Some(t) = scope.get(name) {
                return Some(t);
            }
        }
        None
    }

    fn all_var_names(&self) -> HashSet<String> {
        let mut names = HashSet::new();
        for scope in &self.scopes {
            names.extend(scope.keys().cloned());
        }
        names
    }

    fn infer_expr_type(&self, expr: &Expr) -> Option<Type> {
        match expr {
            Expr::IntLit(_, _) => Some(Type::Int),
            Expr::FloatLit(_, _) => Some(Type::Float),
            Expr::BoolLit(_, _) | Expr::Alive { .. } => Some(Type::Bool),
            Expr::StringLit(_, _) => Some(Type::String),
            Expr::Ident(name, _) => self.lookup(name).map(|t| self.resolve_type(t)),
            Expr::Path { segments, .. } => {
                if segments.len() == 2
                    && self
                        .enum_variants
                        .contains_key(&(segments[0].clone(), segments[1].clone()))
                {
                    Some(Type::Named(segments[0].clone()))
                } else {
                    None
                }
            }
            Expr::ListNew { elem_ty, .. } => {
                elem_ty
                    .as_ref()
                    .map(|t| Type::List(Box::new(self.resolve_type(t))))
            }
            Expr::StrFrom { len, .. } => Some(Type::FixedStr(self.resolve_array_len(len))),
            Expr::ArrayLit { elements, .. } => elements.first().and_then(|e| {
                self.infer_expr_type(e)
                    .map(|t| Type::Array(Box::new(t), ArrayLen::Lit(elements.len())))
            }),
            Expr::ArrayRepeat { value, len, .. } => self
                .infer_expr_type(value)
                .map(|t| Type::Array(Box::new(t), self.resolve_array_len(len))),
            Expr::StructLit { name, .. } => Some(Type::Named(name.clone())),
            Expr::Unary { op, operand, .. } => match op {
                UnaryOp::Not => Some(Type::Bool),
                UnaryOp::Neg => self.infer_expr_type(operand),
                UnaryOp::BitNot => Some(Type::Int),
            },
            Expr::Cast { target_ty, .. } => Some(target_ty.clone()),
            Expr::Binary {
                left, op, right, ..
            } => match op {
                BinaryOp::Or
                | BinaryOp::And
                | BinaryOp::Eq
                | BinaryOp::Neq
                | BinaryOp::Lt
                | BinaryOp::LtEq
                | BinaryOp::Gt
                | BinaryOp::GtEq => Some(Type::Bool),
                BinaryOp::BitOr
                | BinaryOp::BitXor
                | BinaryOp::BitAnd
                | BinaryOp::Shl
                | BinaryOp::Shr => Some(Type::Int),
                BinaryOp::Add
                | BinaryOp::Sub
                | BinaryOp::Mul
                | BinaryOp::Div
                | BinaryOp::Mod => {
                    let lt = self.infer_expr_type(left);
                    let rt = self.infer_expr_type(right);
                    if *op == BinaryOp::Add
                        && (matches!(lt, Some(Type::String | Type::FixedStr(_)))
                            || matches!(rt, Some(Type::String | Type::FixedStr(_))))
                    {
                        Some(Type::String)
                    } else if lt == Some(Type::Float) || rt == Some(Type::Float) {
                        Some(Type::Float)
                    } else {
                        lt.or(rt)
                    }
                }
            },
            Expr::FieldAccess { object, field, .. } => {
                if let Expr::Ident(name, _) = object.as_ref() {
                    if self
                        .enum_variants
                        .contains_key(&(name.clone(), field.clone()))
                    {
                        return Some(Type::Named(name.clone()));
                    }
                    if let Some(ty) = self.comp_field_types.get(&(name.clone(), field.clone())) {
                        return Some(self.resolve_type(ty));
                    }
                    if let Some(Type::Named(ty_name)) = self.lookup(name) {
                        if let Some(ty) = self
                            .comp_field_types
                            .get(&(ty_name.clone(), field.clone()))
                        {
                            return Some(self.resolve_type(ty));
                        }
                        if let Some(ty) = self
                            .struct_field_types
                            .get(&(ty_name.clone(), field.clone()))
                        {
                            return Some(self.resolve_type(ty));
                        }
                    }
                    return None;
                }
                if let Expr::Index { object: arr, .. } = object.as_ref() {
                    if let Expr::Ident(comp, _) = arr.as_ref() {
                        if let Some(ty) = self.comp_field_types.get(&(comp.clone(), field.clone()))
                        {
                            return Some(self.resolve_type(ty));
                        }
                    }
                }
                if let Some(Type::Named(sname)) = self.infer_expr_type(object) {
                    return self
                        .struct_field_types
                        .get(&(sname, field.clone()))
                        .map(|t| self.resolve_type(t));
                }
                None
            }
            Expr::Call { callee, args, .. } => match callee.as_ref() {
                Expr::Ident(name, _) => match name.as_str() {
                    "int_to_str" | "float_to_str" | "float_to_str_fixed" | "file_read" => {
                        Some(Type::String)
                    }
                    "file_read_bytes" => Some(Type::List(Box::new(Type::Int))),
                    "str_to_int" | "to_int" => Some(Type::Int),
                    "file_write" | "file_write_bytes" | "assert" => Some(Type::Void),
                    "sqrt" | "sin" | "cos" | "tan" | "floor" | "ceil" | "round" | "trunc"
                    | "asin" | "acos" | "log" | "exp" | "atan2" | "pow" | "fmod"
                    | "to_float" => Some(Type::Float),
                    "abs" | "min" | "max" | "clamp" => {
                        args.first().and_then(|a| self.infer_expr_type(a))
                    }
                    _ => self.fn_return_types.get(name).map(|t| self.resolve_type(t)),
                },
                Expr::Path { segments, .. } => {
                    if segments.len() == 2
                        && self
                            .enum_variants
                            .contains_key(&(segments[0].clone(), segments[1].clone()))
                    {
                        Some(Type::Named(segments[0].clone()))
                    } else {
                        None
                    }
                }
                Expr::FieldAccess { object, field, .. } => {
                    if let Expr::Ident(name, _) = object.as_ref() {
                        if self
                            .enum_variants
                            .contains_key(&(name.clone(), field.clone()))
                        {
                            return Some(Type::Named(name.clone()));
                        }
                        if field == "spawn" {
                            return Some(Type::Named(name.clone()));
                        }
                    }
                    match self.infer_expr_type(object) {
                        Some(Type::List(elem_ty)) => match field.as_str() {
                            "get" => Some(self.resolve_type(&elem_ty)),
                            "len" => Some(Type::Int),
                            "push" | "set" | "clear" => Some(Type::Void),
                            _ => None,
                        },
                        Some(Type::String) => match field.as_str() {
                            "len" | "byte_at" | "find" | "find_from" => Some(Type::Int),
                            "slice" | "char_at" => Some(Type::String),
                            "contains" | "starts_with" => Some(Type::Bool),
                            _ => None,
                        },
                        Some(Type::FixedStr(_)) => match field.as_str() {
                            "len" | "byte_at" | "find" | "find_from" => Some(Type::Int),
                            "copy" => Some(Type::Void),
                            "slice" | "char_at" => Some(Type::String),
                            "contains" | "starts_with" => Some(Type::Bool),
                            _ => None,
                        },
                        Some(Type::Slice(_) | Type::Array(_, _)) => match field.as_str() {
                            "len" => Some(Type::Int),
                            _ => None,
                        },
                        _ => None,
                    }
                }
                _ => None,
            },
            Expr::Index { object, .. } => match self.infer_expr_type(object) {
                Some(Type::Array(elem_ty, _) | Type::Slice(elem_ty)) => {
                    Some(self.resolve_type(&elem_ty))
                }
                _ => None,
            },
        }
    }
}

// ============================================================================
// Rule 2 Dataflow Liveness / Dead-End Write Tracker
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct VarId(usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct WriteId(usize);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum FieldKey {
    Whole(String, String),
    VarField(VarId, String, String),
    IndexedConst(String, i64, String),
    IndexedVar(String, VarId, String),
}

impl FieldKey {
    fn component(&self) -> &str {
        match self {
            FieldKey::Whole(c, _)
            | FieldKey::VarField(_, c, _)
            | FieldKey::IndexedConst(c, _, _)
            | FieldKey::IndexedVar(c, _, _) => c,
        }
    }

    fn field(&self) -> &str {
        match self {
            FieldKey::Whole(_, f)
            | FieldKey::VarField(_, _, f)
            | FieldKey::IndexedConst(_, _, f)
            | FieldKey::IndexedVar(_, _, f) => f,
        }
    }

    fn uses_index_var(&self, vid: VarId) -> bool {
        matches!(self, FieldKey::IndexedVar(_, idx_vid, _) if *idx_vid == vid)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum WriteKey {
    Local(VarId),
    StructField(VarId, Vec<(String, String)>),
    Field(FieldKey),
}

#[derive(Debug, Clone)]
enum WriteOrigin {
    LocalInit { var_id: VarId, name: String },
    LocalAssign { var_id: VarId, name: String },
    ListMut { var_id: VarId, name: String, method: String },
    StructFieldInit {
        var_id: VarId,
        var_name: String,
        struct_name: String,
        field: String,
    },
    StructFieldAssign {
        var_id: VarId,
        var_name: String,
        struct_name: String,
        field: String,
    },
    FieldAssign { comp: String, field: String },
}

#[derive(Debug, Clone)]
struct WriteRecord {
    origin: WriteOrigin,
    span: Span,
}

#[derive(Debug, Clone)]
struct LocalVarInfo {
    name: String,
    is_param: bool,
    is_forall_param: bool,
    span: Span,
}

#[derive(Debug, Clone, Default)]
struct FlowState {
    live: HashMap<WriteKey, HashSet<WriteId>>,
    diverged: bool,
}

impl FlowState {
    fn merge(&mut self, other: &FlowState) {
        if other.diverged {
            return;
        }
        if self.diverged {
            *self = other.clone();
            return;
        }
        for (k, wids) in &other.live {
            self.live.entry(k.clone()).or_default().extend(wids.iter().copied());
        }
    }
}

struct LivenessTracker<'a> {
    func: &'a FnDecl,
    components: &'a HashSet<String>,
    structs: &'a HashMap<String, &'a StructDecl>,
    enum_variants: &'a HashMap<(String, String), Option<Type>>,
    fn_decls: &'a HashMap<String, &'a FnDecl>,
    effective_reads: &'a HashMap<String, BTreeSet<String>>,

    type_env: TypeEnv,
    var_scopes: Vec<HashMap<String, VarId>>,
    vars: Vec<LocalVarInfo>,
    inout_param_ids: HashSet<VarId>,
    writes: Vec<WriteRecord>,

    /// Maps an AST span to its allocated WriteId so 2-pass `while` analysis reuses IDs.
    write_id_by_span: HashMap<(usize, usize), WriteId>,
    /// Maps a `let` span to its VarId so 2-pass `while` analysis reuses VarIds.
    var_id_by_span: HashMap<(usize, usize), VarId>,

    ever_read_vars: HashSet<VarId>,
    mutated_list_vars: HashSet<VarId>,
    used_writes: HashSet<WriteId>,
    escaped_field_writes: HashSet<WriteId>,
    escaped_struct_writes: HashSet<WriteId>,

    field_reads: HashSet<(String, String)>,
    field_writes: Vec<(String, String, Span)>,
    struct_field_reads: HashSet<(String, String)>,
    struct_field_writes: Vec<(String, String, Span)>,
    active_mock_reads: Vec<BTreeSet<String>>,
    forall_return_states: Vec<Vec<FlowState>>,
}

impl<'a> LivenessTracker<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        func: &'a FnDecl,
        components: &'a HashSet<String>,
        comp_field_types: &'a HashMap<(String, String), Type>,
        structs: &'a HashMap<String, &'a StructDecl>,
        struct_field_types: &'a HashMap<(String, String), Type>,
        enum_variants: &'a HashMap<(String, String), Option<Type>>,
        fn_decls: &'a HashMap<String, &'a FnDecl>,
        extra_fn_return_types: &HashMap<String, Type>,
        const_types: &HashMap<String, Type>,
        const_int_values: &HashMap<String, i64>,
        effective_reads: &'a HashMap<String, BTreeSet<String>>,
    ) -> Self {
        let mut tracker = Self {
            func,
            components,
            structs,
            enum_variants,
            fn_decls,
            effective_reads,
            type_env: TypeEnv::from_fn(
                func,
                fn_decls,
                extra_fn_return_types,
                const_types,
                const_int_values,
                comp_field_types,
                struct_field_types,
                enum_variants,
            ),
            var_scopes: vec![HashMap::new()],
            vars: Vec::new(),
            inout_param_ids: HashSet::new(),
            writes: Vec::new(),
            write_id_by_span: HashMap::new(),
            var_id_by_span: HashMap::new(),
            ever_read_vars: HashSet::new(),
            mutated_list_vars: HashSet::new(),
            used_writes: HashSet::new(),
            escaped_field_writes: HashSet::new(),
            escaped_struct_writes: HashSet::new(),
            field_reads: HashSet::new(),
            field_writes: Vec::new(),
            struct_field_reads: HashSet::new(),
            struct_field_writes: Vec::new(),
            active_mock_reads: Vec::new(),
            forall_return_states: Vec::new(),
        };

        for param in &func.params {
            let vid = tracker.alloc_var(param.name.clone(), true, param.span);
            if param.mode == ParamMode::InOut {
                tracker.inout_param_ids.insert(vid);
            }
            if let Some(top) = tracker.var_scopes.last_mut() {
                top.insert(param.name.clone(), vid);
            }
        }

        tracker
    }

    fn alloc_var(&mut self, name: String, is_param: bool, span: Span) -> VarId {
        self.alloc_var_kind(name, is_param, false, span)
    }

    fn alloc_var_kind(
        &mut self,
        name: String,
        is_param: bool,
        is_forall_param: bool,
        span: Span,
    ) -> VarId {
        let key = (span.start, span.end);
        if let Some(&existing) = self.var_id_by_span.get(&key) {
            return existing;
        }
        let id = VarId(self.vars.len());
        self.vars.push(LocalVarInfo {
            name,
            is_param,
            is_forall_param,
            span,
        });
        self.var_id_by_span.insert(key, id);
        id
    }

    fn alloc_write(&mut self, origin: WriteOrigin, span: Span) -> WriteId {
        let key = (span.start, span.end);
        if let Some(&existing) = self.write_id_by_span.get(&key) {
            return existing;
        }
        let id = WriteId(self.writes.len());
        self.writes.push(WriteRecord { origin, span });
        self.write_id_by_span.insert(key, id);
        id
    }

    fn lookup_var(&self, name: &str) -> Option<VarId> {
        for scope in self.var_scopes.iter().rev() {
            if let Some(&vid) = scope.get(name) {
                return Some(vid);
            }
        }
        None
    }

    fn analyze_function(&mut self) {
        let mut state = FlowState::default();
        self.analyze_block(&self.func.body, &mut state);
        self.escape_live_fields(&state);
    }

    fn escape_live_fields(&mut self, state: &FlowState) {
        if state.diverged {
            return;
        }
        for (k, wids) in &state.live {
            match k {
                WriteKey::Field(_) => {
                    self.escaped_field_writes.extend(wids.iter().copied());
                }
                WriteKey::Local(vid) if self.inout_param_ids.contains(vid) => {
                    self.used_writes.extend(wids.iter().copied());
                }
                WriteKey::StructField(vid, _) if self.inout_param_ids.contains(vid) => {
                    self.used_writes.extend(wids.iter().copied());
                    self.escaped_struct_writes.extend(wids.iter().copied());
                }
                _ => {}
            }
        }
    }

    fn analyze_block(&mut self, block: &Block, state: &mut FlowState) {
        self.var_scopes.push(HashMap::new());
        self.type_env.push_scope();
        for stmt in &block.stmts {
            if state.diverged {
                break;
            }
            self.analyze_stmt(stmt, state);
        }
        self.type_env.pop_scope();
        if let Some(popped) = self.var_scopes.pop() {
            for vid in popped.into_values() {
                state.live.remove(&WriteKey::Local(vid));
                state
                    .live
                    .retain(|k, _| !matches!(k, WriteKey::StructField(v, _) if *v == vid));
            }
        }
    }

    fn analyze_stmt(&mut self, stmt: &Stmt, state: &mut FlowState) {
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                if let Expr::StructLit {
                    name: sname,
                    fields,
                    ..
                } = value
                {
                    for (_, fexpr, _) in fields {
                        self.analyze_expr(fexpr, state);
                    }
                    let resolved = ty.clone().unwrap_or_else(|| Type::Named(sname.clone()));
                    self.type_env.insert(name.clone(), resolved);
                    let vid = self.alloc_var(name.clone(), false, *span);
                    if let Some(top) = self.var_scopes.last_mut() {
                        top.insert(name.clone(), vid);
                    }
                    let wid = self.alloc_write(
                        WriteOrigin::LocalInit {
                            var_id: vid,
                            name: name.clone(),
                        },
                        *span,
                    );
                    state.live.insert(WriteKey::Local(vid), HashSet::from([wid]));
                    for (fname, _, fspan) in fields {
                        let fwid = self.alloc_write(
                            WriteOrigin::StructFieldInit {
                                var_id: vid,
                                var_name: name.clone(),
                                struct_name: sname.clone(),
                                field: fname.clone(),
                            },
                            *fspan,
                        );
                        state.live.insert(
                            WriteKey::StructField(vid, vec![(sname.clone(), fname.clone())]),
                            HashSet::from([fwid]),
                        );
                    }
                } else {
                    self.analyze_expr(value, state);
                    let resolved = ty.clone().or_else(|| self.type_env.infer_expr_type(value));
                    if let Some(t) = resolved {
                        self.type_env.insert(name.clone(), t);
                    }
                    let vid = self.alloc_var(name.clone(), false, *span);
                    if let Some(top) = self.var_scopes.last_mut() {
                        top.insert(name.clone(), vid);
                    }
                    let wid = self.alloc_write(
                        WriteOrigin::LocalInit {
                            var_id: vid,
                            name: name.clone(),
                        },
                        *span,
                    );
                    state.live.insert(WriteKey::Local(vid), HashSet::from([wid]));
                }
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                match target {
                    Expr::Ident(name, _) => {
                        let vid = self.lookup_var(name);
                        if *op != AssignOp::Assign {
                            if let Some(v) = vid {
                                self.mark_var_read(v, state);
                            }
                        }
                        self.analyze_expr(value, state);
                        if let Some(v) = vid {
                            if self.inout_param_ids.contains(&v) {
                                self.ever_read_vars.insert(v);
                            }
                            // Mutating an index variable flushes live writes keyed by that index var.
                            self.flush_indexed_var_fields(v, state);
                            let wid = self.alloc_write(
                                WriteOrigin::LocalAssign {
                                    var_id: v,
                                    name: name.clone(),
                                },
                                *span,
                            );
                            state.live.insert(WriteKey::Local(v), HashSet::from([wid]));
                        }
                    }
                    _ => {
                        // Check user struct field assignment (direct `v.x = ...` or nested `r.pos.x = ...`)
                        if let Some((vid, var_name, path)) = self.resolve_struct_field_chain(target) {
                            if self.inout_param_ids.contains(&vid) {
                                self.ever_read_vars.insert(vid);
                            }
                            if *op != AssignOp::Assign {
                                self.mark_struct_path_read(vid, &path, state);
                            }
                            self.analyze_expr(value, state);
                            // Overwriting a struct field (e.g. `r.pos = ...`) also overwrites any live
                            // nested descendant writes under that prefix (e.g. `r.pos.x`).
                            state.live.retain(|k, _| {
                                !matches!(
                                    k,
                                    WriteKey::StructField(v, existing_path)
                                        if *v == vid
                                            && existing_path.len() >= path.len()
                                            && existing_path.starts_with(&path)
                                )
                            });
                            let (leaf_struct, leaf_field) = path.last().unwrap().clone();
                            let wid = self.alloc_write(
                                WriteOrigin::StructFieldAssign {
                                    var_id: vid,
                                    var_name,
                                    struct_name: leaf_struct,
                                    field: leaf_field,
                                },
                                *span,
                            );
                            state.live.insert(
                                WriteKey::StructField(vid, path),
                                HashSet::from([wid]),
                            );
                            return;
                        }

                        // Check fixed-size array element assignment (e.g., `arr[i] = val;`, `grid.cells[i] = val;`, `pts[i].x = 3.0;`)
                        if let Some(root_name) = root_ident_name(target) {
                            let root_ty = self.type_env.lookup(root_name).cloned();
                            if matches!(root_ty, Some(Type::Array(_, _) | Type::Slice(_)))
                                || matches!(&root_ty, Some(Type::Named(sn)) if self.structs.contains_key(sn))
                            {
                                // Collect all index expressions inside target without treating root array as read yet.
                                self.analyze_array_target_indices(target, state);
                                if *op != AssignOp::Assign {
                                    self.analyze_expr(target, state);
                                }
                                self.analyze_expr(value, state);
                                if let Some((vid, var_name, path)) =
                                    self.resolve_struct_prefix_before_index(target)
                                {
                                    if self.inout_param_ids.contains(&vid) {
                                        self.ever_read_vars.insert(vid);
                                    }
                                    let (leaf_struct, leaf_field) = path.last().unwrap().clone();
                                    let wid = self.alloc_write(
                                        WriteOrigin::StructFieldAssign {
                                            var_id: vid,
                                            var_name,
                                            struct_name: leaf_struct,
                                            field: leaf_field,
                                        },
                                        *span,
                                    );
                                    state
                                        .live
                                        .entry(WriteKey::StructField(vid, path))
                                        .or_default()
                                        .insert(wid);
                                } else if let Some(vid) = self.lookup_var(root_name) {
                                    if self.inout_param_ids.contains(&vid) {
                                        self.ever_read_vars.insert(vid);
                                    }
                                    let wid = self.alloc_write(
                                        WriteOrigin::LocalAssign {
                                            var_id: vid,
                                            name: root_name.to_string(),
                                        },
                                        *span,
                                    );
                                    state
                                        .live
                                        .entry(WriteKey::Local(vid))
                                        .or_default()
                                        .insert(wid);
                                }
                                return;
                            }
                        }

                        // Component field assignment (e.g., Position[0].x = ..., proj.vx = ..., Health.hp = ...)
                        self.analyze_target_indices(target, state);
                        let field_info = self.resolve_field_key(target);
                        if *op != AssignOp::Assign {
                            if let Some((comp, field, fkey)) = &field_info {
                                self.mark_field_read(comp, field, fkey.as_ref(), state);
                            }
                        }
                        self.analyze_expr(value, state);
                        if let Some((comp, field, fkey)) = field_info {
                            self.field_writes.push((comp.clone(), field.clone(), *span));
                            let wid = self.alloc_write(
                                WriteOrigin::FieldAssign {
                                    comp: comp.clone(),
                                    field: field.clone(),
                                },
                                *span,
                            );
                            if let Some(key) = fkey {
                                state.live.insert(WriteKey::Field(key), HashSet::from([wid]));
                            } else {
                                // Dynamic index: cannot prove overwrite, mark escaped for intra-proc check.
                                self.escaped_field_writes.insert(wid);
                            }
                        }
                    }
                }
            }
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                ..
            } => {
                self.analyze_expr(target, state);
                let mut then_state = state.clone();
                let mut else_state = state.clone();
                self.analyze_block(then_branch, &mut then_state);
                self.analyze_block(else_branch, &mut else_state);
                let mut merged = FlowState {
                    live: HashMap::new(),
                    diverged: true,
                };
                merged.merge(&then_state);
                merged.merge(&else_state);
                *state = merged;
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.analyze_expr(condition, state);
                let mut then_state = state.clone();
                self.analyze_block(then_branch, &mut then_state);

                let mut else_state = state.clone();
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.analyze_block(b, &mut else_state),
                        ElseBranch::If(nested) => self.analyze_stmt(nested, &mut else_state),
                    }
                }

                let mut merged = FlowState {
                    live: HashMap::new(),
                    diverged: true,
                };
                merged.merge(&then_state);
                merged.merge(&else_state);
                *state = merged;
            }
            Stmt::While {
                condition, body, ..
            } => {
                // Two-pass loop fixpoint so writes in one iteration feed reads in the next.
                let mut loop_entry = state.clone();
                for _ in 0..2 {
                    self.analyze_expr(condition, &mut loop_entry);
                    let mut body_state = loop_entry.clone();
                    self.analyze_block(body, &mut body_state);
                    loop_entry.merge(&body_state);
                }
                self.analyze_expr(condition, &mut loop_entry);
                *state = loop_entry;
            }
            Stmt::ForRange {
                var,
                var_span,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParallelFor {
                var,
                var_span,
                start,
                end,
                body,
                ..
            } => {
                self.analyze_expr(start, state);
                self.analyze_expr(end, state);
                let mut loop_entry = state.clone();
                let is_wildcard = matches!(stmt, Stmt::ForRange { .. }) && var == "_";
                self.var_scopes.push(HashMap::new());
                self.type_env.push_scope();
                if !is_wildcard {
                    let vid = self.alloc_var(var.clone(), false, *var_span);
                    if let Some(top) = self.var_scopes.last_mut() {
                        top.insert(var.clone(), vid);
                    }
                    self.type_env.insert(var.clone(), Type::Int);
                    if var.starts_with('_') {
                        self.ever_read_vars.insert(vid);
                    }
                }
                for _ in 0..2 {
                    let mut body_state = loop_entry.clone();
                    self.analyze_block(body, &mut body_state);
                    loop_entry.merge(&body_state);
                }
                self.type_env.pop_scope();
                if let Some(popped) = self.var_scopes.pop() {
                    for popped_vid in popped.into_values() {
                        loop_entry.live.remove(&WriteKey::Local(popped_vid));
                        loop_entry.live.retain(
                            |k, _| !matches!(k, WriteKey::StructField(v, _) if *v == popped_vid),
                        );
                    }
                }
                *state = loop_entry;
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.analyze_expr(scrutinee, state);
                let pre_match_live = state.live.clone();
                let mut merged = FlowState {
                    live: HashMap::new(),
                    diverged: true,
                };
                for arm in arms {
                    let mut arm_state = state.clone();
                    self.var_scopes.push(HashMap::new());
                    self.type_env.push_scope();
                    if let (Some(binding), Some(bspan)) = (&arm.binding, arm.binding_span) {
                        let vid = self.alloc_var(binding.clone(), false, bspan);
                        if let Some(top) = self.var_scopes.last_mut() {
                            top.insert(binding.clone(), vid);
                        }
                        if let Some(Some(payload_ty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                        {
                            self.type_env.insert(binding.clone(), payload_ty.clone());
                        }
                    }
                    for s in &arm.body.stmts {
                        if arm_state.diverged {
                            break;
                        }
                        self.analyze_stmt(s, &mut arm_state);
                    }
                    self.type_env.pop_scope();
                    if let Some(popped) = self.var_scopes.pop() {
                        for vid in popped.into_values() {
                            arm_state.live.remove(&WriteKey::Local(vid));
                            arm_state.live.retain(
                                |k, _| !matches!(k, WriteKey::StructField(v, _) if *v == vid),
                            );
                        }
                    }
                    merged.merge(&arm_state);
                }
                if !arms.is_empty() {
                    // Because Aware requires an initializer on every `let mut` declaration,
                    // initializing `let mut x = ...;` and assigning `x` in every non-diverging
                    // arm of an exhaustive `match` is not a dead-end write of the placeholder
                    // initializer (the arm assignments themselves remain tracked for liveness).
                    if !merged.diverged {
                        for (key, pre_wids) in &pre_match_live {
                            if !matches!(key, WriteKey::Local(_) | WriteKey::StructField(_, _)) {
                                continue;
                            }
                            let all_placeholder_inits = !pre_wids.is_empty()
                                && pre_wids.iter().all(|wid| {
                                    matches!(
                                        self.writes[wid.0].origin,
                                        WriteOrigin::LocalInit { .. }
                                            | WriteOrigin::StructFieldInit { .. }
                                    )
                                });
                            if all_placeholder_inits {
                                let overwritten_in_all_arms = merged
                                    .live
                                    .get(key)
                                    .is_some_and(|post_wids| {
                                        !post_wids.is_empty()
                                            && pre_wids.iter().all(|w| !post_wids.contains(w))
                                    });
                                if overwritten_in_all_arms {
                                    self.used_writes.extend(pre_wids.iter().copied());
                                }
                            }
                        }
                    }
                    *state = merged;
                }
            }
            Stmt::TryCatch {
                policy,
                try_block,
                catch_binding,
                catch_block,
                span,
                ..
            } => {
                let pre_state = state.clone();
                let mut try_state = state.clone();
                self.analyze_block(try_block, &mut try_state);

                if let Some(cb) = catch_block {
                    // Control may jump to catch from before or during try_block.
                    let mut catch_state = pre_state;
                    catch_state.merge(&try_state);
                    self.var_scopes.push(HashMap::new());
                    self.type_env.push_scope();
                    if let Some(binding) = catch_binding {
                        let vid = self.alloc_var(binding.clone(), false, *span);
                        if let Some(top) = self.var_scopes.last_mut() {
                            top.insert(binding.clone(), vid);
                        }
                        self.type_env.insert(binding.clone(), Type::String);
                    }
                    for s in &cb.stmts {
                        if catch_state.diverged {
                            break;
                        }
                        self.analyze_stmt(s, &mut catch_state);
                    }
                    self.type_env.pop_scope();
                    self.var_scopes.pop();

                    let mut merged = FlowState {
                        live: HashMap::new(),
                        diverged: true,
                    };
                    merged.merge(&try_state);
                    merged.merge(&catch_state);
                    *state = merged;
                } else if *policy == TryPolicy::Halt {
                    // Halt exits non-zero on fault, so normal continuation follows try_state.
                    *state = try_state;
                } else {
                    // Rollback / Clamp / Skip may continue after normal completion or policy recovery.
                    let mut merged = FlowState {
                        live: HashMap::new(),
                        diverged: true,
                    };
                    merged.merge(&pre_state);
                    merged.merge(&try_state);
                    *state = merged;
                }
            }
            Stmt::Brief { body, .. } => {
                let pre_brief_live = state.live.clone();
                self.analyze_block(body, state);
                // Because Aware requires an initializer on every `let mut` declaration and
                // `brief { ... }` introduces a lexical scope, initializing `let mut x = init;`
                // and assigning `x` inside `brief { ... }` is not a dead-end write of the
                // placeholder initializer (the assignment inside `brief` itself remains fully
                // tracked for liveness and dead-end checks).
                if !state.diverged {
                    for (key, pre_wids) in &pre_brief_live {
                        if !matches!(key, WriteKey::Local(_) | WriteKey::StructField(_, _)) {
                            continue;
                        }
                        let all_placeholder_inits = !pre_wids.is_empty()
                            && pre_wids.iter().all(|wid| {
                                matches!(
                                    self.writes[wid.0].origin,
                                    WriteOrigin::LocalInit { .. }
                                        | WriteOrigin::StructFieldInit { .. }
                                )
                            });
                        if all_placeholder_inits {
                            let overwritten_in_brief =
                                state.live.get(key).is_some_and(|post_wids| {
                                    !post_wids.is_empty()
                                        && pre_wids.iter().all(|w| !post_wids.contains(w))
                                });
                            if overwritten_in_brief {
                                self.used_writes.extend(pre_wids.iter().copied());
                            }
                        }
                    }
                }
            }
            Stmt::Loan { body, .. } => {
                self.analyze_block(body, state);
            }
            Stmt::Mock { bindings, body, .. } => {
                let mut stub_reads = BTreeSet::new();
                for b in bindings {
                    if let Some(reads) = self.effective_reads.get(&b.stub_fn) {
                        stub_reads.extend(reads.iter().cloned());
                    }
                }
                self.active_mock_reads.push(stub_reads);
                self.analyze_block(body, state);
                self.active_mock_reads.pop();
            }
            Stmt::Forall { params, body, .. } => {
                let mut loop_entry = state.clone();
                self.var_scopes.push(HashMap::new());
                self.type_env.push_scope();
                for p in params {
                    let resolved = self.type_env.resolve_type(&p.ty);
                    let vid = self.alloc_var_kind(p.name.clone(), true, true, p.span);
                    if let Some(top) = self.var_scopes.last_mut() {
                        top.insert(p.name.clone(), vid);
                    }
                    self.type_env.insert(p.name.clone(), resolved);
                    if p.name.starts_with('_') {
                        self.ever_read_vars.insert(vid);
                    }
                }
                for _ in 0..2 {
                    self.forall_return_states.push(Vec::new());
                    let mut body_state = loop_entry.clone();
                    self.analyze_block(body, &mut body_state);
                    let ret_states = self.forall_return_states.pop().unwrap_or_default();
                    loop_entry.merge(&body_state);
                    for mut rs in ret_states {
                        rs.diverged = false;
                        loop_entry.merge(&rs);
                    }
                }
                self.type_env.pop_scope();
                self.var_scopes.pop();
                // `return` inside `forall` exits only the property evaluation, never the enclosing function.
                loop_entry.diverged = state.diverged;
                *state = loop_entry;
            }
            Stmt::Return { value, .. } => {
                if let Some(e) = value {
                    self.analyze_expr(e, state);
                }
                if let Some(top_returns) = self.forall_return_states.last_mut() {
                    top_returns.push(state.clone());
                } else {
                    self.escape_live_fields(state);
                }
                state.diverged = true;
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {
                self.escape_live_fields(state);
            }
            Stmt::Fail { message, .. } => {
                if let Some(e) = message {
                    self.analyze_expr(e, state);
                }
                self.escape_live_fields(state);
                state.diverged = true;
            }
            Stmt::Expr { expr, .. } => {
                self.analyze_expr(expr, state);
            }
        }
    }

    fn analyze_target_indices(&mut self, target: &Expr, state: &mut FlowState) {
        match target {
            Expr::FieldAccess { object, .. } => {
                // If accessing `proj.vx = ...`, reading `proj` handle itself counts as using variable `proj`.
                if let Expr::Ident(name, _) = object.as_ref() {
                    if let Some(vid) = self.lookup_var(name) {
                        self.mark_var_read(vid, state);
                    }
                } else {
                    self.analyze_target_indices(object, state);
                }
            }
            Expr::Index { object, index, .. } => {
                self.analyze_target_indices(object, state);
                self.analyze_expr(index, state);
            }
            _ => {}
        }
    }

    fn analyze_expr(&mut self, expr: &Expr, state: &mut FlowState) {
        match expr {
            Expr::Ident(name, _) => {
                if let Some(vid) = self.lookup_var(name) {
                    self.mark_var_read(vid, state);
                    // Passing/returning a whole struct value escapes its currently live fields.
                    let mut escaped_fields: Vec<(String, String, WriteId)> = Vec::new();
                    for (k, wids) in &state.live {
                        if let WriteKey::StructField(v, path) = k {
                            if *v == vid {
                                if let Some((sname, fname)) = path.last() {
                                    for &wid in wids {
                                        escaped_fields.push((sname.clone(), fname.clone(), wid));
                                    }
                                }
                            }
                        }
                    }
                    for (sname, fname, wid) in escaped_fields {
                        self.escaped_struct_writes.insert(wid);
                        let span = self.writes[wid.0].span;
                        self.struct_field_writes.push((sname, fname, span));
                    }
                }
            }
            Expr::ArrayLit { elements, .. } => {
                for elem in elements {
                    self.analyze_expr(elem, state);
                }
            }
            Expr::ArrayRepeat { value, .. } | Expr::StrFrom { value, .. } => {
                self.analyze_expr(value, state);
            }
            Expr::StructLit { name, fields, .. } => {
                for (fname, fexpr, fspan) in fields {
                    self.analyze_expr(fexpr, state);
                    self.struct_field_writes
                        .push((name.clone(), fname.clone(), *fspan));
                }
            }
            Expr::FieldAccess { object, field, .. } => {
                // Check user struct field read first (local var, nested chain `r.pos.x`, or expression `logs.get(i).raw`)
                if let Some((vid, _, path)) = self.resolve_struct_field_chain(expr) {
                    self.mark_struct_path_read(vid, &path, state);
                    return;
                }
                if let Some(Type::Named(sname)) = self.type_env.infer_expr_type(object) {
                    if self.structs.contains_key(&sname) {
                        self.struct_field_reads.insert((sname, field.clone()));
                        self.analyze_expr(object, state);
                        return;
                    }
                }
                self.analyze_target_indices(expr, state);
                if let Some((comp, field, fkey)) = self.resolve_field_key(expr) {
                    self.mark_field_read(&comp, &field, fkey.as_ref(), state);
                } else {
                    self.analyze_expr(object, state);
                }
            }
            Expr::Index { object, index, .. } => {
                self.analyze_expr(object, state);
                self.analyze_expr(index, state);
            }
            Expr::Alive { target, .. } => {
                self.analyze_expr(target, state);
            }
            Expr::Unary { operand, .. } => {
                self.analyze_expr(operand, state);
            }
            Expr::Cast { expr, .. } => {
                self.analyze_expr(expr, state);
            }
            Expr::Binary { left, right, .. } => {
                self.analyze_expr(left, state);
                self.analyze_expr(right, state);
            }
            Expr::Call { callee, args, span } => {
                for arg in args {
                    self.analyze_expr(arg, state);
                }
                if let Expr::Ident(callee_name, _) = callee.as_ref() {
                    // Passing a place to an `inout` parameter may read & mutate its root binding/fields.
                    if let Some(callee_decl) = self.fn_decls.get(callee_name).copied() {
                        for (param, arg) in callee_decl.params.iter().zip(args.iter()) {
                            if param.mode == ParamMode::InOut {
                                if let Some(root) = root_ident_name(arg) {
                                    if let Some(vid) = self.lookup_var(root) {
                                        self.mark_var_read(vid, state);
                                        let mut escaped: Vec<WriteId> = Vec::new();
                                        for (k, wids) in &state.live {
                                            if matches!(k, WriteKey::StructField(v, _) if *v == vid) {
                                                escaped.extend(wids.iter().copied());
                                            }
                                        }
                                        for wid in escaped {
                                            self.used_writes.insert(wid);
                                            self.escaped_struct_writes.insert(wid);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Any component read by the callee (or active mock stubs) consumes live writes to that component.
                    if let Some(read_comps) = self.effective_reads.get(callee_name) {
                        for (k, wids) in &state.live {
                            if let WriteKey::Field(fk) = k {
                                if read_comps.contains(fk.component()) {
                                    self.used_writes.extend(wids.iter().copied());
                                }
                            }
                        }
                    }
                    if !self.active_mock_reads.is_empty() {
                        for (k, wids) in &state.live {
                            if let WriteKey::Field(fk) = k {
                                if self
                                    .active_mock_reads
                                    .iter()
                                    .any(|set| set.contains(fk.component()))
                                {
                                    self.used_writes.extend(wids.iter().copied());
                                }
                            }
                        }
                    }
                } else if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                    if field == "copy"
                        && matches!(self.type_env.infer_expr_type(object), Some(Type::FixedStr(_)))
                    {
                        // Mutating `dst.copy(src)` writes to `dst` (local, struct field, array elem, or comp field).
                        if let Expr::Ident(var_name, _) = object.as_ref() {
                            if let Some(vid) = self.lookup_var(var_name) {
                                let wid = self.alloc_write(
                                    WriteOrigin::LocalAssign {
                                        var_id: vid,
                                        name: var_name.clone(),
                                    },
                                    *span,
                                );
                                state.live.insert(WriteKey::Local(vid), HashSet::from([wid]));
                            }
                        } else if let Some((vid, var_name, path)) =
                            self.resolve_struct_field_chain(object)
                        {
                            let (leaf_struct, leaf_field) = path.last().unwrap().clone();
                            let wid = self.alloc_write(
                                WriteOrigin::StructFieldAssign {
                                    var_id: vid,
                                    var_name,
                                    struct_name: leaf_struct,
                                    field: leaf_field,
                                },
                                *span,
                            );
                            state
                                .live
                                .insert(WriteKey::StructField(vid, path), HashSet::from([wid]));
                        } else if let Some((comp, f, fkey)) = self.resolve_field_key(object) {
                            self.analyze_target_indices(object, state);
                            self.field_writes.push((comp.clone(), f.clone(), *span));
                            let wid = self.alloc_write(
                                WriteOrigin::FieldAssign { comp, field: f },
                                *span,
                            );
                            if let Some(key) = fkey {
                                state.live.insert(WriteKey::Field(key), HashSet::from([wid]));
                            } else {
                                self.escaped_field_writes.insert(wid);
                            }
                        } else if let Some(root_name) = root_ident_name(object) {
                            self.analyze_array_target_indices(object, state);
                            if let Some(vid) = self.lookup_var(root_name) {
                                if self.inout_param_ids.contains(&vid) {
                                    self.ever_read_vars.insert(vid);
                                }
                                let wid = self.alloc_write(
                                    WriteOrigin::LocalAssign {
                                        var_id: vid,
                                        name: root_name.to_string(),
                                    },
                                    *span,
                                );
                                state
                                    .live
                                    .entry(WriteKey::Local(vid))
                                    .or_default()
                                    .insert(wid);
                            }
                        }
                        return;
                    }
                    if let Expr::Ident(name, _) = object.as_ref() {
                        if self.components.contains(name) && (field == "spawn" || field == "tick") {
                            if field == "tick" {
                                for (k, wids) in &state.live {
                                    if let WriteKey::Field(fk) = k {
                                        if fk.component() == name {
                                            self.used_writes.extend(wids.iter().copied());
                                        }
                                    }
                                }
                            }
                            return;
                        }
                        if matches!(self.type_env.lookup(name), Some(Type::List(_))) {
                            if let Some(vid) = self.lookup_var(name) {
                                match field.as_str() {
                                    "push" | "set" => {
                                        self.mutated_list_vars.insert(vid);
                                        let wid = self.alloc_write(
                                            WriteOrigin::ListMut {
                                                var_id: vid,
                                                name: name.clone(),
                                                method: field.clone(),
                                            },
                                            *span,
                                        );
                                        state
                                            .live
                                            .entry(WriteKey::Local(vid))
                                            .or_default()
                                            .insert(wid);
                                    }
                                    "clear" => {
                                        self.mutated_list_vars.insert(vid);
                                        let wid = self.alloc_write(
                                            WriteOrigin::ListMut {
                                                var_id: vid,
                                                name: name.clone(),
                                                method: field.clone(),
                                            },
                                            *span,
                                        );
                                        state.live.insert(WriteKey::Local(vid), HashSet::from([wid]));
                                    }
                                    "get" | "len" => {
                                        self.mark_var_read(vid, state);
                                    }
                                    _ => {
                                        self.mark_var_read(vid, state);
                                    }
                                }
                            }
                            return;
                        }
                    }
                    self.analyze_expr(callee, state);
                } else {
                    self.analyze_expr(callee, state);
                }
            }
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StringLit(_, _)
            | Expr::Path { .. }
            | Expr::ListNew { .. } => {}
        }
    }

    fn mark_var_read(&mut self, vid: VarId, state: &FlowState) {
        self.ever_read_vars.insert(vid);
        if let Some(wids) = state.live.get(&WriteKey::Local(vid)) {
            self.used_writes.extend(wids.iter().copied());
        }
    }

    fn analyze_array_target_indices(&mut self, target: &Expr, state: &mut FlowState) {
        match target {
            Expr::Index { object, index, .. } => {
                self.analyze_array_target_indices(object, state);
                self.analyze_expr(index, state);
            }
            Expr::FieldAccess { object, .. } => {
                self.analyze_array_target_indices(object, state);
            }
            _ => {}
        }
    }

    fn resolve_struct_prefix_before_index(
        &self,
        expr: &Expr,
    ) -> Option<(VarId, String, Vec<(String, String)>)> {
        match expr {
            Expr::Index { object, .. } => self
                .resolve_struct_field_chain(object)
                .or_else(|| self.resolve_struct_prefix_before_index(object)),
            Expr::FieldAccess { object, .. } => self.resolve_struct_prefix_before_index(object),
            _ => None,
        }
    }

    fn resolve_struct_field_chain(
        &self,
        expr: &Expr,
    ) -> Option<(VarId, String, Vec<(String, String)>)> {
        let mut rev_fields: Vec<String> = Vec::new();
        let mut cur = expr;
        while let Expr::FieldAccess { object, field, .. } = cur {
            rev_fields.push(field.clone());
            cur = object.as_ref();
        }
        if rev_fields.is_empty() {
            return None;
        }
        let Expr::Ident(root_name, _) = cur else {
            return None;
        };
        let vid = self.lookup_var(root_name)?;
        let Some(mut cur_ty) = self.type_env.lookup(root_name).cloned() else {
            return None;
        };
        rev_fields.reverse();
        let mut chain = Vec::with_capacity(rev_fields.len());
        for fname in rev_fields {
            let Type::Named(sname) = cur_ty else {
                return None;
            };
            if !self.structs.contains_key(&sname) {
                return None;
            }
            let next_ty = self
                .type_env
                .struct_field_types
                .get(&(sname.clone(), fname.clone()))
                .cloned();
            chain.push((sname, fname));
            if let Some(nt) = next_ty {
                cur_ty = nt;
            } else {
                break;
            }
        }
        if chain.is_empty() {
            None
        } else {
            Some((vid, root_name.clone(), chain))
        }
    }

    fn mark_struct_path_read(
        &mut self,
        vid: VarId,
        path: &[(String, String)],
        state: &FlowState,
    ) {
        self.ever_read_vars.insert(vid);
        if let Some(wids) = state.live.get(&WriteKey::Local(vid)) {
            self.used_writes.extend(wids.iter().copied());
        }
        for (sname, fname) in path {
            self.struct_field_reads.insert((sname.clone(), fname.clone()));
        }
        for (k, wids) in &state.live {
            if let WriteKey::StructField(v, k_path) = k {
                if *v == vid && (path.starts_with(k_path) || k_path.starts_with(path)) {
                    self.used_writes.extend(wids.iter().copied());
                }
            }
        }
    }

    fn mark_field_read(
        &mut self,
        comp: &str,
        field: &str,
        specific_key: Option<&FieldKey>,
        state: &FlowState,
    ) {
        self.field_reads.insert((comp.to_string(), field.to_string()));
        if let Some(key) = specific_key {
            if let Some(wids) = state.live.get(&WriteKey::Field(key.clone())) {
                self.used_writes.extend(wids.iter().copied());
            }
        } else {
            // Dynamic index read could alias any live write to `(comp, field)`.
            for (k, wids) in &state.live {
                if let WriteKey::Field(fk) = k {
                    if fk.component() == comp && fk.field() == field {
                        self.used_writes.extend(wids.iter().copied());
                    }
                }
            }
        }
    }

    fn flush_indexed_var_fields(&mut self, vid: VarId, state: &mut FlowState) {
        let keys_to_flush: Vec<WriteKey> = state
            .live
            .keys()
            .filter(|k| matches!(k, WriteKey::Field(fk) if fk.uses_index_var(vid)))
            .cloned()
            .collect();
        for k in keys_to_flush {
            if let Some(wids) = state.live.remove(&k) {
                self.escaped_field_writes.extend(wids);
            }
        }
    }

    fn resolve_field_key(&self, expr: &Expr) -> Option<(String, String, Option<FieldKey>)> {
        let Expr::FieldAccess { object, field, .. } = expr else {
            return None;
        };
        match object.as_ref() {
            Expr::Ident(name, _) => {
                if self.components.contains(name) {
                    Some((
                        name.clone(),
                        field.clone(),
                        Some(FieldKey::Whole(name.clone(), field.clone())),
                    ))
                } else if let Some(Type::Named(ty_name)) = self.type_env.lookup(name) {
                    if self.components.contains(ty_name) {
                        let fkey = self
                            .lookup_var(name)
                            .map(|vid| FieldKey::VarField(vid, ty_name.clone(), field.clone()));
                        Some((ty_name.clone(), field.clone(), fkey))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            Expr::Index {
                object: arr,
                index,
                ..
            } => {
                if let Expr::Ident(comp_name, _) = arr.as_ref() {
                    if self.components.contains(comp_name) {
                        let fkey = match index.as_ref() {
                            Expr::IntLit(i, _) => {
                                Some(FieldKey::IndexedConst(comp_name.clone(), *i, field.clone()))
                            }
                            Expr::Ident(idx_var, _) => self.lookup_var(idx_var).map(|vid| {
                                FieldKey::IndexedVar(comp_name.clone(), vid, field.clone())
                            }),
                            _ => None,
                        };
                        return Some((comp_name.clone(), field.clone(), fkey));
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn collect_errors(
        &self,
        file: &str,
        intra_dead_field_spans: &mut HashSet<Span>,
    ) -> Vec<AuditError> {
        let mut errors = Vec::new();
        let mut unread_vars = HashSet::new();

        for (idx, var) in self.vars.iter().enumerate() {
            let vid = VarId(idx);
            if !self.ever_read_vars.contains(&vid) {
                unread_vars.insert(vid);
                if var.name.starts_with("__") {
                    continue;
                }
                let fn_disp = demangle_mod_symbol(&self.func.name);
                if self.mutated_list_vars.contains(&vid) {
                    errors.push(AuditError {
                        rule: AuditRule::UnreadOrDeadWrite,
                        file: file.to_string(),
                        span: Some(var.span),
                        message: format!(
                            "dead-end write-only list '{}' in function '{fn_disp}': elements were written but '.get()' or '.len()' is never read",
                            var.name
                        ),
                        help: Some(format!(
                            "read '{}' via '.get(...)' or '.len()', or remove the unused list",
                            var.name
                        )),
                    });
                } else {
                    let kind = if var.is_forall_param {
                        "forall parameter"
                    } else if var.is_param {
                        "parameter"
                    } else {
                        "variable"
                    };
                    let help = if var.is_forall_param {
                        format!(
                            "use '{}' inside the 'forall' body, or rename it to '__{}' if intentionally unused",
                            var.name, var.name
                        )
                    } else {
                        format!(
                            "read '{}' in '{fn_disp}', remove it, or rename it to '__{}' if intentionally unused",
                            var.name, var.name
                        )
                    };
                    errors.push(AuditError {
                        rule: AuditRule::UnreadOrDeadWrite,
                        file: file.to_string(),
                        span: Some(var.span),
                        message: format!("unread {kind} '{}' in function '{fn_disp}'", var.name),
                        help: Some(help),
                    });
                }
            }
        }

        for (idx, rec) in self.writes.iter().enumerate() {
            let wid = WriteId(idx);
            if self.used_writes.contains(&wid) {
                continue;
            }
            match &rec.origin {
                WriteOrigin::LocalInit { var_id, name } => {
                    if !unread_vars.contains(var_id) {
                        errors.push(AuditError {
                            rule: AuditRule::UnreadOrDeadWrite,
                            file: file.to_string(),
                            span: Some(rec.span),
                            message: format!(
                                "dead-end write to variable '{name}': initial value is overwritten before being read"
                            ),
                            help: Some(format!(
                                "read '{name}' before overwriting it or initialize it directly with the later value"
                            )),
                        });
                    }
                }
                WriteOrigin::LocalAssign { var_id, name } => {
                    if !unread_vars.contains(var_id) {
                        errors.push(AuditError {
                            rule: AuditRule::UnreadOrDeadWrite,
                            file: file.to_string(),
                            span: Some(rec.span),
                            message: format!(
                                "dead-end write to variable '{name}': assigned value is never read before being overwritten or exiting scope"
                            ),
                            help: Some(format!(
                                "read '{name}' after assigning to it or remove the redundant assignment"
                            )),
                        });
                    }
                }
                WriteOrigin::ListMut {
                    var_id,
                    name,
                    method,
                } => {
                    if !unread_vars.contains(var_id) {
                        errors.push(AuditError {
                            rule: AuditRule::UnreadOrDeadWrite,
                            file: file.to_string(),
                            span: Some(rec.span),
                            message: format!(
                                "dead-end write to list '{name}': '.{method}()' mutation is never read before being cleared or exiting scope"
                            ),
                            help: Some(format!(
                                "read '{name}' via '.get(...)' or '.len()' before clearing or exiting scope"
                            )),
                        });
                    }
                }
                WriteOrigin::StructFieldInit {
                    var_id,
                    var_name,
                    struct_name,
                    field,
                } => {
                    if !unread_vars.contains(var_id) && !self.escaped_struct_writes.contains(&wid) {
                        intra_dead_field_spans.insert(rec.span);
                        errors.push(AuditError {
                            rule: AuditRule::UnreadOrDeadWrite,
                            file: file.to_string(),
                            span: Some(rec.span),
                            message: format!(
                                "dead-end / unread struct field '{}.{field}' on '{var_name}': initial value is never read",
                                demangle_mod_symbol(struct_name)
                            ),
                            help: None,
                        });
                    }
                }
                WriteOrigin::StructFieldAssign {
                    var_id,
                    var_name,
                    struct_name,
                    field,
                } => {
                    if !unread_vars.contains(var_id) && !self.escaped_struct_writes.contains(&wid) {
                        intra_dead_field_spans.insert(rec.span);
                        errors.push(AuditError {
                            rule: AuditRule::UnreadOrDeadWrite,
                            file: file.to_string(),
                            span: Some(rec.span),
                            message: format!(
                                "dead-end write to struct field '{}.{field}' on '{var_name}': value is never read before being overwritten or exiting scope",
                                demangle_mod_symbol(struct_name)
                            ),
                            help: None,
                        });
                    }
                }
                WriteOrigin::FieldAssign { comp, field } => {
                    if !self.escaped_field_writes.contains(&wid) {
                        intra_dead_field_spans.insert(rec.span);
                        errors.push(AuditError {
                            rule: AuditRule::UnreadOrDeadWrite,
                            file: file.to_string(),
                            span: Some(rec.span),
                            message: format!(
                                "dead-end write to component field '{comp}.{field}': overwritten before being read"
                            ),
                            help: None,
                        });
                    }
                }
            }
        }

        errors
    }
}

fn format_fn_sig(name: &str, decl: &FnDecl, env: &TypeEnv) -> String {
    let params = decl
        .params
        .iter()
        .map(|p| {
            let ty = env.resolve_type(&p.ty);
            match p.mode {
                ParamMode::Value => format!("{}: {ty}", p.name),
                ParamMode::In => format!("in {}: {ty}", p.name),
                ParamMode::InOut => format!("inout {}: {ty}", p.name),
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("fn {name}({params}) -> {}", env.resolve_type(&decl.return_type))
}

fn collect_raw_calls_in_block(block: &Block, calls: &mut Vec<(String, Span)>) {
    for stmt in &block.stmts {
        collect_raw_calls_in_stmt(stmt, calls);
    }
}

fn collect_raw_calls_in_stmt(stmt: &Stmt, calls: &mut Vec<(String, Span)>) {
    match stmt {
        Stmt::Let { value, .. } => collect_raw_calls_in_expr(value, calls),
        Stmt::Assign { target, value, .. } => {
            collect_raw_calls_in_expr(target, calls);
            collect_raw_calls_in_expr(value, calls);
        }
        Stmt::IfAlive {
            target,
            then_branch,
            else_branch,
            ..
        } => {
            collect_raw_calls_in_expr(target, calls);
            collect_raw_calls_in_block(then_branch, calls);
            collect_raw_calls_in_block(else_branch, calls);
        }
        Stmt::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            collect_raw_calls_in_expr(condition, calls);
            collect_raw_calls_in_block(then_branch, calls);
            if let Some(eb) = else_branch {
                match eb {
                    ElseBranch::Block(b) => collect_raw_calls_in_block(b, calls),
                    ElseBranch::If(nested) => collect_raw_calls_in_stmt(nested, calls),
                }
            }
        }
        Stmt::While {
            condition, body, ..
        } => {
            collect_raw_calls_in_expr(condition, calls);
            collect_raw_calls_in_block(body, calls);
        }
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParallelFor {
            start, end, body, ..
        } => {
            collect_raw_calls_in_expr(start, calls);
            collect_raw_calls_in_expr(end, calls);
            collect_raw_calls_in_block(body, calls);
        }
        Stmt::Match {
            scrutinee, arms, ..
        } => {
            collect_raw_calls_in_expr(scrutinee, calls);
            for arm in arms {
                collect_raw_calls_in_block(&arm.body, calls);
            }
        }
        Stmt::TryCatch {
            try_block,
            catch_block,
            ..
        } => {
            collect_raw_calls_in_block(try_block, calls);
            if let Some(cb) = catch_block {
                collect_raw_calls_in_block(cb, calls);
            }
        }
        Stmt::Brief { body, .. } | Stmt::Loan { body, .. } => {
            collect_raw_calls_in_block(body, calls)
        }
        Stmt::Mock { bindings, body, .. } => {
            for b in bindings {
                calls.push((b.stub_fn.clone(), b.stub_span));
            }
            collect_raw_calls_in_block(body, calls);
        }
        Stmt::Forall { body, .. } => collect_raw_calls_in_block(body, calls),
        Stmt::Return { value, .. } => {
            if let Some(e) = value {
                collect_raw_calls_in_expr(e, calls);
            }
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
        Stmt::Fail { message, .. } => {
            if let Some(e) = message {
                collect_raw_calls_in_expr(e, calls);
            }
        }
        Stmt::Expr { expr, .. } => collect_raw_calls_in_expr(expr, calls),
    }
}

fn collect_raw_calls_in_expr(expr: &Expr, calls: &mut Vec<(String, Span)>) {
    match expr {
        Expr::Call { callee, args, span } => {
            if let Expr::Ident(name, _) = callee.as_ref() {
                calls.push((name.clone(), *span));
            } else {
                collect_raw_calls_in_expr(callee, calls);
            }
            for arg in args {
                collect_raw_calls_in_expr(arg, calls);
            }
        }
        Expr::FieldAccess { object, .. } => collect_raw_calls_in_expr(object, calls),
        Expr::Index { object, index, .. } => {
            collect_raw_calls_in_expr(object, calls);
            collect_raw_calls_in_expr(index, calls);
        }
        Expr::Alive { target, .. } => collect_raw_calls_in_expr(target, calls),
        Expr::Unary { operand, .. } => collect_raw_calls_in_expr(operand, calls),
        Expr::Cast { expr, .. } => collect_raw_calls_in_expr(expr, calls),
        Expr::Binary { left, right, .. } => {
            collect_raw_calls_in_expr(left, calls);
            collect_raw_calls_in_expr(right, calls);
        }
        Expr::ArrayLit { elements, .. } => {
            for elem in elements {
                collect_raw_calls_in_expr(elem, calls);
            }
        }
        Expr::ArrayRepeat { value, .. } | Expr::StrFrom { value, .. } => {
            collect_raw_calls_in_expr(value, calls)
        }
        Expr::StructLit { fields, .. } => {
            for (_, val, _) in fields {
                collect_raw_calls_in_expr(val, calls);
            }
        }
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StringLit(_, _)
        | Expr::ListNew { .. }
        | Expr::Path { .. }
        | Expr::Ident(_, _) => {}
    }
}

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256 (for bridge.lock integrity verification)
// ============================================================================

pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

// ============================================================================
// Stage 3 Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> Program {
        let tokens = Lexer::new(src).tokenize().expect("lex should succeed");
        Parser::new(tokens)
            .parse_program()
            .expect("parse should succeed")
    }

    fn sample_bridge() -> (BridgeLock, Vec<(String, Program)>) {
        let bridge_src = r#"
            extern fn aware_rt_log(tag: String, code: Int) -> Int;

            fn os_log(tag: String, code: Int) -> Int {
                let rc: Int = aware_rt_log(tag, code);
                return rc;
            }
        "#;
        let hash = sha256_hex(bridge_src.as_bytes());
        let lock_text = format!(
            "file os_bridge/io.aware sha256={hash}\nexport os_log from os_bridge/io.aware r=[] w=[OsConsole]\n"
        );
        let lock = BridgeLock::parse(&lock_text).expect("bridge.lock should parse");
        let bridge_prog = parse(bridge_src);
        (lock, vec![("os_bridge/io.aware".to_string(), bridge_prog)])
    }

    #[test]
    fn sha256_matches_standard_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn passes_fully_valid_program() {
        let (lock, bridge_mods) = sample_bridge();
        let src = r#"
            comp Position {
                x: Float,
            }

            comp Health {
                hp: Int,
            }

            lease comp Projectile {
                vx: Float,
                damage: Int,
            }

            fn advance(proj: Projectile, dt: Float) -> Bool r [Position, Projectile] w [Position, Projectile, OsConsole] {
                let mut hit: Bool = false;
                if alive(proj) {
                    Position[0].x = Position[0].x + proj.vx * dt;
                    proj.vx = proj.vx * 0.95;
                    hit = proj.damage > 0;
                } else {
                    os_log("expired", 0);
                }
                return hit;
            }

            fn take_damage(id: Int, dmg: Int) -> Int r [Health] w [Health] {
                try clamp (Health) {
                    Health[id].hp = Health[id].hp - dmg;
                }
                return Health[id].hp;
            }

            fn main(proj: Projectile) -> Int r [Position, Health, Projectile] w [Position, Health, Projectile, OsConsole] {
                let hit: Bool = advance(proj, 0.016);
                let mut hp: Int = 100;
                if hit {
                    hp = take_damage(0, 25);
                }
                let rc: Int = os_log("done", hp);
                return rc;
            }
        "#;

        let prog = parse(src);
        let res = audit_in_memory("game/sim.aware", &prog, Some(&lock), &bridge_mods);
        assert!(res.is_ok(), "expected clean audit, got: {res:?}");
    }

    // --- Rule 1: Orphan Functions ---

    #[test]
    fn rule1_flags_orphan_function() {
        let src = r#"
            fn unused_helper(x: Int) -> Int r [] w [] {
                return x + 1;
            }

            fn main() -> Int r [] w [] {
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.rule == AuditRule::OrphanFunction && e.message.contains("unused_helper")),
            "expected orphan function error, got: {errs:?}"
        );
    }

    // --- Rule 2: Unread Variables & Dead-End Writes ---

    #[test]
    fn rule2_flags_unread_variable() {
        let src = r#"
            fn main() -> Int r [] w [] {
                let secret: Int = 42;
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite && e.message.contains("unread variable 'secret'")
            }),
            "expected unread variable error, got: {errs:?}"
        );
    }

    #[test]
    fn rule2_flags_dead_end_overwrite_and_exit_write() {
        let src = r#"
            fn main() -> Int r [] w [] {
                let mut x: Int = 10;
                x = 20;
                let out: Int = x;
                x = 30;
                return out;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        let dead_writes: Vec<_> = errs
            .iter()
            .filter(|e| e.rule == AuditRule::UnreadOrDeadWrite)
            .collect();
        assert_eq!(
            dead_writes.len(),
            2,
            "expected 2 dead-end writes (initial 10 overwritten, final 30 unread at exit), got: {dead_writes:?}"
        );
    }

    #[test]
    fn rule2_flags_dead_end_component_field_overwrite() {
        let src = r#"
            comp Position {
                x: Float,
            }

            fn main() -> Float r [Position] w [Position] {
                Position[0].x = 1.0;
                Position[0].x = 2.0;
                return Position[0].x;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite
                    && e.message.contains("Position.x")
                    && e.message.contains("overwritten before being read")
            }),
            "expected dead-end component field overwrite error, got: {errs:?}"
        );
    }

    #[test]
    fn rule2_flags_global_never_read_component_field() {
        let src = r#"
            comp Position {
                x: Float,
            }

            fn main() -> Int r [] w [Position] {
                Position[0].x = 42.0;
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite
                    && e.message.contains("Position.x")
                    && e.message.contains("never read anywhere")
            }),
            "expected global dead-end component field write error, got: {errs:?}"
        );
    }

    // --- Rule 3: Explicit r / w Contracts ---

    #[test]
    fn rule3_flags_undeclared_direct_and_transitive_contracts() {
        let src = r#"
            comp Position {
                x: Float,
            }

            fn bad_direct() -> Float r [] w [] {
                Position[0].x = Position[0].x + 1.0;
                return Position[0].x;
            }

            fn main() -> Float r [] w [] {
                let v: Float = bad_direct();
                return v;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("bad_direct")
                    && e.message.contains("reads component 'Position'")
            }),
            "expected direct r [Position] error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("bad_direct")
                    && e.message.contains("writes component 'Position'")
            }),
            "expected direct w [Position] error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("main")
                    && e.message.contains("r [Position]")
            }),
            "expected transitive r [Position] error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("main")
                    && e.message.contains("w [Position]")
            }),
            "expected transitive w [Position] error, got: {errs:?}"
        );
    }

    #[test]
    fn rule3_flags_missing_w_clause_when_only_r_declared() {
        let src = r#"
            fn main() -> Int r [] {
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("must declare explicit 'r [...]' and 'w [...]'")
            }),
            "expected missing w [...] error, got: {errs:?}"
        );
    }

    // --- Rule 4: Two-Zone OS Bridge & bridge.lock ---

    #[test]
    fn rule4_flags_extern_outside_os_bridge() {
        let (lock, bridge_mods) = sample_bridge();
        let src = r#"
            extern fn raw_syscall(n: Int) -> Int;

            fn main() -> Int r [] w [] {
                let res: Int = raw_syscall(1);
                return res;
            }
        "#;
        let errs =
            audit_in_memory("game/sim.aware", &parse(src), Some(&lock), &bridge_mods).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.rule == AuditRule::OsBridge && e.message.contains("extern fn raw_syscall")),
            "expected Rule 4 extern error, got: {errs:?}"
        );
    }

    #[test]
    fn rule4_flags_core_calling_bridge_without_required_permissions() {
        let (lock, bridge_mods) = sample_bridge();
        let src = r#"
            fn main() -> Int r [] w [] {
                let rc: Int = os_log("hi", 1);
                return rc;
            }
        "#;
        let errs =
            audit_in_memory("game/sim.aware", &parse(src), Some(&lock), &bridge_mods).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::OsBridge
                    && e.message.contains("os_log")
                    && e.message.contains("OsConsole")
            }),
            "expected Rule 4 missing bridge permission error, got: {errs:?}"
        );
    }

    #[test]
    fn rule4_flags_os_bridge_calling_outward_to_game() {
        let bad_bridge = r#"
            extern fn aware_rt_log(tag: String, code: Int) -> Int;

            fn os_log(tag: String, code: Int) -> Int {
                let rc: Int = aware_rt_log(tag, code);
                game_callback(rc);
                return rc;
            }
        "#;
        let hash = sha256_hex(bad_bridge.as_bytes());
        let lock_text = format!(
            "file os_bridge/io.aware sha256={hash}\nexport os_log from os_bridge/io.aware r=[] w=[OsConsole]\n"
        );
        let lock = BridgeLock::parse(&lock_text).unwrap();
        let bprog = parse(bad_bridge);

        let errs = audit_in_memory(
            "os_bridge/io.aware",
            &bprog,
            Some(&lock),
            &[("os_bridge/io.aware".to_string(), bprog.clone())],
        )
        .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::OsBridge
                    && e.message.contains("game_callback")
                    && e.message.contains("inward-only")
            }),
            "expected inward-only bridge violation, got: {errs:?}"
        );
    }

    // --- Rule 5: Component-Scoped try <policy> (...) ---

    #[test]
    fn rule5_flags_mixed_component_try_and_noop_catch() {
        let src = r#"
            comp Health {
                hp: Int,
            }

            comp Position {
                x: Float,
            }

            fn main() -> Int r [Health, Position] w [Health, Position] {
                try rollback (Health) {
                    Health[0].hp = Health[0].hp - 10;
                    Position[0].x = Position[0].x + 1.0;
                } catch {
                    let note: Int = 1;
                    let dummy: Int = note;
                    let _keep: Int = dummy;
                }
                return Health[0].hp;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TryCatchPurity
                    && e.message.contains("try rollback (Health)")
                    && e.message.contains("Position")
            }),
            "expected mixed-component try error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TryCatchPurity
                    && e.message.contains("'catch' block")
                    && e.message.contains("must mutate/recover")
            }),
            "expected missing catch recovery error, got: {errs:?}"
        );
    }

    #[test]
    fn rule5_flags_empty_catch_block_and_includes_line_numbers() {
        let src = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                try rollback (Health) {
                    Health[0].hp = Health[0].hp - 1;
                } catch {
                }
                return Health[0].hp;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        let catch_err = errs
            .iter()
            .find(|e| e.rule == AuditRule::TryCatchPurity && e.message.contains("cannot be empty"))
            .expect("expected empty catch block error");
        let rendered = catch_err.to_string();
        assert!(
            rendered.contains("game/sim.aware:9:"),
            "expected line-numbered diagnostic, got: {rendered}"
        );
    }

    #[test]
    fn rule5_multi_component_try_validates_usage_and_enclosing_rw_contract() {
        // 1. Valid multi-component try without catch block
        let ok_src = r#"
            comp Health { hp: Int, }
            comp Position { x: Float, }

            fn main() -> Int r [Health, Position] w [Health, Position] {
                Health[0].hp = 100;
                Position[0].x = 5.0;
                try rollback (Health, Position) {
                    Health[0].hp = Health[0].hp - 20;
                    Position[0].x = Position[0].x + 2.0;
                }
                if (Position[0].x > 0.0) {
                    return Health[0].hp;
                }
                return 0;
            }
        "#;
        audit_in_memory("game/try_multi_ok.aware", &parse(ok_src), None, &[])
            .expect("valid multi-component try rollback without catch should pass");

        // 2. Unused component listed in try + component missing from enclosing fn r/w
        let bad_src = r#"
            comp Health { hp: Int, }
            comp Position { x: Float, }

            fn main() -> Int r [Health] w [Health] {
                Health[0].hp = 100;
                try skip (Health, Position) {
                    Health[0].hp = Health[0].hp - 5;
                }
                return Health[0].hp;
            }
        "#;
        let errs = audit_in_memory("game/try_multi_bad.aware", &parse(bad_src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TryCatchPurity
                    && e.message.contains("Position")
                    && e.message.contains("never used")
            }),
            "expected unused component error in try, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TryCatchPurity
                    && e.message.contains("Position")
                    && e.message.contains("not permitted by its 'r [...]' or 'w [...]' signature")
            }),
            "expected enclosing r/w signature error in try, got: {errs:?}"
        );
    }

    // --- Rule 6: Mandatory alive() Guards ---

    #[test]
    fn rule6_flags_unguarded_lease_access_and_else_branch_access() {
        let src = r#"
            lease comp Projectile {
                vx: Float,
            }

            fn main(proj: Projectile) -> Float r [Projectile] w [Projectile] {
                let direct: Float = proj.vx;
                if alive(proj) {
                    proj.vx = direct * 0.5;
                } else {
                    proj.vx = 0.0;
                }
                return direct;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        let alive_errs: Vec<_> = errs
            .iter()
            .filter(|e| e.rule == AuditRule::MandatoryAliveGuard)
            .collect();
        assert_eq!(
            alive_errs.len(),
            2,
            "expected 2 Rule 6 errors (before if alive, and inside else branch), got: {alive_errs:?}"
        );
    }

    #[test]
    fn rule6_rejects_raw_lease_handle_in_if_and_while_without_alive() {
        let src = r#"
            lease comp Projectile {
                vx: Float,
            }

            fn main(proj: Projectile) -> Int r [Projectile] w [Projectile] {
                let mut count: Int = 0;
                if (proj) {
                    count += 1;
                }
                while (proj) {
                    count += 1;
                }
                if (!proj || count < 0) {
                    count += 1;
                }
                return count;
            }
        "#;
        let errs = audit_in_memory("game/sim.aware", &parse(src), None, &[]).unwrap_err();
        let alive_errs: Vec<_> = errs
            .iter()
            .filter(|e| {
                e.rule == AuditRule::MandatoryAliveGuard
                    && e.message.contains("cannot be used directly")
            })
            .collect();
        assert_eq!(
            alive_errs.len(),
            3,
            "expected 3 Rule 6 errors (if(proj), while(proj), !proj), got: {alive_errs:?}"
        );
    }

    #[test]
    fn audits_while_loops_and_if_else_branches_for_liveness_contracts_and_try_purity() {
        // 1. Valid loop over multiple packed SoA slots with all comparison & logical operators
        let valid_src = r#"
            comp Position {
                x: Float,
            }

            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Position, Health] w [Position, Health] {
                let mut i: Int = 0;
                while (i < 4) {
                    Position[i].x = 0.0;
                    Health[i].hp = 10 + i * 5;
                    i += 1;
                }

                let mut j: Int = 0;
                let mut alive_count: Int = 0;
                while (j <= 3 && j >= 0) {
                    if (Health[j].hp > 0 && Position[j].x == 0.0 || Health[j].hp != 0) {
                        Position[j].x = Position[j].x + 1.0;
                        alive_count += 1;
                    } else {
                        Health[j].hp = 0;
                    }
                    j += 1;
                }

                if (Position[0].x > 0.0) {
                    return alive_count;
                }
                return 0;
            }
        "#;
        audit_in_memory("game/loop_ok.aware", &parse(valid_src), None, &[])
            .expect("valid while + if/else program should pass Stage 3");

        // 2. Deliberate failures inside while/if-else: dead-end write, undeclared read/write, mixed try
        let bad_src = r#"
            comp Position {
                x: Float,
            }

            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                let mut i: Int = 0;
                while (i < 2 && Position[i].x >= 0.0) {
                    let mut dead: Int = 1;
                    dead = 2;
                    try rollback (Health) {
                        if (Position[i].x == 0.0) {
                            Health[i].hp = Health[i].hp - dead;
                        }
                    } catch {
                        Health[i].hp = 0;
                    }
                    i += 1;
                }
                return Health[0].hp;
            }
        "#;
        let errs = audit_in_memory("game/loop_bad.aware", &parse(bad_src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite && e.message.contains("dead-end write")
            }),
            "expected Rule 2 dead-end write inside while loop, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract && e.message.contains("Position")
            }),
            "expected Rule 3 undeclared r [Position] in while condition, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TryCatchPurity && e.message.contains("Position")
            }),
            "expected Rule 5 mixed-component try inside while loop, got: {errs:?}"
        );
    }

    // --- List<T> AI-Audit Checks ---

    #[test]
    fn list_enforces_element_type_safety_on_push_and_set() {
        let src = r#"
            fn main() -> Int r [] w [] {
                let scores: List<Int> = List.new();
                scores.push("not_an_int");
                scores.set(0, 3.14);
                return scores.get(0);
            }
        "#;
        let errs = audit_in_memory("game/list_type.aware", &parse(src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety
                    && e.message.contains("List<Int>.push")
                    && e.message.contains("String")
            }),
            "expected push type mismatch error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety
                    && e.message.contains("List<Int>.set")
                    && e.message.contains("Float")
            }),
            "expected set type mismatch error, got: {errs:?}"
        );
    }

    #[test]
    fn list_flags_unread_and_write_only_lists_under_rule2() {
        let src = r#"
            fn main() -> Int r [] w [] {
                let empty_unused: List<Int> = List.new();
                let write_only: List<Int> = List.new();
                write_only.push(10);
                write_only.push(20);
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/list_dead.aware", &parse(src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite
                    && e.message.contains("unread variable 'empty_unused'")
            }),
            "expected unread list error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite
                    && e.message.contains("write-only list 'write_only'")
            }),
            "expected write-only list error, got: {errs:?}"
        );
    }

    #[test]
    fn list_enforces_rule5_try_scope_and_allows_local_list_in_try() {
        // Outer list mutation inside try rollback (Health) must fail Rule 5
        let bad_src = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                let outer_log: List<Int> = List.new();
                try rollback (Health) {
                    Health[0].hp = Health[0].hp - 10;
                    outer_log.push(Health[0].hp);
                } catch {
                    Health[0].hp = 0;
                }
                return outer_log.len() + Health[0].hp;
            }
        "#;
        let errs = audit_in_memory("game/list_try_bad.aware", &parse(bad_src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TryCatchPurity
                    && e.message.contains("cannot mutate outer list 'outer_log'")
            }),
            "expected Rule 5 outer list mutation error, got: {errs:?}"
        );

        // Local list declared inside try rollback (Health) is allowed
        let ok_src = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                try rollback (Health) {
                    let deltas: List<Int> = List.new();
                    deltas.push(5);
                    Health[0].hp = Health[0].hp - deltas.get(0);
                    if (Health[0].hp < 0) {
                        fail "underflow";
                    }
                }
                return Health[0].hp;
            }
        "#;
        audit_in_memory("game/list_try_ok.aware", &parse(ok_src), None, &[])
            .expect("local list inside try rollback (Health) should pass Stage 3");
    }

    #[test]
    fn list_of_lease_components_requires_alive_guard_under_rule6() {
        // Unguarded access on handle retrieved from List<Projectile> must fail Rule 6
        let bad_src = r#"
            lease comp Projectile {
                damage: Int,
            }

            fn main() -> Int r [Projectile] w [Projectile] {
                let bullets: List<Projectile> = List.new();
                let b: Projectile = Projectile.spawn(2);
                bullets.push(b);
                let direct_dmg: Int = bullets.get(0).damage;
                let fetched = bullets.get(0);
                let unguarded: Int = fetched.damage;
                return direct_dmg + unguarded;
            }
        "#;
        let errs = audit_in_memory("game/list_lease_bad.aware", &parse(bad_src), None, &[]).unwrap_err();
        let rule6_errs: Vec<_> = errs
            .iter()
            .filter(|e| e.rule == AuditRule::MandatoryAliveGuard)
            .collect();
        assert_eq!(
            rule6_errs.len(),
            2,
            "expected 2 Rule 6 errors (chained bullets.get(0).damage and unguarded fetched.damage), got: {rule6_errs:?}"
        );

        // Guarded access via if alive(fetched) { ... } else { ... } passes cleanly
        let ok_src = r#"
            lease comp Projectile {
                damage: Int,
            }

            fn main() -> Int r [Projectile] w [Projectile] {
                let bullets: List<Projectile> = List.new();
                let b: Projectile = Projectile.spawn(2);
                bullets.push(b);
                let fetched = bullets.get(0);
                let mut total: Int = 0;
                if alive(fetched) {
                    fetched.damage = 15;
                    total += fetched.damage;
                } else {
                    total += 0;
                }
                return total;
            }
        "#;
        audit_in_memory("game/list_lease_ok.aware", &parse(ok_src), None, &[])
            .expect("guarded List<Projectile> access should pass Stage 3");
    }

    #[test]
    fn fs_bridge_allows_try_recovery_and_enforces_osfs_permissions() {
        let fs_src = r#"
            extern fn aware_rt_read_file(path: String) -> String;
            extern fn aware_rt_write_file(path: String, content: String) -> Bool;
            extern fn aware_rt_file_exists(path: String) -> Bool;

            fn fs_read(path: String) -> String {
                let data: String = aware_rt_read_file(path);
                return data;
            }

            fn fs_write(path: String, content: String) -> Bool {
                let ok: Bool = aware_rt_write_file(path, content);
                return ok;
            }

            fn fs_exists(path: String) -> Bool {
                let present: Bool = aware_rt_file_exists(path);
                return present;
            }
        "#;
        let hash = sha256_hex(fs_src.as_bytes());
        let lock_text = format!(
            "file os_bridge/fs.aware sha256={hash}\n\
             export fs_read from os_bridge/fs.aware r=[OsFs] w=[]\n\
             export fs_write from os_bridge/fs.aware r=[] w=[OsFs]\n\
             export fs_exists from os_bridge/fs.aware r=[OsFs] w=[]\n"
        );
        let lock = BridgeLock::parse(&lock_text).unwrap();
        let mods = vec![("os_bridge/fs.aware".to_string(), parse(fs_src))];

        let ok_src = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health, OsFs] w [Health, OsFs] {
                let wrote: Bool = fs_write("state.tmp", "ok");
                if (wrote && fs_exists("state.tmp")) {
                    try skip (Health) {
                        let data: String = fs_read("missing.tmp");
                        if (data != "") {
                            Health[0].hp = 50;
                        }
                    }
                }
                return Health[0].hp;
            }
        "#;
        audit_in_memory("game/fs_ok.aware", &parse(ok_src), Some(&lock), &mods)
            .expect("fs_read inside try skip (Health) with OsFs contract should pass");

        let missing_perm = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                try skip (Health) {
                    let data: String = fs_read("missing.tmp");
                    if (data != "") {
                        Health[0].hp = 50;
                    }
                }
                return Health[0].hp;
            }
        "#;
        let errs =
            audit_in_memory("game/fs_bad.aware", &parse(missing_perm), Some(&lock), &mods)
                .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::OsBridge
                    && e.message.contains("fs_read")
                    && e.message.contains("OsFs")
            }),
            "expected missing r [OsFs] error, got: {errs:?}"
        );
    }

    #[test]
    fn string_methods_conversions_typecheck_and_try_recovery() {
        let valid_src = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                let cmd: String = "hp=" + int_to_str(42);
                try rollback (Health) {
                    if (cmd.starts_with("hp=") && cmd.contains("=")) {
                        let raw: String = cmd.slice(3, cmd.len());
                        let first: String = raw.char_at(0);
                        if (first != "-") {
                            Health[0].hp = str_to_int(raw);
                        }
                    }
                }
                return Health[0].hp;
            }
        "#;
        audit_in_memory("game/str_ok.aware", &parse(valid_src), None, &[])
            .expect("valid string operations inside try rollback (Health) should pass Stage 3");

        let bad_src = r#"
            fn main() -> Int r [] w [] {
                let s: String = "abc";
                let bad_slice: String = s.slice("0", 2);
                let bad_starts: Bool = s.starts_with(123);
                let bad_char: String = s.char_at("0");
                let bad_concat: String = s + 5;
                let bad_conv: Int = str_to_int(99);
                let bad_int_to_str: String = int_to_str("99");
                if (bad_starts && bad_slice == bad_char && bad_concat == bad_int_to_str) {
                    return bad_conv;
                }
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/str_bad.aware", &parse(bad_src), None, &[]).unwrap_err();
        let type_errs: Vec<_> = errs
            .iter()
            .filter(|e| e.rule == AuditRule::TypeSafety)
            .collect();
        assert_eq!(
            type_errs.len(),
            6,
            "expected 6 TypeSafety errors on string methods/concat/conversions, got: {type_errs:?}"
        );
    }

    // --- Struct, Enum & Match AI-Audit Checks ---

    #[test]
    fn struct_literal_checks_missing_fields_unread_fields_and_dead_writes() {
        let missing_src = r#"
            struct CommandLog {
                raw: String,
                applied_hp: Int,
            }

            fn main() -> Int r [] w [] {
                let entry: CommandLog = CommandLog { raw: "set_hp:10" };
                if (entry.raw == "set_hp:10") {
                    return 0;
                }
                return 1;
            }
        "#;
        let errs =
            audit_in_memory("game/struct_missing.aware", &parse(missing_src), None, &[])
                .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety
                    && e.message.contains("missing required field 'applied_hp'")
            }),
            "expected missing struct field error, got: {errs:?}"
        );

        let dead_field_src = r#"
            struct CommandLog {
                raw: String,
                applied_hp: Int,
            }

            fn main() -> Int r [] w [] {
                let mut entry: CommandLog = CommandLog { raw: "unused", applied_hp: 10 };
                entry.applied_hp = 20;
                return entry.applied_hp;
            }
        "#;
        let errs =
            audit_in_memory("game/struct_dead.aware", &parse(dead_field_src), None, &[])
                .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite && e.message.contains("CommandLog.raw")
            }),
            "expected unread struct field 'CommandLog.raw' error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite
                    && e.message.contains("CommandLog.applied_hp")
            }),
            "expected dead-end overwrite on 'CommandLog.applied_hp', got: {errs:?}"
        );
    }

    #[test]
    fn match_enforces_exhaustiveness_and_payload_binding_liveness() {
        let non_exhaustive = r#"
            enum Command {
                SetHp(Int),
                Reset,
                Invalid,
            }

            fn main() -> Int r [] w [] {
                let cmd: Command = Command.SetHp(50);
                let mut out: Int = 0;
                match cmd {
                    Command.SetHp(unused_val) => {
                        out = 1;
                    },
                    Command.Reset => {
                        out = 2;
                    },
                }
                return out;
            }
        "#;
        let errs =
            audit_in_memory("game/match_bad.aware", &parse(non_exhaustive), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety
                    && e.message.contains("non-exhaustive")
                    && e.message.contains("Command.Invalid")
            }),
            "expected non-exhaustive match error for Command.Invalid, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite
                    && e.message.contains("unread variable 'unused_val'")
            }),
            "expected unread payload binding error for 'unused_val', got: {errs:?}"
        );
    }

    #[test]
    fn struct_mutation_in_try_enforces_rule5_scope() {
        let bad_outer = r#"
            comp Health {
                hp: Int,
            }

            struct CommandLog {
                applied_hp: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                let mut outer_log: CommandLog = CommandLog { applied_hp: 10 };
                try rollback (Health) {
                    Health[0].hp = outer_log.applied_hp;
                    outer_log.applied_hp = 99;
                }
                return Health[0].hp + outer_log.applied_hp;
            }
        "#;
        let errs =
            audit_in_memory("game/struct_try_bad.aware", &parse(bad_outer), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TryCatchPurity
                    && e.message.contains("cannot mutate outer variable/struct 'outer_log'")
            }),
            "expected Rule 5 outer struct mutation error, got: {errs:?}"
        );

        let ok_local = r#"
            comp Health {
                hp: Int,
            }

            struct Delta {
                amount: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                try rollback (Health) {
                    let mut d: Delta = Delta { amount: 5 };
                    d.amount = d.amount + 5;
                    Health[0].hp = Health[0].hp - d.amount;
                    if (Health[0].hp < 0) {
                        fail "underflow";
                    }
                }
                return Health[0].hp;
            }
        "#;
        audit_in_memory("game/struct_try_ok.aware", &parse(ok_local), None, &[])
            .expect("local struct mutation inside try rollback (Health) should pass Stage 3");
    }

    // --- Multi-File Import & Two-Zone Isolation Checks ---

    #[test]
    fn multifile_import_deduplicates_diamonds_detects_cycles_and_enforces_bridge_zone() {
        let dir = std::env::temp_dir().join(format!("awarec_imp_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("os_bridge")).unwrap();

        // 1. Valid diamond import: main -> (left, right), both -> leaf
        fs::write(
            dir.join("leaf.aware"),
            r#"
                fn base_val(x: Int) -> Int r [] w [] {
                    return x + 1;
                }
            "#,
        )
        .unwrap();
        fs::write(
            dir.join("left.aware"),
            r#"
                import "leaf.aware";
                fn left_fn(x: Int) -> Int r [] w [] {
                    return leaf::base_val(x) * 2;
                }
            "#,
        )
        .unwrap();
        fs::write(
            dir.join("right.aware"),
            r#"
                import "leaf.aware";
                fn right_fn(x: Int) -> Int r [] w [] {
                    return leaf::base_val(x) + 3;
                }
            "#,
        )
        .unwrap();
        let main_path = dir.join("main.aware");
        let main_src = r#"
            import "left.aware";
            import "right.aware";
            fn main() -> Int r [] w [] {
                return left::left_fn(2) + right::right_fn(2);
            }
        "#;
        fs::write(&main_path, main_src).unwrap();

        let audited = audit_project_file(&main_path, &parse(main_src))
            .expect("diamond import should deduplicate and pass Stage 3");
        // leaf, left, right, main = 4 functions total (leaf not duplicated!)
        let fn_count = audited
            .merged_program
            .items
            .iter()
            .filter(|i| matches!(i, Item::Fn(_)))
            .count();
        assert_eq!(fn_count, 4, "leaf.aware should be deduplicated");

        // 2. Cycle detection: cyc_a -> cyc_b -> cyc_a
        let cyc_a = dir.join("cyc_a.aware");
        let cyc_a_src = r#"
            import "cyc_b.aware";
            fn main() -> Int r [] w [] { return 0; }
        "#;
        fs::write(&cyc_a, cyc_a_src).unwrap();
        fs::write(
            dir.join("cyc_b.aware"),
            r#"
                import "cyc_a.aware";
                fn helper() -> Int r [] w [] { return 1; }
            "#,
        )
        .unwrap();
        let errs = audit_project_file(&cyc_a, &parse(cyc_a_src)).unwrap_err();
        assert!(
            errs.iter().any(|e| e.message.contains("circular import")),
            "expected circular import error, got: {errs:?}"
        );

        // 3. Rule 4: /os_bridge/ file importing outside /os_bridge/ must fail
        let bad_bridge = dir.join("os_bridge").join("bad.aware");
        let bad_bridge_src = r#"
            import "../leaf.aware";
            extern fn raw_noop() -> Int;
            fn bridge_fn() -> Int {
                let res: Int = raw_noop();
                return res;
            }
        "#;
        fs::write(&bad_bridge, bad_bridge_src).unwrap();
        generate_bridge_lock(&dir).expect("lock should generate");

        let errs = audit_project_file(&bad_bridge, &parse(bad_bridge_src)).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::OsBridge && e.message.contains("cannot import")
            }),
            "expected Rule 4 outward import error from /os_bridge/, got: {errs:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emits_non_blocking_warning_for_try_rollback_inside_loop() {
        let src = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                Health[0].hp = 100;
                let mut i: Int = 0;
                while (i < 4) {
                    try rollback (Health) {
                        Health[0].hp -= 10;
                        if (Health[0].hp < 0) {
                            fail "underflow";
                        }
                    }
                    i += 1;
                }
                return Health[0].hp;
            }
        "#;
        let warnings = audit_in_memory_with_warnings("game/perf.aware", &parse(src), None, &[])
            .expect("try rollback inside loop should warn without halting compilation");
        assert_eq!(warnings.len(), 1, "expected 1 loop rollback warning, got: {warnings:?}");
        let rendered = warnings[0].to_string();
        assert!(
            rendered.starts_with("warning: game/perf.aware:")
                && rendered.contains("try rollback (Health)")
                && rendered.contains("skip")
                && rendered.contains("clamp"),
            "unexpected warning format: {rendered}"
        );

        // Using try clamp inside a loop produces zero warnings.
        let clean_src = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                Health[0].hp = 100;
                let mut i: Int = 0;
                while (i < 4) {
                    try clamp (Health) {
                        Health[0].hp -= 10;
                    }
                    i += 1;
                }
                return Health[0].hp;
            }
        "#;
        let clean_warnings =
            audit_in_memory_with_warnings("game/perf_clean.aware", &parse(clean_src), None, &[])
                .expect("try clamp inside loop should pass");
        assert!(
            clean_warnings.is_empty(),
            "expected no warnings for try clamp in loop, got: {clean_warnings:?}"
        );
    }

    #[test]
    fn contract_annotated_extern_fn_in_bridge_enforces_rw_contracts() {
        let bridge_src = r#"
            extern fn sdl_poll_quit() -> Int r [Input] w [];
        "#;
        let hash = sha256_hex(bridge_src.as_bytes());
        let lock_text = format!(
            "file os_bridge/sdl_custom.aware sha256={hash}\n\
             export sdl_poll_quit from os_bridge/sdl_custom.aware r=[Input] w=[]\n"
        );
        let lock = BridgeLock::parse(&lock_text).unwrap();
        let mods = vec![("os_bridge/sdl_custom.aware".to_string(), parse(bridge_src))];

        let ok_src = r#"
            fn main() -> Int r [Input] w [] {
                let q: Int = sdl_poll_quit();
                return q;
            }
        "#;
        audit_in_memory("game/sdl_ok.aware", &parse(ok_src), Some(&lock), &mods)
            .expect("caller declaring r [Input] should pass");

        let bad_src = r#"
            fn main() -> Int r [] w [] {
                let q: Int = sdl_poll_quit();
                return q;
            }
        "#;
        let errs = audit_in_memory("game/sdl_bad.aware", &parse(bad_src), Some(&lock), &mods)
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::OsBridge
                    && e.message.contains("sdl_poll_quit")
                    && e.message.contains("r [Input]")
            }),
            "expected Rule 4 missing r [Input] contract error, got: {errs:?}"
        );
    }

    #[test]
    fn casts_math_intrinsics_and_for_range_typecheck_and_warn_on_rollback() {
        // 1. Valid casts, pure math intrinsics (requiring r [] w []), and for range loop
        let ok_src = r#"
            fn compute(n: Int) -> Int r [] w [] {
                let mut sum: Int = 0;
                for i in 0..n {
                    let f: Float = (i as Float) * 4.0;
                    let root: Float = sqrt(abs(-f));
                    let lo: Float = min(root, 10.0);
                    let hi: Float = max(lo, 1.0);
                    let clamped_f: Float = clamp(hi, 0.0, 5.0);
                    sum += clamp(abs(-i) + (clamped_f as Int), 0, 100);
                }
                return min(max(sum, 0), 1000);
            }

            fn main() -> Int r [] w [] {
                return compute(5);
            }
        "#;
        let warnings = audit_in_memory_with_warnings("game/math_ok.aware", &parse(ok_src), None, &[])
            .expect("valid casts, math intrinsics, and for loop should pass Stage 3");
        assert!(warnings.is_empty());

        // 2. Invalid casts (String/Bool/bad target) and invalid math / range types
        let bad_src = r#"
            fn main() -> Int r [] w [] {
                let a: Int = "123" as Int;
                let b: Float = true as Float;
                let c: String = 10 as String;
                let d: Float = sqrt(9);
                let e: Int = min(1, 2.5);
                let f: Int = clamp(1, 0, 5.0);
                for idx in 0.0..5 {
                    let _k: Int = idx;
                }
                if (c == "" && b > 0.0 && d > 0.0) {
                    return a + e + f;
                }
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/math_bad.aware", &parse(bad_src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety && e.message.contains("invalid cast from 'String'")
            }),
            "expected String cast error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety && e.message.contains("invalid cast from 'Bool'")
            }),
            "expected Bool cast error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety && e.message.contains("invalid cast target 'String'")
            }),
            "expected invalid cast target error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety && e.message.contains("sqrt")
            }),
            "expected sqrt(Int) type error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety && e.message.contains("min")
            }),
            "expected min mismatch error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety && e.message.contains("clamp")
            }),
            "expected clamp mismatch error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety && e.message.contains("'for' range start")
            }),
            "expected non-Int for range start error, got: {errs:?}"
        );

        // 3. try rollback inside a `for` loop triggers the non-blocking performance warning
        let warn_src = r#"
            comp Health { hp: Int, }

            fn main() -> Int r [Health] w [Health] {
                Health[0].hp = 50;
                for i in 0..3 {
                    try rollback (Health) {
                        Health[0].hp -= i;
                    }
                }
                return Health[0].hp;
            }
        "#;
        let for_warns =
            audit_in_memory_with_warnings("game/for_warn.aware", &parse(warn_src), None, &[])
                .expect("for loop with rollback should warn without blocking");
        assert_eq!(for_warns.len(), 1);
        assert!(for_warns[0].to_string().contains("try rollback (Health)"));
    }

    #[test]
    fn const_immutability_and_break_continue_loop_rules() {
        // 1. Valid consts + break/continue inside for & while loops (zero r/w permissions needed)
        let ok_src = r#"
            const LIMIT: Int = 10;
            const SCALE: Float = -2.5;
            const ACTIVE: Bool = true;
            const LABEL: String = "ok";

            fn main() -> Int r [] w [] {
                let mut total: Int = 0;
                for i in 0..LIMIT {
                    if (i == 2) {
                        continue;
                    }
                    if (i == 6) {
                        break;
                    }
                    total += i;
                }
                let mut k: Int = 0;
                while (ACTIVE) {
                    k += 1;
                    if (k < 3) {
                        continue;
                    }
                    break;
                }
                if (LABEL == "ok" && SCALE < 0.0) {
                    return total + k;
                }
                return 0;
            }
        "#;
        audit_in_memory("game/const_loop_ok.aware", &parse(ok_src), None, &[])
            .expect("valid consts and loop break/continue should pass Stage 3");

        // 2. Standalone break/continue outside loops, mutating const, and bad const initializer
        let bad_src = r#"
            const MAX: Int = 10;
            const BAD_LIT: Int = 1 + 2;
            const BAD_TY: Int = "oops";

            fn main() -> Int r [] w [] {
                MAX = 20;
                break;
                continue;
                return MAX + BAD_LIT + BAD_TY;
            }
        "#;
        let errs = audit_in_memory("game/const_loop_bad.aware", &parse(bad_src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| e.message.contains("cannot assign to immutable constant 'MAX'")),
            "expected const immutability error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.message.contains("'break' is only valid inside a 'while' or 'for' loop")),
            "expected standalone break error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.message.contains("'continue' is only valid inside a 'while' or 'for' loop")),
            "expected standalone continue error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.message.contains("BAD_LIT") && e.message.contains("literal value")),
            "expected non-literal const error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| e.message.contains("BAD_TY") && e.message.contains("type mismatch")),
            "expected const type mismatch error, got: {errs:?}"
        );
    }

    #[test]
    fn local_type_inference_and_stack_value_struct_rules() {
        // 1. Valid inferred bindings + nested value structs declared out-of-order + mutation on `let mut`
        //    with strictly empty `r [] w []` contracts.
        let ok_src = r#"
            struct HitBox {
                pos: Vec2,
                size: Vec2,
            }

            struct Vec2 {
                x: Float,
                y: Float,
            }

            fn shift_box(b: HitBox, dx: Float) -> HitBox r [] w [] {
                let mut moved = b;
                moved.pos.x = moved.pos.x + dx;
                return moved;
            }

            fn main() -> Int r [] w [] {
                let x = 10;
                let mut speed = 250.0;
                speed = speed + (x as Float);
                let dist = 12.5;
                let hit = dist < 18.0;

                let mut box_a = HitBox {
                    pos: Vec2 { x: 1.0, y: 2.0 },
                    size: Vec2 { x: 4.0, y: 5.0 },
                };
                box_a.pos.x += 3.0;
                let box_b = shift_box(box_a, 2.0);
                let total = box_b.pos.x + box_b.pos.y + box_b.size.x + box_b.size.y + speed;
                if (hit) {
                    return total as Int;
                }
                return 0;
            }
        "#;
        audit_in_memory("game/infer_struct_ok.aware", &parse(ok_src), None, &[])
            .expect("inferred locals and nested value structs should pass Stage 3");

        // 2. Reject immutable struct field mutation, immutable scalar reassignment,
        //    assignment type mismatch on inferred binding, and cyclic value structs.
        let bad_src = r#"
            struct NodeA {
                b: NodeB,
            }

            struct NodeB {
                a: NodeA,
            }

            struct Vec2 {
                x: Float,
                y: Float,
            }

            fn main() -> Int r [] w [] {
                let count = 10;
                count = 20;
                let mut speed = 250.0;
                speed = "fast";
                let v = Vec2 { x: 1.0, y: 2.0 };
                v.x = 3.0;
                return count + (v.x + v.y + speed) as Int;
            }
        "#;
        let errs =
            audit_in_memory("game/infer_struct_bad.aware", &parse(bad_src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety
                    && e.message.contains("cyclic stack-allocated value type")
                    && e.message.contains("NodeA")
                    && e.message.contains("NodeB")
            }),
            "expected cyclic value struct error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety
                    && e.message.contains("cannot assign to immutable binding 'count'")
            }),
            "expected immutable binding assignment error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety
                    && e.message.contains("type mismatch assigning to 'speed'")
            }),
            "expected inferred binding type mismatch error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::TypeSafety
                    && e.message.contains("cannot mutate field of immutable struct binding 'v'")
            }),
            "expected immutable struct field mutation error, got: {errs:?}"
        );

        // 3. Reject dead-end nested struct field write
        let dead_nested = r#"
            struct Vec2 {
                x: Float,
                y: Float,
            }

            struct Box2D {
                pos: Vec2,
            }

            fn main() -> Int r [] w [] {
                let mut b = Box2D { pos: Vec2 { x: 1.0, y: 2.0 } };
                b.pos.x = 9.0;
                return b.pos.y as Int;
            }
        "#;
        let errs =
            audit_in_memory("game/nested_dead.aware", &parse(dead_nested), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite && e.message.contains("Vec2.x")
            }),
            "expected dead-end write error for nested field Vec2.x, got: {errs:?}"
        );
    }

    #[test]
    fn fixed_arrays_bitwise_ops_and_enum_coloncolon_audit_rules() {
        // 1. Valid fixed-size stack arrays (with const length), inside structs, passed/returned by value,
        //    bitwise ops on Int, and enum `::` construction + equality + match (all with `r [] w []`).
        let ok_src = r#"
            const LANES: Int = 3;

            enum Mode {
                Off,
                Mask(Int),
            }

            struct Packet {
                data: [Int; LANES],
                mode: Mode,
            }

            fn transform(arr: [Int; LANES], shift: Int) -> [Int; LANES] r [] w [] {
                let mut out = arr;
                for i in 0..LANES {
                    out[i] = ((out[i] << shift) | 1) ^ 3;
                }
                return out;
            }

            fn main() -> Int r [] w [] {
                let mut pkt = Packet {
                    data: [2, 4, 6],
                    mode: Mode::Mask(7),
                };
                pkt.data = transform(pkt.data, 1);
                pkt.data[0] = pkt.data[0] & 15;
                if (pkt.mode == Mode::Off) {
                    return 0;
                }
                match pkt.mode {
                    Mode::Off => { return 0; },
                    Mode::Mask(m) => { return (pkt.data[0] + pkt.data[1] + pkt.data[2]) & m; },
                }
            }
        "#;
        audit_in_memory("game/arr_bits_ok.aware", &parse(ok_src), None, &[])
            .expect("valid fixed arrays, bitwise ops, and :: enums should pass Stage 3");

        // 2. Reject immutable array mutation, bad array const len, non-Int bitwise operands,
        //    mismatched array element types, and mismatched enum comparison.
        let bad_src = r#"
            const ZERO: Int = 0;

            enum A { X }
            enum B { Y }

            fn main() -> Int r [] w [] {
                let bad_len: [Int; ZERO] = [1];
                let imm = [1, 2, 3];
                imm[0] = 9;
                let mixed = [1, 2.5];
                let bad_bit = 1.5 & 2;
                let bad_idx = imm[1.0];
                if (A::X == B::Y) {
                    return bad_len[0] + mixed[0] + bad_bit + bad_idx;
                }
                return 0;
            }
        "#;
        let errs =
            audit_in_memory("game/arr_bits_bad.aware", &parse(bad_src), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| e.message.contains("must be positive (> 0)")),
            "expected non-positive const array length error, got: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.message.contains("cannot mutate element of immutable array binding 'imm'")),
            "expected immutable array mutation error, got: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.message.contains("type mismatch in array literal")),
            "expected mixed array literal error, got: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.message.contains("bitwise operator requires 'Int' operands")),
            "expected bitwise non-Int error, got: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.message.contains("array index must have type 'Int'")),
            "expected non-Int array index error, got: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.message.contains("cannot compare enum")),
            "expected mismatched enum comparison error, got: {errs:?}"
        );
    }

    #[test]
    fn namespaced_imports_enforce_prefixes_ceilings_collisions_and_strictest_diamond() {
        let dir = std::env::temp_dir().join(format!("awarec_ns_imp_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::create_dir_all(dir.join("b")).unwrap();

        // 1. Valid pure + bounded r/w imports with prefixed fn/const/struct/enum calls
        fs::write(
            dir.join("math.aware"),
            r#"
                const OFFSET: Int = 10;
                struct Pair { a: Int, b: Int }
                fn helper(p: Pair) -> Int r [] w [] {
                    return p.a + p.b + OFFSET;
                }
            "#,
        )
        .unwrap();
        fs::write(
            dir.join("combat.aware"),
            r#"
                enum HitKind { Normal, Crit(Int) }
                fn helper(id: Int, kind: HitKind) -> Int r [Health] w [Health] {
                    match kind {
                        HitKind::Normal => { Health[id].hp -= 5; },
                        HitKind::Crit(dmg) => { Health[id].hp -= dmg; },
                    }
                    return Health[id].hp;
                }
            "#,
        )
        .unwrap();
        let ok_main = dir.join("ok_main.aware");
        let ok_src = r#"
            import "math.aware";
            import "combat.aware" r [Health] w [Health];

            comp Health { hp: Int }

            fn helper() -> Int r [] w [] { return 1; }

            fn main() -> Int r [Health] w [Health] {
                Health[0].hp = 50;
                let p: math::Pair = math::Pair { a: 2, b: 3 };
                let dmg = math::helper(p) + helper();
                return combat::helper(0, combat::HitKind::Crit(dmg));
            }
        "#;
        fs::write(&ok_main, ok_src).unwrap();
        audit_project_file(&ok_main, &parse(ok_src))
            .expect("pure + bounded imports with filename:: prefixes should pass Stage 3");

        // 2. Reject unprefixed call to imported symbol
        let unprefixed_main = dir.join("unprefixed_main.aware");
        let unprefixed_src = r#"
            import "math.aware";
            fn main() -> Int r [] w [] {
                let p = math::Pair { a: 1, b: 2 };
                return helper(p);
            }
        "#;
        fs::write(&unprefixed_main, unprefixed_src).unwrap();
        let errs = audit_project_file(&unprefixed_main, &parse(unprefixed_src)).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message.contains("must be referenced with its module prefix 'math::helper'")
            }),
            "expected unprefixed import error, got: {errs:?}"
        );

        // 3. Reject ceiling violation (pure import calling a function that writes Health)
        let bad_pure_main = dir.join("bad_pure.aware");
        let bad_pure_src = r#"
            import "combat.aware";
            comp Health { hp: Int }
            fn main() -> Int r [Health] w [Health] {
                Health[0].hp = 20;
                return combat::helper(0, combat::HitKind::Normal);
            }
        "#;
        fs::write(&bad_pure_main, bad_pure_src).unwrap();
        let errs = audit_project_file(&bad_pure_main, &parse(bad_pure_src)).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("combat.aware")
                    && e.message.contains("helper")
                    && e.message.contains("Health")
                    && e.message.contains("exceeds the import ceiling")
            }),
            "expected pure import ceiling violation error, got: {errs:?}"
        );

        // 4. Reject colliding prefixes (a/utils.aware and b/utils.aware in same file)
        fs::write(
            dir.join("a").join("utils.aware"),
            "fn val() -> Int r [] w [] { return 1; }",
        )
        .unwrap();
        fs::write(
            dir.join("b").join("utils.aware"),
            "fn val() -> Int r [] w [] { return 2; }",
        )
        .unwrap();
        let collide_main = dir.join("collide.aware");
        let collide_src = r#"
            import "a/utils.aware";
            import "b/utils.aware";
            fn main() -> Int r [] w [] {
                return utils::val();
            }
        "#;
        fs::write(&collide_main, collide_src).unwrap();
        let errs = audit_project_file(&collide_main, &parse(collide_src)).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("colliding import module prefix 'utils'")),
            "expected prefix collision error, got: {errs:?}"
        );

        // 5. Diamond import with differing ceilings: strictest ceiling (intersection) must be enforced
        fs::write(
            dir.join("shared_hp.aware"),
            r#"
                fn damage_hp(id: Int) -> Int r [Health] w [Health] {
                    Health[id].hp -= 1;
                    return Health[id].hp;
                }
            "#,
        )
        .unwrap();
        fs::write(
            dir.join("wide_importer.aware"),
            r#"
                import "shared_hp.aware" r [Health] w [Health];
                fn do_wide(id: Int) -> Int r [Health] w [Health] {
                    return shared_hp::damage_hp(id);
                }
            "#,
        )
        .unwrap();
        fs::write(
            dir.join("strict_importer.aware"),
            r#"
                import "shared_hp.aware" r [Health] w [];
                fn do_strict(id: Int) -> Int r [Health] w [Health] {
                    return shared_hp::damage_hp(id);
                }
            "#,
        )
        .unwrap();
        let diamond_main = dir.join("diamond_cap.aware");
        let diamond_src = r#"
            import "wide_importer.aware" r [Health] w [Health];
            import "strict_importer.aware" r [Health] w [Health];
            comp Health { hp: Int }
            fn main() -> Int r [Health] w [Health] {
                Health[0].hp = 10;
                return wide_importer::do_wide(0) + strict_importer::do_strict(0);
            }
        "#;
        fs::write(&diamond_main, diamond_src).unwrap();
        let errs = audit_project_file(&diamond_main, &parse(diamond_src)).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("shared_hp.aware")
                    && e.message.contains("damage_hp")
                    && e.message.contains("writes 'Health'")
                    && e.message.contains("exceeds the import ceiling w []")
            }),
            "expected strictest diamond ceiling rejection on write 'Health', got: {errs:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixed_str_valid_usage_and_compile_time_literal_overflow_rejection() {
        // 1. Valid Str<N> across comp, struct, [Str<N>; M], params/returns, and copy from brief
        let valid_src = r#"
            const CAP: Int = 16;
            comp Player { name: Str<CAP> }
            struct Label { text: Str<8>, tags: [Str<6>; 2] }

            fn format_label(src: Str<8>) -> Str<8> r [] w [] {
                return src;
            }

            fn main() -> Int r [Player] w [Player] {
                let mut l = Label { text: "hero", tags: ["ok", "go"] };
                let mut buf: Str<12> = Str<12>.from("init");
                let init_len = buf.len();
                brief {
                    let tmp = "hi_" + l.text;
                    Player[0].name = tmp;
                    buf.copy(tmp);
                }
                let out = format_label(l.text);
                l.text = "done";
                if (Player[0].name == buf && l.text != out && l.tags[0].len() == 2) {
                    return buf.len() + init_len;
                }
                return 0;
            }
        "#;
        audit_in_memory("game/str_test.aware", &parse(valid_src), None, &[])
            .expect("valid Str<N> program should pass Stage 3");

        // 2. Compile-time literal overflow in let binding
        let overflow_let = r#"
            fn main() -> Int r [] w [] {
                let s: Str<4> = "hello";
                return s.len();
            }
        "#;
        let errs = audit_in_memory("game/str_test.aware", &parse(overflow_let), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| e.message.contains("exceeds fixed capacity Str<4>")),
            "expected Str<4> literal overflow error, got: {errs:?}"
        );

        // 3. Compile-time literal overflow in comp field assignment
        let overflow_comp = r#"
            comp Player { name: Str<5> }
            fn main() -> Int r [Player] w [Player] {
                Player[0].name = "123456";
                return Player[0].name.len();
            }
        "#;
        let errs = audit_in_memory("game/str_test.aware", &parse(overflow_comp), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| e.message.contains("exceeds fixed capacity Str<5>")),
            "expected comp field literal overflow error, got: {errs:?}"
        );

        // 4. Compile-time literal overflow in [Str<3>; 2] array literal
        let overflow_arr = r#"
            fn main() -> Int r [] w [] {
                let arr: [Str<3>; 2] = ["ok", "toolong"];
                return arr[0].len() + arr[1].len();
            }
        "#;
        let errs = audit_in_memory("game/str_test.aware", &parse(overflow_arr), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| e.message.contains("exceeds fixed capacity Str<3>")),
            "expected array element literal overflow error, got: {errs:?}"
        );

        // 5. Compile-time literal overflow in Str<N>.from(...) and .copy(...)
        let overflow_from_copy = r#"
            fn main() -> Int r [] w [] {
                let mut a: Str<3> = Str<3>.from("abcd");
                a.copy("wxyz");
                return a.len();
            }
        "#;
        let errs = audit_in_memory("game/str_test.aware", &parse(overflow_from_copy), None, &[]).unwrap_err();
        assert!(
            errs.iter().filter(|e| e.message.contains("exceeds fixed capacity Str<3>")).count() >= 2,
            "expected literal overflow errors on both Str<3>.from and .copy, got: {errs:?}"
        );
    }

    #[test]
    fn brief_escape_analysis_and_loop_temp_string_enforcement() {
        // 1. Returning a brief-scoped string directly must be rejected
        let escape_ret = r#"
            fn bad_ret() -> String r [] w [] {
                brief {
                    let s = "a" + "b";
                    return s;
                }
                return "";
            }
            fn main() -> Int r [] w [] {
                let res = bad_ret();
                return res.len();
            }
        "#;
        let errs = audit_in_memory("game/brief_test.aware", &parse(escape_ret), None, &[]).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("brief-scoped value cannot escape function via 'return'")),
            "expected brief return escape error, got: {errs:?}"
        );

        // 2. Assigning a brief-scoped string directly to a comp String field must be rejected
        let escape_comp = r#"
            comp Log { msg: String }
            fn main() -> Int r [Log] w [Log] {
                brief {
                    let s = "hello_" + int_to_str(42);
                    Log[0].msg = s;
                }
                return Log[0].msg.len();
            }
        "#;
        let errs = audit_in_memory("game/brief_test.aware", &parse(escape_comp), None, &[]).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("brief-scoped value cannot be assigned directly to component 'Log'")),
            "expected brief comp escape error, got: {errs:?}"
        );

        // 3. Assigning a brief-scoped string to an outer let mut String must be rejected
        let escape_outer = r#"
            fn main() -> Int r [] w [] {
                let mut saved: String = "init";
                brief {
                    let tmp = "tmp_" + int_to_str(7);
                    saved = tmp;
                }
                return saved.len();
            }
        "#;
        let errs = audit_in_memory("game/brief_test.aware", &parse(escape_outer), None, &[]).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("brief-scoped value cannot escape into outer variable 'saved'")),
            "expected brief outer variable escape error, got: {errs:?}"
        );

        // 4. Pushing a brief-scoped string to an outer List<String> must be rejected
        let escape_list = r#"
            fn main() -> Int r [] w [] {
                let items: List<String> = List.new();
                brief {
                    let tmp = "item_" + int_to_str(1);
                    items.push(tmp);
                }
                return items.len();
            }
        "#;
        let errs = audit_in_memory("game/brief_test.aware", &parse(escape_list), None, &[]).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("brief-scoped value cannot escape into outer list 'items'")),
            "expected brief outer list escape error, got: {errs:?}"
        );

        // 5. Temporary string construction inside a loop without brief { ... } must be rejected
        let loop_no_brief = r#"
            fn main() -> Int r [] w [] {
                let mut total = 0;
                for i in 0..5 {
                    let s = "n=" + int_to_str(i);
                    total += s.len();
                }
                return total;
            }
        "#;
        let errs = audit_in_memory("game/brief_test.aware", &parse(loop_no_brief), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message.contains("temporary string construction inside a loop")
                    && e.message.contains("must be wrapped in a 'brief { ... }' block")
            }),
            "expected loop brief requirement error, got: {errs:?}"
        );

        // 6. Wrapping the loop body in brief { ... } and persisting via Str<N> passes cleanly
        let loop_with_brief = r#"
            comp Last { text: Str<32> }
            fn main() -> Int r [Last] w [Last] {
                let mut saved: Str<32> = "";
                for i in 0..5 {
                    brief {
                        let s = "n=" + int_to_str(i);
                        Last[0].text = s;
                        saved = s;
                    }
                }
                return Last[0].text.len() + saved.len();
            }
        "#;
        audit_in_memory("game/brief_test.aware", &parse(loop_with_brief), None, &[])
            .expect("loop with brief { ... } copying into Str<N> should pass Stage 3");
    }

    #[test]
    fn loan_escape_analysis_and_file_read_scope_enforcement() {
        // 1. file_read outside loan { ... } must be rejected
        let outside_loan = r#"
            fn main() -> Int r [] w [] {
                let raw = file_read("data.txt");
                return raw.len();
            }
        "#;
        let errs = audit_in_memory("game/loan_test.aware", &parse(outside_loan), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("file_read(...) requires an enclosing 'loan { ... }' block")
            }),
            "expected file_read outside loan error, got: {errs:?}"
        );

        // 2. Returning a loan-scoped string directly must be rejected
        let escape_ret = r#"
            fn bad_load() -> String r [] w [] {
                loan {
                    let s = file_read("a.txt");
                    return s;
                }
                return "";
            }
            fn main() -> Int r [] w [] {
                let res = bad_load();
                return res.len();
            }
        "#;
        let errs = audit_in_memory("game/loan_test.aware", &parse(escape_ret), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("loan-scoped value cannot escape function via 'return'")
            }),
            "expected loan return escape error, got: {errs:?}"
        );

        // 3. Assigning a loan-scoped string directly to a comp String field must be rejected
        let escape_comp = r#"
            comp Doc { body: String }
            fn main() -> Int r [Doc] w [Doc] {
                loan {
                    let s = file_read("doc.txt");
                    Doc[0].body = s;
                }
                return Doc[0].body.len();
            }
        "#;
        let errs = audit_in_memory("game/loan_test.aware", &parse(escape_comp), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("loan-scoped value cannot be assigned directly to component 'Doc'")
            }),
            "expected loan comp escape error, got: {errs:?}"
        );

        // 4. Assigning a loan-scoped string to an outer let mut String must be rejected
        let escape_outer = r#"
            fn main() -> Int r [] w [] {
                let mut saved: String = "init";
                loan {
                    let s = file_read("doc.txt");
                    saved = s;
                }
                return saved.len();
            }
        "#;
        let errs = audit_in_memory("game/loan_test.aware", &parse(escape_outer), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("loan-scoped value cannot escape into outer variable 'saved'")
            }),
            "expected loan outer variable escape error, got: {errs:?}"
        );

        // 5. Pushing a loan-scoped string into an outer List<String> must be rejected
        let escape_list = r#"
            fn main() -> Int r [] w [] {
                let items: List<String> = List.new();
                loan {
                    let s = file_read("doc.txt");
                    items.push(s);
                }
                return items.len();
            }
        "#;
        let errs = audit_in_memory("game/loan_test.aware", &parse(escape_list), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("loan-scoped value cannot escape into outer list 'items'")
            }),
            "expected loan outer list escape error, got: {errs:?}"
        );

        // 6. Nested loan: inner loan string escaping into outer loan variable must be rejected
        let escape_nested = r#"
            fn main() -> Int r [] w [] {
                loan {
                    let mut outer_s: String = "init";
                    loan {
                        let inner_s = file_read("inner.txt");
                        outer_s = inner_s;
                    }
                    file_write("out.txt", outer_s);
                }
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/loan_test.aware", &parse(escape_nested), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("loan-scoped value cannot escape into outer variable 'outer_s'")
            }),
            "expected nested loan escape error, got: {errs:?}"
        );

        // 7. Valid: copying loan string into Str<N>, parsing into Int, and file_write from all string kinds
        let valid_src = r#"
            comp Saved { head: Str<32> }

            fn load_head(path: String) -> Str<32> r [OsFs] w [] {
                loan {
                    let raw = file_read(path);
                    return raw.slice(0, 4);
                }
                return Str<32>.from("");
            }

            fn main() -> Int r [Saved, OsFs] w [Saved, OsFs] {
                let fixed: Str<32> = load_head("a.txt");
                file_write("lit.txt", "literal");
                file_write("fstr.txt", fixed);
                brief {
                    let b = "brief_" + int_to_str(7);
                    file_write("brief.txt", b);
                }
                let mut total = 0;
                loan {
                    let raw = file_read("a.txt");
                    Saved[0].head = raw.slice(0, 4);
                    total += str_to_int(raw.slice(0, 2));
                    file_write("loan.txt", raw);
                }
                return Saved[0].head.len() + total;
            }
        "#;
        audit_in_memory("game/loan_test.aware", &parse(valid_src), None, &[])
            .expect("valid loan + file_read + file_write program should pass Stage 3");
    }

    #[test]
    fn file_io_enforces_osfs_contracts_and_new_intrinsics_typecheck() {
        // 1. file_read without r [OsFs] must fail Rule 3 contract check
        let missing_read_osfs = r#"
            fn main() -> Int r [] w [] {
                loan {
                    let raw = file_read("cfg.txt");
                    return raw.len();
                }
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/fs_contract.aware", &parse(missing_read_osfs), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("file_read")
                    && e.message.contains("r [OsFs]")
            }),
            "expected r [OsFs] contract error for file_read, got: {errs:?}"
        );

        // 2. file_write without w [OsFs] must fail Rule 3 contract check
        let missing_write_osfs = r#"
            fn main() -> Int r [] w [] {
                file_write("out.txt", "hello");
                return 0;
            }
        "#;
        let errs = audit_in_memory(
            "game/fs_contract.aware",
            &parse(missing_write_osfs),
            None,
            &[],
        )
        .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("file_write")
                    && e.message.contains("w [OsFs]")
            }),
            "expected w [OsFs] contract error for file_write, got: {errs:?}"
        );

        // 3. Transitive caller omitting r [OsFs] / w [OsFs] must also fail
        let transitive_missing = r#"
            fn write_helper() -> Void r [] w [OsFs] {
                file_write("out.txt", "hi");
            }
            fn main() -> Int r [] w [] {
                write_helper();
                return 0;
            }
        "#;
        let errs = audit_in_memory(
            "game/fs_contract.aware",
            &parse(transitive_missing),
            None,
            &[],
        )
        .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("write_helper")
                    && e.message.contains("w [OsFs]")
            }),
            "expected transitive w [OsFs] contract error, got: {errs:?}"
        );

        // 4. Valid: file_read with r [OsFs], file_write with w [OsFs], pure sin/cos,
        //    non-allocating byte_at/find inside a loop without brief, and float_to_str inside brief.
        let valid_all = r#"
            fn trig_pure(x: Float) -> Float r [] w [] {
                return sin(x) + cos(x);
            }

            fn main() -> Int r [OsFs] w [OsFs] {
                let s = "hello=world";
                let mut byte_sum = 0;
                for i in 0..s.len() {
                    // Non-allocating .byte_at and .find require no brief block in loops
                    byte_sum += s.byte_at(i);
                }
                let eq_idx = s.find("=");
                let v = trig_pure(0.5);
                brief {
                    let formatted = "v=" + float_to_str(v);
                    file_write("out.txt", formatted);
                }
                loan {
                    let back = file_read("out.txt");
                    byte_sum += back.byte_at(0);
                }
                return byte_sum + eq_idx;
            }
        "#;
        audit_in_memory("game/intrinsics_ok.aware", &parse(valid_all), None, &[])
            .expect("valid OsFs + sin/cos + byte_at/find + float_to_str should pass Stage 3");

        // 5. Type errors on sin/cos/byte_at/find/float_to_str and loop brief check on float_to_str
        let bad_types = r#"
            fn main() -> Int r [] w [] {
                let a = sin(1);
                let b = cos("0");
                let c = float_to_str(42);
                let s = "abc";
                let d = s.byte_at("0");
                let e = s.find(123);
                let mut acc = c.len() + d + e;
                for i in 0..3 {
                    let t = float_to_str(i as Float);
                    acc += t.len();
                }
                return acc + (a as Int) + (b as Int);
            }
        "#;
        let errs =
            audit_in_memory("game/bad_intrinsics.aware", &parse(bad_types), None, &[]).unwrap_err();
        assert!(errs.iter().any(|e| e.message.contains("sin(...)")));
        assert!(errs.iter().any(|e| e.message.contains("cos(...)")));
        assert!(errs.iter().any(|e| e.message.contains("float_to_str(...)")));
        assert!(errs.iter().any(|e| e.message.contains("byte_at")));
        assert!(errs.iter().any(|e| e.message.contains("find")));
        assert!(errs.iter().any(|e| {
            e.message
                .contains("temporary string construction inside a loop")
        }));
    }

    #[test]
    fn contextual_r_w_identifiers_find_from_and_float_to_str_fixed_audit() {
        // 1. Valid: r/w as struct fields, field access, locals, params alongside r [OsFs] w [OsFs]
        let valid_src = r#"
            struct Rgb { r: Int, g: Int, b: Int }
            struct Rect { w: Int, h: Int }

            fn measure(r: Int, w: Int) -> Int r [OsFs] w [OsFs] {
                let col = Rgb { r: r, g: 10, b: 20 };
                let rect = Rect { w: w, h: 480 };
                let s = "ab_ab_ab";
                let mut pos = 0;
                let mut hits = 0;
                for _i in 0..4 {
                    let found = s.find_from("ab", pos);
                    if (found < 0) {
                        break;
                    }
                    hits += 1;
                    pos = found + 2;
                }
                brief {
                    let hud = float_to_str_fixed(59.94, 2);
                    file_write("hud.txt", hud);
                }
                loan {
                    let data = file_read("hud.txt");
                    hits += data.len();
                }
                return col.r + col.g + col.b + rect.w + rect.h + hits;
            }

            fn main() -> Int r [OsFs] w [OsFs] {
                let r = 255;
                let w = 640;
                return measure(r, w);
            }
        "#;
        audit_in_memory("game/contextual_rw.aware", &parse(valid_src), None, &[])
            .expect("contextual r/w + find_from + float_to_str_fixed should pass Stage 3");

        // 2. Type errors and loop brief check on find_from & float_to_str_fixed
        let bad_src = r#"
            fn main() -> Int r [] w [] {
                let s = "hello";
                let a = s.find_from(123, "0");
                let b = float_to_str_fixed(42, "2");
                let mut total = a + b.len();
                for i in 0..3 {
                    let t = float_to_str_fixed(i as Float, 2);
                    total += t.len();
                }
                return total;
            }
        "#;
        let errs = audit_in_memory("game/bad_v0121.aware", &parse(bad_src), None, &[]).unwrap_err();
        assert!(errs.iter().any(|e| e.message.contains("find_from")));
        assert!(errs.iter().any(|e| e.message.contains("float_to_str_fixed")));
        assert!(errs.iter().any(|e| {
            e.message
                .contains("temporary string construction inside a loop")
        }));
    }

    #[test]
    fn file_write_bytes_enforces_osfs_contract_and_data_types() {
        // 1. Direct call without w [OsFs] must fail Rule 3 contract check
        let missing_osfs = r#"
            fn main() -> Int r [] w [] {
                let bytes: [Int; 3] = [0, 65, 255];
                file_write_bytes("out.bin", bytes);
                return 0;
            }
        "#;
        let errs =
            audit_in_memory("game/bin_io.aware", &parse(missing_osfs), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("file_write_bytes")
                    && e.message.contains("w [OsFs]")
            }),
            "expected w [OsFs] contract error for file_write_bytes, got: {errs:?}"
        );

        // 2. Transitive caller omitting w [OsFs] must also fail
        let transitive_missing = r#"
            fn dump(buf: [Int; 2]) -> Void r [] w [OsFs] {
                file_write_bytes("out.bin", buf);
            }
            fn main() -> Int r [] w [] {
                dump([0, 1]);
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/bin_io.aware", &parse(transitive_missing), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::ReadsWritesContract
                    && e.message.contains("dump")
                    && e.message.contains("w [OsFs]")
            }),
            "expected transitive w [OsFs] contract error, got: {errs:?}"
        );

        // 3. Valid with w [OsFs] for both [Int; N] and List<Int>
        let valid_src = r#"
            fn main() -> Int r [] w [OsFs] {
                let fixed: [Int; 4] = [0, 65, 0, 255];
                file_write_bytes("fixed.bin", fixed);
                let dyn_bytes: List<Int> = List.new();
                dyn_bytes.push(0);
                dyn_bytes.push(127);
                file_write_bytes("dyn.bin", dyn_bytes);
                return 0;
            }
        "#;
        audit_in_memory("game/bin_io.aware", &parse(valid_src), None, &[])
            .expect("valid file_write_bytes with w [OsFs] should pass Stage 3");

        // 4. Reject non-Int array/string data argument
        let bad_type = r#"
            fn main() -> Int r [] w [OsFs] {
                let floats: [Float; 2] = [1.0, 2.0];
                file_write_bytes("bad1.bin", floats);
                file_write_bytes("bad2.bin", "not_bytes");
                return 0;
            }
        "#;
        let errs = audit_in_memory("game/bin_io.aware", &parse(bad_type), None, &[]).unwrap_err();
        assert!(
            errs.iter()
                .filter(|e| e.message.contains("file_write_bytes(...)") && e.message.contains("arg 2"))
                .count()
                >= 2,
            "expected type errors for non-byte data args, got: {errs:?}"
        );
    }

    #[test]
    fn cross_file_audit_errors_report_actual_file_and_unmangled_function_name() {
        let dir = std::env::temp_dir().join(format!(
            "awarec_cross_file_diag_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("game")).unwrap();
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(dir.join("bridge.lock"), "# empty\n").unwrap();

        fs::write(
            dir.join("game/synth.aware"),
            r#"
                fn render_note(pitch: Int) -> Int r [] w [] {
                    let unused_gain = 42;
                    return pitch;
                }
                fn orphan_helper() -> Int r [] w [] {
                    return 7;
                }
            "#,
        )
        .unwrap();

        let main_path = dir.join("main.aware");
        let main_src = r#"
            import "game/synth.aware";
            fn main() -> Int r [] w [] {
                return synth::render_note(440);
            }
        "#;
        fs::write(&main_path, main_src).unwrap();

        let errs = audit_project_file(&main_path, &parse(main_src)).unwrap_err();
        let _ = fs::remove_dir_all(&dir);

        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::UnreadOrDeadWrite
                    && e.file == "game/synth.aware"
                    && e.message.contains("unused_gain")
                    && e.message.contains("'render_note'")
                    && !e.message.contains("m1_synth__")
            }),
            "expected unread var error attributed to game/synth.aware with unmangled 'render_note', got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.rule == AuditRule::OrphanFunction
                    && e.file == "game/synth.aware"
                    && e.message.contains("'orphan_helper'")
                    && !e.message.contains("m1_synth__")
            }),
            "expected orphan error attributed to game/synth.aware with unmangled 'orphan_helper', got: {errs:?}"
        );
    }

    #[test]
    fn rule2_allows_let_mut_assigned_in_every_arm_of_exhaustive_match() {
        // 1. Valid: placeholder `let mut out = 0;` overwritten in every arm of exhaustive match, then read.
        let valid_src = r#"
            enum Wave { Sine, Square, Pulse(Int) }

            fn amp(w: Wave) -> Int r [] w [] {
                let mut out = 0;
                match w {
                    Wave::Sine => { out = 10; },
                    Wave::Square => { out = 20; },
                    Wave::Pulse(v) => { out = v; },
                }
                return out;
            }

            fn main() -> Int r [] w [] {
                return amp(Wave::Sine) + amp(Wave::Square) + amp(Wave::Pulse(5));
            }
        "#;
        audit_in_memory("game/match_rule2.aware", &parse(valid_src), None, &[])
            .expect("let mut assigned in every arm of exhaustive match should pass Rule 2");

        // 2. Invalid: `out` assigned in every arm of exhaustive match, but NEVER read after match -> still flagged!
        let unread_after = r#"
            enum Mode { A, B }
            fn main() -> Int r [] w [] {
                let mut out = 0;
                let m = Mode::A;
                match m {
                    Mode::A => { out = 1; },
                    Mode::B => { out = 2; },
                }
                return 0;
            }
        "#;
        let errs =
            audit_in_memory("game/match_rule2.aware", &parse(unread_after), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| e.rule == AuditRule::UnreadOrDeadWrite),
            "expected unread/dead write when out is never read after match, got: {errs:?}"
        );
    }

    #[test]
    fn in_and_inout_params_enforce_mutability_aliasing_and_types() {
        // 1. Valid: `in` struct, `inout` struct & array, pointer forwarding, shared `in`+`in`, zero r/w contracts
        let valid_src = r#"
            struct Mesh { verts: [Int; 8], count: Int }
            struct Frame { tris: [Int; 8], drawn: Int }

            fn sum_pair(in a: Mesh, in b: Mesh) -> Int r [] w [] {
                return a.count + b.count + a.verts[0] + b.verts[0];
            }

            fn write_slot(inout arr: [Int; 8], idx: Int, val: Int) -> Void r [] w [] {
                arr[idx] = val;
            }

            fn build_frame(in mesh: Mesh, inout frame: Frame) -> Void r [] w [] {
                let s = sum_pair(mesh, mesh);
                write_slot(frame.tris, 0, s);
                frame.drawn += 1;
            }

            fn main() -> Int r [] w [] {
                let mesh = Mesh { verts: [1, 2, 3, 4, 5, 6, 7, 8], count: 8 };
                let mut frame = Frame { tris: [0; 8], drawn: 0 };
                build_frame(mesh, frame);
                return frame.tris[0] + frame.drawn;
            }
        "#;
        audit_in_memory("game/ref_ok.aware", &parse(valid_src), None, &[])
            .expect("valid in/inout program should pass Stage 3");

        // 2. Reject mutating an `in` parameter inside callee
        let mutate_in = r#"
            struct Box { w: Int }
            fn bad_mutate(in b: Box) -> Void r [] w [] {
                b.w = 99;
            }
            fn main() -> Int r [] w [] {
                let b = Box { w: 1 };
                bad_mutate(b);
                return b.w;
            }
        "#;
        let errs = audit_in_memory("game/ref_bad.aware", &parse(mutate_in), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("cannot mutate field of read-only 'in' struct parameter 'b'")
            }),
            "expected read-only in mutation error, got: {errs:?}"
        );

        // 3. Reject passing immutable `let` binding to `inout`
        let immut_to_inout = r#"
            struct Box { w: Int }
            fn grow(inout b: Box) -> Void r [] w [] {
                b.w += 1;
            }
            fn main() -> Int r [] w [] {
                let b = Box { w: 1 };
                grow(b);
                return b.w;
            }
        "#;
        let errs =
            audit_in_memory("game/ref_bad.aware", &parse(immut_to_inout), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("cannot pass immutable binding 'b' to 'inout' parameter 'b'")
            }),
            "expected immutable binding to inout error, got: {errs:?}"
        );

        // 4. Reject passing `in` param to `inout` param
        let in_to_inout = r#"
            struct Box { w: Int }
            fn grow(inout b: Box) -> Void r [] w [] {
                b.w += 1;
            }
            fn forward(in b: Box) -> Void r [] w [] {
                grow(b);
            }
            fn main() -> Int r [] w [] {
                let b = Box { w: 1 };
                forward(b);
                return b.w;
            }
        "#;
        let errs =
            audit_in_memory("game/ref_bad.aware", &parse(in_to_inout), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("cannot pass read-only 'in' parameter 'b' to 'inout' parameter")
            }),
            "expected in-to-inout rejection, got: {errs:?}"
        );

        // 5. Reject aliasing same variable twice as `inout`
        let alias_inout_inout = r#"
            struct Box { w: Int }
            fn swap_w(inout a: Box, inout b: Box) -> Void r [] w [] {
                let tmp = a.w;
                a.w = b.w;
                b.w = tmp;
            }
            fn main() -> Int r [] w [] {
                let mut x = Box { w: 5 };
                swap_w(x, x);
                return x.w;
            }
        "#;
        let errs = audit_in_memory("game/ref_bad.aware", &parse(alias_inout_inout), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("aliasing error in call to 'swap_w'")
                    && e.message.contains("multiple 'inout' parameters")
            }),
            "expected inout+inout aliasing error, got: {errs:?}"
        );

        // 6. Reject aliasing same variable as both `in` and `inout` (both orders)
        let alias_in_inout = r#"
            struct Box { w: Int }
            fn add_from(in src: Box, inout dst: Box) -> Void r [] w [] {
                dst.w += src.w;
            }
            fn add_rev(inout dst: Box, in src: Box) -> Void r [] w [] {
                dst.w += src.w;
            }
            fn main() -> Int r [] w [] {
                let mut x = Box { w: 5 };
                add_from(x, x);
                add_rev(x, x);
                return x.w;
            }
        "#;
        let errs =
            audit_in_memory("game/ref_bad.aware", &parse(alias_in_inout), None, &[]).unwrap_err();
        assert!(
            errs.iter()
                .filter(|e| e.message.contains("both 'in' and 'inout'"))
                .count()
                >= 2,
            "expected in+inout aliasing errors for both orders, got: {errs:?}"
        );

        // 7. Reject `in` / `inout` on primitive types
        let bad_prim = r#"
            fn bump(inout x: Int) -> Void r [] w [] {
                x += 1;
            }
            fn main() -> Int r [] w [] {
                let mut v = 1;
                bump(v);
                return v;
            }
        "#;
        let errs = audit_in_memory("game/ref_bad.aware", &parse(bad_prim), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("'inout' parameter 'x' must have a value struct, fixed-size array '[T; N]', or slice '[T]' type")
            }),
            "expected primitive inout type error, got: {errs:?}"
        );
    }

    #[test]
    fn slice_params_enforce_mutability_aliasing_and_placement() {
        // 1. Valid: different-length fixed arrays passed to same `inout [Int]` and `in [Int]`,
        //    plus forwarding `inout [Int]` -> `in [Int]` and struct slices `inout [Vec2]`.
        let valid_src = r#"
            struct Vec2 { x: Float, y: Float }

            fn sum_ints(in xs: [Int]) -> Int r [] w [] {
                let mut total = 0;
                for i in 0..xs.len() {
                    total += xs[i];
                }
                return total;
            }

            fn sort_and_sum(inout xs: [Int]) -> Int r [] w [] {
                for i in 0..xs.len() {
                    for j in (i + 1)..xs.len() {
                        if (xs[j] < xs[i]) {
                            let tmp = xs[i];
                            xs[i] = xs[j];
                            xs[j] = tmp;
                        }
                    }
                }
                return sum_ints(xs);
            }

            fn scale_pts(inout pts: [Vec2], s: Float) -> Void r [] w [] {
                for i in 0..pts.len() {
                    pts[i].x = pts[i].x * s;
                    pts[i].y = pts[i].y * s;
                }
            }

            fn main() -> Int r [] w [] {
                let mut small = [4, 2, 1, 3];
                let mut big = [16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1];
                let s1 = sort_and_sum(small);
                let s2 = sort_and_sum(big);
                let mut pts = [Vec2 { x: 1.0, y: 2.0 }, Vec2 { x: 3.0, y: 4.0 }];
                scale_pts(pts, 2.0);
                return s1 + s2 + small[0] + big[0] + (pts[0].x as Int) + (pts[1].y as Int);
            }
        "#;
        audit_in_memory("game/slices_ok.aware", &parse(valid_src), None, &[])
            .expect("valid slice program should pass Stage 3");

        // 2. Reject mutating an `in [Int]` slice element
        let mutate_in_slice = r#"
            fn bad(in xs: [Int]) -> Int r [] w [] {
                xs[0] = 99;
                return xs[0];
            }
            fn main() -> Int r [] w [] {
                let a = [1, 2, 3];
                return bad(a);
            }
        "#;
        let errs = audit_in_memory("game/slice_bad.aware", &parse(mutate_in_slice), None, &[])
            .unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("cannot mutate element of read-only 'in' slice parameter 'xs'")),
            "expected read-only in slice mutation error, got: {errs:?}"
        );

        // 3. Reject passing an immutable array to `inout [Int]`
        let immut_to_inout = r#"
            fn zero_first(inout xs: [Int]) -> Void r [] w [] {
                xs[0] = 0;
            }
            fn main() -> Int r [] w [] {
                let a = [1, 2, 3, 4];
                zero_first(a);
                return a[0];
            }
        "#;
        let errs = audit_in_memory("game/slice_bad.aware", &parse(immut_to_inout), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("cannot pass immutable binding 'a' to 'inout' parameter 'xs'")
            }),
            "expected immutable array -> inout slice error, got: {errs:?}"
        );

        // 4. Reject passing `in [Int]` to `inout [Int]`
        let in_to_inout = r#"
            fn zero_first(inout xs: [Int]) -> Void r [] w [] {
                xs[0] = 0;
            }
            fn wrapper(in ys: [Int]) -> Int r [] w [] {
                zero_first(ys);
                return ys[0];
            }
            fn main() -> Int r [] w [] {
                let a = [1, 2];
                return wrapper(a);
            }
        "#;
        let errs = audit_in_memory("game/slice_bad.aware", &parse(in_to_inout), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("cannot pass read-only 'in' parameter 'ys' to 'inout' parameter 'xs'")
            }),
            "expected in slice -> inout slice error, got: {errs:?}"
        );

        // 5. Reject aliasing same array to `inout` + `inout` and `in` + `inout`
        let alias_slices = r#"
            fn swap_first(inout a: [Int], inout b: [Int]) -> Void r [] w [] {
                let t = a[0];
                a[0] = b[0];
                b[0] = t;
            }
            fn add_into(in src: [Int], inout dst: [Int]) -> Void r [] w [] {
                dst[0] += src[0];
            }
            fn main() -> Int r [] w [] {
                let mut arr = [5, 6, 7];
                swap_first(arr, arr);
                add_into(arr, arr);
                return arr[0];
            }
        "#;
        let errs = audit_in_memory("game/slice_bad.aware", &parse(alias_slices), None, &[])
            .unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("multiple 'inout' parameters")),
            "expected inout+inout slice aliasing error, got: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.message.contains("both 'in' and 'inout'")),
            "expected in+inout slice aliasing error, got: {errs:?}"
        );

        // 6. Reject by-value `[Int]` param, returning `[Int]`, and element type mismatch
        let bad_placement = r#"
            fn by_val(xs: [Int]) -> Int r [] w [] {
                return xs.len();
            }
            fn take_floats(in fs: [Float]) -> Int r [] w [] {
                return fs.len();
            }
            fn main() -> Int r [] w [] {
                let ints = [1, 2, 3, 4];
                return by_val(ints) + take_floats(ints);
            }
        "#;
        let errs = audit_in_memory("game/slice_bad.aware", &parse(bad_placement), None, &[])
            .unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("slice parameter 'xs' must use 'in' or 'inout' mode")),
            "expected by-value slice error, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("type mismatch for slice parameter 'fs'")
            }),
            "expected slice element type mismatch error, got: {errs:?}"
        );
    }

    #[test]
    fn disjoint_field_aliasing_and_file_read_bytes_audit_rules() {
        // 1. Valid: disjoint struct fields (`f.order` as inout, `f.tris` as in) and
        //    distinct constant array indices (`arr[0]` as inout, `arr[1]` as in).
        let valid_disjoint = r#"
            struct ScreenTri {
                depth: Float,
            }

            struct Frame {
                order: [Int; 4],
                tris: [ScreenTri; 4],
            }

            fn sort_tri_indices(inout order: [Int], in tris: [ScreenTri], count: Int) -> Void r [] w [] {
                for i in 0..count {
                    for j in (i + 1)..count {
                        let a = order[i];
                        let b = order[j];
                        if (tris[b].depth > tris[a].depth) {
                            order[i] = b;
                            order[j] = a;
                        }
                    }
                }
            }

            fn copy_depth(inout dst: ScreenTri, in src: ScreenTri) -> Void r [] w [] {
                dst.depth = src.depth;
            }

            fn main() -> Int r [] w [] {
                let mut f = Frame {
                    order: [0, 1, 2, 3],
                    tris: [
                        ScreenTri { depth: 1.0 },
                        ScreenTri { depth: 4.0 },
                        ScreenTri { depth: 2.0 },
                        ScreenTri { depth: 3.0 },
                    ],
                };
                sort_tri_indices(f.order, f.tris, 4);
                copy_depth(f.tris[0], f.tris[1]);
                return f.order[0] + (f.tris[0].depth as Int);
            }
        "#;
        audit_in_memory("game/disjoint_ok.aware", &parse(valid_disjoint), None, &[])
            .expect("disjoint struct fields and distinct const indices should pass Stage 3");

        // 2. Reject overlapping paths: same field twice (`f.a, f.a`), parent + child (`f, f.a`),
        //    and dynamic array indices (`arr[i], arr[j]`).
        let overlapping_cases = r#"
            struct Pair {
                a: [Int; 2],
                b: [Int; 2],
            }

            fn touch_two(inout x: [Int], in y: [Int]) -> Void r [] w [] {
                x[0] += y[0];
            }

            fn touch_whole_and_field(inout p: Pair, in a: [Int]) -> Void r [] w [] {
                p.b[0] += a[0];
            }

            struct Cell {
                v: Int,
            }

            fn add_cells(inout dst: Cell, in src: Cell) -> Void r [] w [] {
                dst.v += src.v;
            }

            fn main() -> Int r [] w [] {
                let mut p = Pair { a: [1, 2], b: [3, 4] };
                touch_two(p.a, p.a);
                touch_whole_and_field(p, p.a);
                let mut cells = [Cell { v: 1 }, Cell { v: 2 }];
                let i = 0;
                let j = 1;
                add_cells(cells[i], cells[j]);
                return p.a[0] + p.b[0] + cells[0].v;
            }
        "#;
        let errs = audit_in_memory(
            "game/disjoint_bad.aware",
            &parse(overlapping_cases),
            None,
            &[],
        )
        .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message.contains("aliasing error in call to 'touch_two'")
                    && e.message.contains("p.a")
            }),
            "expected same-field aliasing error for p.a/p.a, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("aliasing error in call to 'touch_whole_and_field'")
                    && e.message.contains("overlaps")
            }),
            "expected parent/child aliasing error for p/p.a, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.message.contains("aliasing error in call to 'add_cells'")
                    && e.message.contains("cells[...]")
            }),
            "expected conservative dynamic-index aliasing error for cells[i]/cells[j], got: {errs:?}"
        );

        // 3. `file_read_bytes` enforces `r [OsFs]` and String/Str<N> path type
        let missing_osfs = r#"
            fn main() -> Int r [] w [] {
                let raw = file_read_bytes("sound.wav");
                return raw.len();
            }
        "#;
        let errs =
            audit_in_memory("game/read_bytes_no_osfs.aware", &parse(missing_osfs), None, &[])
                .unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.rule == AuditRule::ReadsWritesContract && e.message.contains("OsFs")),
            "expected r [OsFs] contract error for file_read_bytes, got: {errs:?}"
        );

        let bad_arg = r#"
            fn main() -> Int r [OsFs] w [] {
                let raw = file_read_bytes(123);
                return raw.len();
            }
        "#;
        let errs =
            audit_in_memory("game/read_bytes_bad_arg.aware", &parse(bad_arg), None, &[])
                .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("type mismatch in 'file_read_bytes(...)'")
            }),
            "expected type mismatch error for file_read_bytes(123), got: {errs:?}"
        );

        let valid_read_bytes = r#"
            fn main() -> Int r [OsFs] w [] {
                let raw = file_read_bytes("sound.wav");
                return raw.len() + raw.get(0);
            }
        "#;
        audit_in_memory(
            "game/read_bytes_ok.aware",
            &parse(valid_read_bytes),
            None,
            &[],
        )
        .expect("file_read_bytes with r [OsFs] should pass Stage 3");
    }

    #[test]
    fn parallel_for_enforces_purity_index_writes_aliasing_and_no_nesting() {
        // 1. Valid pure `parallel_for`: index-only writes, read-only outer scalar & array,
        //    pure helper calls, struct field writes at [i], and disjoint struct fields.
        let valid_src = r#"
            struct Pair {
                a: Float,
                b: Float,
            }

            fn pure_kernel(x: Float, scale: Float) -> Float r [] w [] {
                return sqrt(x * x + scale * scale) + sin(x);
            }

            fn run_parallel(in src: [Float], inout dst: [Pair], scale: Float, n: Int) -> Void r [] w [] {
                parallel_for i in 0..n {
                    let v = pure_kernel(src[i], scale);
                    dst[i].a = v;
                    dst[i].b = v * 0.5;
                }
            }

            fn main() -> Int r [] w [] {
                let src = [1.0, 2.0, 3.0, 4.0];
                let mut dst = [Pair { a: 0.0, b: 0.0 }; 4];
                run_parallel(src, dst, 2.5, 4);
                return (dst[0].a + dst[3].b) as Int;
            }
        "#;
        audit_in_memory("game/par_ok.aware", &parse(valid_src), None, &[])
            .expect("pure race-free parallel_for should pass Stage 3");

        // 2a. Reject calling an OsFs / OsConsole function inside parallel_for
        let impure_osfs = r#"
            fn main() -> Int r [OsFs] w [OsFs] {
                let mut out = [0; 4];
                parallel_for i in 0..4 {
                    let raw = file_read_bytes("a.bin");
                    out[i] = raw.len();
                }
                return out[0];
            }
        "#;
        let errs =
            audit_in_memory("game/par_bad_osfs.aware", &parse(impure_osfs), None, &[]).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("impure call to 'file_read_bytes' is not allowed inside 'parallel_for'")
            }),
            "expected impure OsFs call rejection inside parallel_for, got: {errs:?}"
        );

        let (lock, bridge) = sample_bridge();
        let impure_bridge = r#"
            fn main() -> Int r [] w [OsConsole] {
                let mut out = [0; 4];
                parallel_for i in 0..4 {
                    os_log("i", i);
                    out[i] = i;
                }
                return out[0];
            }
        "#;
        let errs = audit_in_memory(
            "game/par_bad_bridge.aware",
            &parse(impure_bridge),
            Some(&lock),
            &bridge,
        )
        .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("impure call to 'os_log' is not allowed inside 'parallel_for'")
            }),
            "expected impure bridge call rejection inside parallel_for, got: {errs:?}"
        );

        // 2b. Reject mutating an outer scalar variable inside parallel_for
        let mutate_scalar = r#"
            fn main() -> Int r [] w [] {
                let src = [1, 2, 3, 4];
                let mut total = 0;
                parallel_for i in 0..4 {
                    total += src[i];
                }
                return total;
            }
        "#;
        let errs =
            audit_in_memory("game/par_bad_scalar.aware", &parse(mutate_scalar), None, &[])
                .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("cannot mutate outer variable 'total' inside 'parallel_for'")
            }),
            "expected outer scalar mutation rejection inside parallel_for, got: {errs:?}"
        );

        // 2c. Reject writing to non-`i` indices (`out[j]` and `out[i + 1]`)
        let bad_indices = r#"
            fn main() -> Int r [] w [] {
                let mut out = [0; 8];
                let j = 2;
                parallel_for i in 0..4 {
                    out[j] = i;
                    out[i + 1] = i;
                }
                return out[0];
            }
        "#;
        let errs =
            audit_in_memory("game/par_bad_idx.aware", &parse(bad_indices), None, &[]).unwrap_err();
        assert!(
            errs.iter()
                .filter(|e| {
                    e.message
                        .contains("at non-loop index inside 'parallel_for'")
                })
                .count()
                >= 2,
            "expected non-loop index write rejections for out[j] and out[i + 1], got: {errs:?}"
        );

        // 2d. Reject read/write aliasing on written array at non-`i` index (`out[i] = out[i + 1]`)
        let rw_race = r#"
            fn main() -> Int r [] w [] {
                let mut out = [1, 2, 3, 4, 5];
                parallel_for i in 0..4 {
                    out[i] = out[i + 1];
                }
                return out[0];
            }
        "#;
        let errs = audit_in_memory("game/par_bad_race.aware", &parse(rw_race), None, &[])
            .unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message.contains("data race in 'parallel_for'")
                    && e.message.contains("overlaps written array/slice 'out'")
            }),
            "expected read/write data-race rejection for out[i + 1], got: {errs:?}"
        );

        // 2e. Reject nested `parallel_for`, `brief`, `loan`, `List.push`, `return`, `break`
        let bad_nested = r#"
            fn main() -> Int r [] w [] {
                let mut out = [0; 4];
                parallel_for i in 0..4 {
                    parallel_for j in 0..4 {
                        out[i] = j;
                    }
                    if (i == 2) {
                        break;
                    }
                    if (i == 3) {
                        return 1;
                    }
                }
                return out[0];
            }
        "#;
        let errs =
            audit_in_memory("game/par_bad_nested.aware", &parse(bad_nested), None, &[])
                .unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("nested 'parallel_for' is not allowed")),
            "expected nested parallel_for error, got: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.message.contains("'break' is not allowed inside a 'parallel_for'")),
            "expected break inside parallel_for error, got: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.message.contains("'return' is not allowed inside a 'parallel_for'")),
            "expected return inside parallel_for error, got: {errs:?}"
        );

        let bad_alloc = r#"
            fn main() -> Int r [] w [] {
                let mut out = [0; 4];
                let mut xs: List<Int> = List.new();
                parallel_for i in 0..4 {
                    brief {
                        let s = "v" + int_to_str(i);
                        out[i] = s.len();
                    }
                    xs.push(i);
                }
                return out[0] + xs.len();
            }
        "#;
        let errs =
            audit_in_memory("game/par_bad_alloc.aware", &parse(bad_alloc), None, &[]).unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.message.contains("'brief' arena blocks are not allowed inside 'parallel_for'")),
            "expected brief inside parallel_for error, got: {errs:?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.message.contains("heap 'List' mutation '.push()' is not allowed inside 'parallel_for'")),
            "expected List.push inside parallel_for error, got: {errs:?}"
        );
    }

    #[test]
    fn gfx3d_bridge_enforces_display_capability_and_slice_types() {
        let dir = std::env::temp_dir().join(format!(
            "awarec_gfx3d_audit_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("os_bridge")).unwrap();
        std::fs::write(
            dir.join("os_bridge/io.aware"),
            include_str!("../os_bridge/io.aware"),
        )
        .unwrap();
        std::fs::write(
            dir.join("os_bridge/fs.aware"),
            include_str!("../os_bridge/fs.aware"),
        )
        .unwrap();
        std::fs::write(
            dir.join("os_bridge/proc.aware"),
            include_str!("../os_bridge/proc.aware"),
        )
        .unwrap();
        std::fs::write(
            dir.join("os_bridge/sdl3.aware"),
            include_str!("../os_bridge/sdl3.aware"),
        )
        .unwrap();
        std::fs::write(
            dir.join("os_bridge/gfx3d.aware"),
            include_str!("../os_bridge/gfx3d.aware"),
        )
        .unwrap();
        std::fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        std::fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        std::fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        // 1. Valid: full gfx3d lifecycle (11-float UV mesh + RGBA texture + GLB loading) with r [Display, Input, OsFs] w [Display]
        let ok_src = r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [Display, Input, OsFs] w [Display] {
                let ok = gfx3d_open("Test 3D", 640, 480);
                if (ok == 0) {
                    return 0;
                }
                let verts = [
                    0.0, 0.5, 0.0,  0.0, 0.0, 1.0,  1.0, 0.2, 0.2,  0.5, 1.0,
                   -0.5,-0.5, 0.0,  0.0, 0.0, 1.0,  0.2, 1.0, 0.2,  0.0, 0.0,
                    0.5,-0.5, 0.0,  0.0, 0.0, 1.0,  0.2, 0.2, 1.0,  1.0, 0.0
                ];
                let idx = [0, 1, 2];
                let tex_rgba = [
                    255, 255, 255, 255,  40,  40,  40, 255,
                     40,  40,  40, 255, 255, 255, 255, 255
                ];
                let model = [
                    1.0, 0.0, 0.0, 0.0,
                    0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    0.0, 0.0, 0.0, 1.0
                ];
                let mesh = gfx3d_mesh_create(verts, idx);
                let tex = gfx3d_texture_create(tex_rgba, 2, 2);
                let prim_count = gfx3d_glb_primitive_count("asset.glb");
                let glb_mesh = gfx3d_load_glb_mesh("asset.glb");
                let glb_tex = gfx3d_load_glb_texture("asset.glb");
                let glb_mesh_at = gfx3d_load_glb_mesh_at("asset.glb", 0);
                let glb_tex_at = gfx3d_load_glb_texture_at("asset.glb", 0);
                gfx3d_set_camera(0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 60.0, 0.1, 100.0);
                gfx3d_set_light(-0.5, -1.0, -0.5, 1.0, 1.0, 1.0);
                gfx3d_set_ambient(0.05, 0.05, 0.12);
                gfx3d_point_light_set(0, -2.0, 1.5, 2.0, 1.0, 0.2, 0.2, 2.0, 8.0);
                gfx3d_point_light_set(1, 2.0, 1.5, 2.0, 0.2, 0.4, 1.0, 2.0, 8.0);
                gfx3d_point_light_disable(1);
                gfx3d_point_lights_clear();
                gfx3d_shadows_set_enabled(1);
                gfx3d_shadows_set_bounds(12.0, 0.5, 40.0);
                gfx3d_shadows_set_bias(0.002);
                gfx3d_shadows_set_cast(0);
                gfx3d_shadows_set_cast(1);
                let quit = gfx3d_poll_event();
                if (quit == 0 && prim_count >= 0) {
                    gfx3d_begin_frame(0.1, 0.1, 0.15);
                    gfx3d_bind_texture(tex);
                    gfx3d_draw_mesh(mesh, model);
                    gfx3d_bind_texture(glb_tex);
                    gfx3d_draw_mesh(glb_mesh, model);
                    gfx3d_bind_texture(glb_tex_at);
                    gfx3d_draw_mesh(glb_mesh_at, model);
                    gfx3d_bind_texture(0);
                    gfx3d_end_frame();
                }
                let name = gfx3d_backend_name();
                let ver = gfx3d_version_string();
                gfx3d_texture_destroy(tex);
                gfx3d_mesh_destroy(mesh);
                gfx3d_close();
                return name.len() + ver.len();
            }
        "#;
        let ok_path = dir.join("ok.aware");
        std::fs::write(&ok_path, ok_src).unwrap();
        audit_project_file(&ok_path, &parse(ok_src))
            .expect("valid gfx3d program should pass Stage 3");

        // 1b. Pure count query & cached doc open/count/close succeed with r [OsFs] w [] (no Display needed)
        let count_only_src = r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [OsFs] w [] {
                let c0 = gfx3d_glb_primitive_count("asset.glb");
                let doc = gfx3d_glb_open("asset.glb");
                let c1 = gfx3d_glb_doc_primitive_count(doc);
                gfx3d_glb_close(doc);
                return c0 + c1;
            }
        "#;
        let count_only_path = dir.join("count_only.aware");
        std::fs::write(&count_only_path, count_only_src).unwrap();
        audit_project_file(&count_only_path, &parse(count_only_src))
            .expect("gfx3d_glb_open / doc_primitive_count / close should succeed with r [OsFs] w []");

        // 1b2. Cached doc upload functions need w [Display] only (no OsFs needed once doc handle is passed)
        let doc_upload_src = r#"
            import "os_bridge/gfx3d.aware";

            fn upload_part(doc: Int, idx: Int) -> Int r [] w [Display] {
                let n = gfx3d_glb_doc_primitive_count(doc);
                let m = gfx3d_glb_doc_load_mesh(doc, idx);
                let t = gfx3d_glb_doc_load_texture(doc, idx);
                gfx3d_glb_close(doc);
                return n + m + t;
            }

            fn main() -> Int r [OsFs] w [Display] {
                let doc = gfx3d_glb_open("asset.glb");
                return upload_part(doc, 0);
            }
        "#;
        let doc_upload_path = dir.join("doc_upload.aware");
        std::fs::write(&doc_upload_path, doc_upload_src).unwrap();
        audit_project_file(&doc_upload_path, &parse(doc_upload_src))
            .expect("gfx3d_glb_doc_load_mesh / texture should succeed with r [] w [Display]");

        // 1c. Reject calling GLB open/query/load functions without r [OsFs]
        let no_fs_src = r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [] w [Display] {
                let d = gfx3d_glb_open("asset.glb");
                let c = gfx3d_glb_primitive_count("asset.glb");
                let m = gfx3d_load_glb_mesh("asset.glb");
                let t = gfx3d_load_glb_texture("asset.glb");
                let m2 = gfx3d_load_glb_mesh_at("asset.glb", 0);
                let t2 = gfx3d_load_glb_texture_at("asset.glb", 0);
                return d + c + m + t + m2 + t2;
            }
        "#;
        let no_fs_path = dir.join("no_fs.aware");
        std::fs::write(&no_fs_path, no_fs_src).unwrap();
        let errs = audit_project_file(&no_fs_path, &parse(no_fs_src)).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message.contains("OsFs") && e.message.contains("gfx3d_glb_open")
            }) && errs.iter().any(|e| {
                e.message.contains("OsFs") && e.message.contains("gfx3d_glb_primitive_count")
            }) && errs.iter().any(|e| {
                e.message.contains("OsFs") && e.message.contains("gfx3d_load_glb_mesh_at")
            }) && errs.iter().any(|e| {
                e.message.contains("OsFs") && e.message.contains("gfx3d_load_glb_texture_at")
            }),
            "expected r [OsFs] capability rejection for GLB loader calls, got: {errs:?}"
        );

        // 1d. Reject calling gfx3d_load_glb_*_at and gfx3d_glb_doc_load_* without w [Display]
        let no_disp_glb_src = r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [OsFs] w [] {
                let doc = gfx3d_glb_open("asset.glb");
                let m = gfx3d_load_glb_mesh_at("asset.glb", 0);
                let t = gfx3d_load_glb_texture_at("asset.glb", 0);
                let dm = gfx3d_glb_doc_load_mesh(doc, 0);
                let dt = gfx3d_glb_doc_load_texture(doc, 0);
                gfx3d_glb_close(doc);
                return m + t + dm + dt;
            }
        "#;
        let no_disp_glb_path = dir.join("no_disp_glb.aware");
        std::fs::write(&no_disp_glb_path, no_disp_glb_src).unwrap();
        let errs = audit_project_file(&no_disp_glb_path, &parse(no_disp_glb_src)).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_load_glb_mesh_at")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_load_glb_texture_at")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_glb_doc_load_mesh")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_glb_doc_load_texture")
            }),
            "expected w [Display] capability rejection for GLB loader calls, got: {errs:?}"
        );

        // 2. Reject calling gfx3d_open / gfx3d_texture_create / gfx3d_bind_texture / gfx3d_draw_mesh without w [Display]
        let no_cap_src = r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [] w [] {
                let ok = gfx3d_open("No Cap", 640, 480);
                let px = [255, 255, 255, 255];
                let tex = gfx3d_texture_create(px, 1, 1);
                gfx3d_bind_texture(tex);
                let model = [
                    1.0, 0.0, 0.0, 0.0,
                    0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    0.0, 0.0, 0.0, 1.0
                ];
                gfx3d_draw_mesh(ok, model);
                gfx3d_set_ambient(0.05, 0.05, 0.12);
                gfx3d_point_light_set(0, 0.0, 1.0, 2.0, 1.0, 0.5, 0.2, 1.5, 6.0);
                gfx3d_point_light_disable(0);
                gfx3d_point_lights_clear();
                gfx3d_shadows_set_enabled(1);
                gfx3d_shadows_set_bounds(12.0, 0.5, 40.0);
                gfx3d_shadows_set_bias(0.002);
                gfx3d_shadows_set_cast(0);
                gfx3d_texture_destroy(tex);
                return 0;
            }
        "#;
        let no_cap_path = dir.join("no_cap.aware");
        std::fs::write(&no_cap_path, no_cap_src).unwrap();
        let errs = audit_project_file(&no_cap_path, &parse(no_cap_src)).unwrap_err();
        assert!(
            errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_texture_create")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_bind_texture")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_texture_destroy")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_set_ambient")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_point_light_set")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_point_light_disable")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_point_lights_clear")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_shadows_set_enabled")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_shadows_set_bounds")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_shadows_set_bias")
            }) && errs.iter().any(|e| {
                e.message.contains("Display") && e.message.contains("gfx3d_shadows_set_cast")
            }),
            "expected w [Display] capability rejection for gfx3d texture, ambient, point light, and shadow calls, got: {errs:?}"
        );

        // 3. Reject wrong slice element type passed to gfx3d_mesh_create and gfx3d_texture_create
        let bad_slice_src = r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [] w [Display] {
                let wrong_verts = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
                let idx = [0, 1, 2];
                let h = gfx3d_mesh_create(wrong_verts, idx);
                let wrong_px = [1.0, 1.0, 1.0, 1.0];
                let t = gfx3d_texture_create(wrong_px, 1, 1);
                return h + t;
            }
        "#;
        let bad_slice_path = dir.join("bad_slice.aware");
        std::fs::write(&bad_slice_path, bad_slice_src).unwrap();
        let errs = audit_project_file(&bad_slice_path, &parse(bad_slice_src)).unwrap_err();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("type mismatch for slice parameter 'verts' of 'gfx3d_mesh_create'")
            }),
            "expected slice type mismatch error on gfx3d_mesh_create, got: {errs:?}"
        );
        assert!(
            errs.iter().any(|e| {
                e.message
                    .contains("type mismatch for slice parameter 'rgba' of 'gfx3d_texture_create'")
            }),
            "expected slice type mismatch error on gfx3d_texture_create, got: {errs:?}"
        );
    }

    #[test]
    fn root_relative_os_bridge_import_works_from_nested_subdir_alongside_relative_paths() {
        let dir = std::env::temp_dir().join(format!(
            "awarec_root_rel_bridge_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("os_bridge")).unwrap();
        std::fs::create_dir_all(dir.join("examples/showcase")).unwrap();
        std::fs::write(dir.join("os_bridge/io.aware"), include_str!("../os_bridge/io.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/fs.aware"), include_str!("../os_bridge/fs.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/proc.aware"), include_str!("../os_bridge/proc.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/sdl3.aware"), include_str!("../os_bridge/sdl3.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/gfx3d.aware"), include_str!("../os_bridge/gfx3d.aware")).unwrap();
        std::fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        std::fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        std::fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        // 1. Project-root-relative `import "os_bridge/gfx3d.aware";` from `examples/showcase/main.aware`
        let root_rel_src = r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [Display, Input] w [Display] {
                let d = gfx3d_key_down(KEY_1) + gfx3d_key_down(KEY_0);
                gfx3d_shadows_set_cast(0);
                gfx3d_shadows_set_cast(1);
                let name = gfx3d_backend_name();
                return d + name.len();
            }
        "#;
        let sub_main = dir.join("examples/showcase/main.aware");
        std::fs::write(&sub_main, root_rel_src).unwrap();
        let audited = audit_project_file(&sub_main, &parse(root_rel_src))
            .expect("root-relative os_bridge import from nested subdir should pass Stage 3");
        assert!(
            audited.imported_files.iter().any(|p| p == "os_bridge/gfx3d.aware"),
            "expected os_bridge/gfx3d.aware in imported_files, got: {:?}",
            audited.imported_files
        );

        // 2. Existing parent-relative `import "../../os_bridge/gfx3d.aware";` continues to work unchanged
        let rel_src = r#"
            import "../../os_bridge/gfx3d.aware";

            fn main() -> Int r [Display] w [] {
                let name = gfx3d_backend_name();
                return name.len();
            }
        "#;
        let sub_rel = dir.join("examples/showcase/rel.aware");
        std::fs::write(&sub_rel, rel_src).unwrap();
        let audited_rel = audit_project_file(&sub_rel, &parse(rel_src))
            .expect("relative ../../os_bridge/gfx3d.aware import should still pass Stage 3");
        assert!(
            audited_rel.imported_files.iter().any(|p| p == "os_bridge/gfx3d.aware"),
            "expected os_bridge/gfx3d.aware in imported_files, got: {:?}",
            audited_rel.imported_files
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mock_bridge_override_audit_rules_and_signature_checks() {
        let dir = std::env::temp_dir().join(format!("awarec_mock_audit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("os_bridge")).unwrap();
        std::fs::write(dir.join("os_bridge/io.aware"), include_str!("../os_bridge/io.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/fs.aware"), include_str!("../os_bridge/fs.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/proc.aware"), include_str!("../os_bridge/proc.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/sdl3.aware"), include_str!("../os_bridge/sdl3.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/gfx3d.aware"), include_str!("../os_bridge/gfx3d.aware")).unwrap();
        std::fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        std::fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        std::fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        // 1. Valid mock in test_mode = true (also validates Rule 1 stub reachability,
        //    Rule 2 with MockState component, and Rule 3 contract propagation).
        let ok_src = r#"
            import "os_bridge/fs.aware";

            comp MockFs {
                calls: Int,
            }

            fn fake_read(path: String) -> String r [MockFs] w [MockFs] {
                MockFs[0].calls = MockFs[0].calls + path.len();
                return "stubbed";
            }

            fn prod_loader(p: String) -> Int r [OsFs] w [] {
                let txt = fs_read(p);
                return txt.len();
            }

            fn main() -> Int r [MockFs, OsFs] w [MockFs] {
                MockFs[0].calls = 1;
                let mut total = 0;
                mock (fs_read => fake_read) {
                    total += prod_loader("abc");
                }
                return total + MockFs[0].calls;
            }
        "#;
        let ok_path = dir.join("ok_mock.aware");
        std::fs::write(&ok_path, ok_src).unwrap();
        audit_project_file_with_options(&ok_path, &parse(ok_src), true)
            .expect("valid mock block must pass Stage 3 in test mode");

        // 2. Non-test build rejects `mock (...)` cleanly.
        let non_test_errs = audit_project_file_with_options(&ok_path, &parse(ok_src), false)
            .expect_err("mock must be rejected when test_mode is false");
        assert!(
            non_test_errs
                .iter()
                .any(|e| e.rule == AuditRule::OsBridge && e.message.contains("awarec test")),
            "expected test-mode error, got: {non_test_errs:?}"
        );

        // 3. Signature mismatch (wrong parameter type & wrong return type) rejected.
        let bad_sig_src = r#"
            import "os_bridge/fs.aware";

            fn wrong_read(path: Int) -> Int r [] w [] {
                return path + 1;
            }

            fn main() -> Int r [OsFs] w [] {
                mock (fs_read => wrong_read) {
                    let s = fs_read("x");
                    return s.len();
                }
            }
        "#;
        let bad_sig_path = dir.join("bad_sig.aware");
        std::fs::write(&bad_sig_path, bad_sig_src).unwrap();
        let sig_errs = audit_project_file_with_options(&bad_sig_path, &parse(bad_sig_src), true)
            .expect_err("mismatched stub signature must fail Stage 3");
        assert!(
            sig_errs.iter().any(|e| e.rule == AuditRule::TypeSafety
                && e.message.contains("expects type 'String', stub has 'Int'")),
            "expected parameter type mismatch error, got: {sig_errs:?}"
        );
        assert!(
            sig_errs.iter().any(|e| e.rule == AuditRule::TypeSafety
                && e.message.contains("bridge returns 'String', stub returns 'Int'")),
            "expected return type mismatch error, got: {sig_errs:?}"
        );

        // 4. Parameter mode mismatch (`in [Int]` vs `inout [Int]`) rejected.
        let bad_mode_src = r#"
            import "os_bridge/gfx3d.aware";

            fn wrong_tex(inout rgba: [Int], w: Int, h: Int) -> Int r [] w [] {
                rgba[0] = 0;
                return w + h;
            }

            fn main() -> Int r [] w [Display] {
                let px: [Int; 4] = [255, 255, 255, 255];
                mock (gfx3d_texture_create => wrong_tex) {
                    return gfx3d_texture_create(px, 1, 1);
                }
            }
        "#;
        let bad_mode_path = dir.join("bad_mode.aware");
        std::fs::write(&bad_mode_path, bad_mode_src).unwrap();
        let mode_errs = audit_project_file_with_options(&bad_mode_path, &parse(bad_mode_src), true)
            .expect_err("parameter mode mismatch must fail Stage 3");
        assert!(
            mode_errs.iter().any(|e| e.rule == AuditRule::TypeSafety
                && e.message.contains("expects 'in' passing mode, stub uses 'inout'")),
            "expected parameter mode mismatch error, got: {mode_errs:?}"
        );

        // 5. Mocking a non-bridge core function rejected.
        let bad_target_src = r#"
            fn core_helper(x: Int) -> Int r [] w [] {
                return x + 1;
            }

            fn stub_helper(x: Int) -> Int r [] w [] {
                return x + 2;
            }

            fn main() -> Int r [] w [] {
                mock (core_helper => stub_helper) {
                    return core_helper(5);
                }
            }
        "#;
        let bad_target_path = dir.join("bad_target.aware");
        std::fs::write(&bad_target_path, bad_target_src).unwrap();
        let target_errs =
            audit_project_file_with_options(&bad_target_path, &parse(bad_target_src), true)
                .expect_err("mocking a core function must be rejected");
        assert!(
            target_errs
                .iter()
                .any(|e| e.rule == AuditRule::OsBridge && e.message.contains("cannot mock core function")),
            "expected core function mock rejection, got: {target_errs:?}"
        );

        // 6. `mock` inside `parallel_for` rejected.
        let par_mock_src = r#"
            import "os_bridge/fs.aware";

            fn fake_exists(path: String) -> Bool r [] w [] {
                return path.len() > 0;
            }

            fn main() -> Int r [OsFs] w [] {
                let mut out: [Int; 4] = [0; 4];
                parallel_for i in 0..4 {
                    mock (fs_exists => fake_exists) {
                        out[i] = i;
                    }
                }
                return out[0];
            }
        "#;
        let par_mock_path = dir.join("par_mock.aware");
        std::fs::write(&par_mock_path, par_mock_src).unwrap();
        let par_errs = audit_project_file_with_options(&par_mock_path, &parse(par_mock_src), true)
            .expect_err("mock inside parallel_for must be rejected");
        assert!(
            par_errs
                .iter()
                .any(|e| e.message.contains("not allowed inside 'parallel_for'")),
            "expected parallel_for mock rejection, got: {par_errs:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn forall_property_test_audit_rules_types_and_test_mode() {
        let dir = std::env::temp_dir().join(format!("awarec_forall_audit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("os_bridge")).unwrap();
        std::fs::write(dir.join("os_bridge/io.aware"), include_str!("../os_bridge/io.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/fs.aware"), include_str!("../os_bridge/fs.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/proc.aware"), include_str!("../os_bridge/proc.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/sdl3.aware"), include_str!("../os_bridge/sdl3.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/gfx3d.aware"), include_str!("../os_bridge/gfx3d.aware")).unwrap();
        std::fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        std::fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        std::fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        // 1. Valid forall across Int, Float, Bool, String composed with mock + assert in test mode
        let ok_src = r#"
            import "os_bridge/fs.aware";

            comp PropHits {
                n: Int,
            }

            fn fake_exists(path: String) -> Bool r [PropHits] w [PropHits] {
                PropHits[0].n = PropHits[0].n + path.len();
                return true;
            }

            fn main() -> Int r [PropHits, OsFs] w [PropHits] {
                PropHits[0].n = 0;
                forall (x: Int, y: Float, flag: Bool, s: String) runs = 50, seed = 7 {
                    assert(x + 0 == x, "identity");
                    assert(s.len() >= 0, "non-negative string len");
                    mock (fs_exists => fake_exists) {
                        if (flag && !fs_exists("ok")) {
                            return false;
                        }
                    }
                    return (y - y) == 0.0;
                }
                return PropHits[0].n;
            }
        "#;
        let ok_path = dir.join("ok_forall.aware");
        std::fs::write(&ok_path, ok_src).unwrap();
        audit_project_file_with_options(&ok_path, &parse(ok_src), true)
            .expect("valid forall + mock must pass Stage 3 in test mode");

        // 2. Non-test mode rejects forall
        let non_test_errs = audit_project_file_with_options(&ok_path, &parse(ok_src), false)
            .expect_err("forall must be rejected in non-test mode");
        assert!(
            non_test_errs
                .iter()
                .any(|e| e.rule == AuditRule::OsBridge && e.message.contains("awarec test")),
            "expected non-test mode rejection, got: {non_test_errs:?}"
        );

        // 3. Unsupported generated type (List<Int>) rejected
        let bad_ty_src = r#"
            fn main() -> Int r [] w [] {
                forall (xs: List<Int>) {
                    return xs.len() >= 0;
                }
                return 0;
            }
        "#;
        let bad_ty_path = dir.join("bad_ty.aware");
        std::fs::write(&bad_ty_path, bad_ty_src).unwrap();
        let ty_errs = audit_project_file_with_options(&bad_ty_path, &parse(bad_ty_src), true)
            .expect_err("unsupported forall param type List<Int> must fail Stage 3");
        assert!(
            ty_errs
                .iter()
                .any(|e| e.rule == AuditRule::TypeSafety && e.message.contains("unsupported generated parameter type 'List<Int>'")),
            "expected unsupported param type error, got: {ty_errs:?}"
        );

        // 4. Non-Bool return inside forall rejected
        let bad_ret_src = r#"
            fn main() -> Int r [] w [] {
                forall (x: Int) {
                    return x;
                }
                return 0;
            }
        "#;
        let bad_ret_path = dir.join("bad_ret.aware");
        std::fs::write(&bad_ret_path, bad_ret_src).unwrap();
        let ret_errs = audit_project_file_with_options(&bad_ret_path, &parse(bad_ret_src), true)
            .expect_err("non-Bool return inside forall must fail Stage 3");
        assert!(
            ret_errs
                .iter()
                .any(|e| e.rule == AuditRule::TypeSafety && e.message.contains("expected 'Bool', found 'Int'")),
            "expected Bool return mismatch error, got: {ret_errs:?}"
        );

        // 5. Rule 2 catches unread generated forall parameter
        let unread_src = r#"
            fn main() -> Int r [] w [] {
                forall (x: Int, unused_y: Int) {
                    return x == x;
                }
                return 0;
            }
        "#;
        let unread_path = dir.join("unread_param.aware");
        std::fs::write(&unread_path, unread_src).unwrap();
        let unread_errs = audit_project_file_with_options(&unread_path, &parse(unread_src), true)
            .expect_err("unread forall param must be rejected under Rule 2");
        assert!(
            unread_errs
                .iter()
                .any(|e| e.rule == AuditRule::UnreadOrDeadWrite && e.message.contains("unused_y")),
            "expected Rule 2 unread param error, got: {unread_errs:?}"
        );

        // 6. forall inside parallel_for rejected
        let par_src = r#"
            fn main() -> Int r [] w [] {
                let mut out: [Int; 4] = [0; 4];
                parallel_for i in 0..4 {
                    forall (x: Int) {
                        return x == x;
                    }
                    out[i] = i;
                }
                return out[0];
            }
        "#;
        let par_path = dir.join("par_forall.aware");
        std::fs::write(&par_path, par_src).unwrap();
        let par_errs = audit_project_file_with_options(&par_path, &parse(par_src), true)
            .expect_err("forall inside parallel_for must fail Stage 3");
        assert!(
            par_errs
                .iter()
                .any(|e| e.message.contains("not allowed inside 'parallel_for'")),
            "expected parallel_for forall rejection, got: {par_errs:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn narrow_rule2_std_struct_brief_assign_and_wildcard_for_loops() {
        let dir = std::env::temp_dir().join(format!("awarec_v034_audit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("os_bridge")).unwrap();
        std::fs::create_dir_all(dir.join("std")).unwrap();
        std::fs::write(dir.join("os_bridge/io.aware"), include_str!("../os_bridge/io.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/fs.aware"), include_str!("../os_bridge/fs.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/proc.aware"), include_str!("../os_bridge/proc.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/sdl3.aware"), include_str!("../os_bridge/sdl3.aware")).unwrap();
        std::fs::write(dir.join("os_bridge/gfx3d.aware"), include_str!("../os_bridge/gfx3d.aware")).unwrap();
        std::fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        std::fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        std::fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();
        std::fs::write(dir.join("std/vec.aware"), include_str!("../std/vec.aware")).unwrap();

        // 1a. Using `vec::vec_str_len` without `vec::vec_str_get` does NOT trigger E0302 on StrVec.data
        let std_len_only = r#"
            import "std/vec.aware";

            fn main() -> Int r [] w [] {
                let mut sv = vec::vec_str_new(4);
                if (!vec::vec_str_push(sv, "alpha")) {
                    return 1;
                }
                return vec::vec_str_len(sv) - 1;
            }
        "#;
        let p1 = dir.join("std_len_only.aware");
        std::fs::write(&p1, std_len_only).unwrap();
        audit_project_file(&p1, &parse(std_len_only))
            .expect("imported std/ struct fields must not trigger spurious unread-field E0302");

        // 1b. Unread field on a user-defined struct STILL triggers E0302
        let user_unread_field = r#"
            struct UserBox {
                used: Int,
                dead_field: Int,
            }

            fn make_box(v: Int) -> UserBox r [] w [] {
                return UserBox { used: v, dead_field: v + 1 };
            }

            fn main() -> Int r [] w [] {
                let b = make_box(5);
                return b.used;
            }
        "#;
        let p2 = dir.join("user_unread_field.aware");
        std::fs::write(&p2, user_unread_field).unwrap();
        let errs2 = audit_project_file(&p2, &parse(user_unread_field))
            .expect_err("unread field on user-defined struct must still trigger E0302");
        assert!(
            errs2.iter().any(|e| e.rule == AuditRule::UnreadOrDeadWrite
                && e.message.contains("UserBox.dead_field")),
            "expected UserBox.dead_field unread error, got: {errs2:?}"
        );

        // 2a. `let mut x = 0; brief { x = 42; }` passes E0302
        let brief_ok = r#"
            fn main() -> Int r [] w [] {
                let mut x = 0;
                brief {
                    let s = "hello" + "_world";
                    x = s.len();
                }
                return x;
            }
        "#;
        let p3 = dir.join("brief_ok.aware");
        std::fs::write(&p3, brief_ok).unwrap();
        audit_project_file(&p3, &parse(brief_ok))
            .expect("let mut placeholder assigned inside brief must pass Rule 2");

        // 2b. Genuine dead-end overwrite outside brief STILL triggers E0302
        let dead_outside = r#"
            fn main() -> Int r [] w [] {
                let mut x = 0;
                x = 42;
                return x;
            }
        "#;
        let p4 = dir.join("dead_outside.aware");
        std::fs::write(&p4, dead_outside).unwrap();
        let errs4 = audit_project_file(&p4, &parse(dead_outside))
            .expect_err("genuine dead-end overwrite outside brief must still trigger E0302");
        assert!(
            errs4.iter().any(|e| e.rule == AuditRule::UnreadOrDeadWrite
                && e.message.contains("dead-end write to variable 'x'")),
            "expected dead-end write error on x, got: {errs4:?}"
        );

        // 2c. Double overwrite inside brief STILL triggers E0302 on the discarded write
        let dead_inside_brief = r#"
            fn main() -> Int r [] w [] {
                let mut x = 0;
                brief {
                    x = 1;
                    x = 2;
                }
                return x;
            }
        "#;
        let p5 = dir.join("dead_inside_brief.aware");
        std::fs::write(&p5, dead_inside_brief).unwrap();
        let errs5 = audit_project_file(&p5, &parse(dead_inside_brief))
            .expect_err("dead-end write inside brief must still trigger E0302");
        assert!(
            errs5.iter().any(|e| e.rule == AuditRule::UnreadOrDeadWrite
                && e.message.contains("dead-end write to variable 'x'")),
            "expected dead-end write error inside brief, got: {errs5:?}"
        );

        // 3a. `for _ in 0..5` (including nested) passes Rule 2 cleanly
        let for_wild_ok = r#"
            fn main() -> Int r [] w [] {
                let mut total = 0;
                for _ in 0..5 {
                    for _ in 0..2 {
                        total += 1;
                    }
                }
                return total;
            }
        "#;
        let p6 = dir.join("for_wild_ok.aware");
        std::fs::write(&p6, for_wild_ok).unwrap();
        audit_project_file(&p6, &parse(for_wild_ok))
            .expect("wildcard `for _ in 0..N` must pass Rule 2");

        // 3b. Unused named loop variable `for i in 0..5` STILL triggers Rule 2
        let for_named_unused = r#"
            fn main() -> Int r [] w [] {
                let mut total = 0;
                for i in 0..5 {
                    total += 1;
                }
                return total;
            }
        "#;
        let p7 = dir.join("for_named_unused.aware");
        std::fs::write(&p7, for_named_unused).unwrap();
        let errs7 = audit_project_file(&p7, &parse(for_named_unused))
            .expect_err("unused named loop variable `i` must still trigger Rule 2");
        assert!(
            errs7.iter().any(|e| e.rule == AuditRule::UnreadOrDeadWrite
                && e.message.contains("unread variable 'i'")),
            "expected unread variable 'i' error, got: {errs7:?}"
        );

        // 4. `KEY_*` constants in both `os_bridge/sdl3.aware` and `os_bridge/gfx3d.aware` audit cleanly
        let sdl_keys_src = r#"
            import "os_bridge/sdl3.aware";

            fn main() -> Int r [] w [] {
                let sum = KEY_W + KEY_A + KEY_S + KEY_D + KEY_Q + KEY_E + KEY_R
                    + KEY_UP + KEY_DOWN + KEY_LEFT + KEY_RIGHT + KEY_SPACE + KEY_ESC;
                return sum;
            }
        "#;
        let p8 = dir.join("sdl_keys.aware");
        std::fs::write(&p8, sdl_keys_src).unwrap();
        audit_project_file(&p8, &parse(sdl_keys_src))
            .expect("KEY_* constants in os_bridge/sdl3.aware must audit cleanly");

        let gfx3d_keys_src = r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [] w [] {
                return KEY_R + KEY_ESC + KEY_ESCAPE;
            }
        "#;
        let p9 = dir.join("gfx3d_keys.aware");
        std::fs::write(&p9, gfx3d_keys_src).unwrap();
        audit_project_file(&p9, &parse(gfx3d_keys_src))
            .expect("KEY_R and KEY_ESC constants in os_bridge/gfx3d.aware must audit cleanly");

        // 5. SDL3 relative mouse mode enforces `w [Input]` and deltas enforce `r [Input]`
        let rel_mouse_ok = r#"
            import "os_bridge/sdl3.aware";

            fn main() -> Int r [Input] w [Input] {
                let captured = input_set_relative_mouse(true);
                let quit = input_poll();
                let dx = input_mouse_dx();
                let dy = input_mouse_dy();
                let released = input_set_relative_mouse(false);
                if (captured && released && quit == 0 && dx == 0.0 && dy == 0.0) {
                    return 0;
                }
                return 1;
            }
        "#;
        let p10 = dir.join("rel_mouse_ok.aware");
        std::fs::write(&p10, rel_mouse_ok).unwrap();
        audit_project_file(&p10, &parse(rel_mouse_ok))
            .expect("relative mouse APIs must pass Stage 3 with r [Input] w [Input]");

        let rel_mouse_missing_w = r#"
            import "os_bridge/sdl3.aware";

            fn main() -> Int r [Input] w [] {
                if (input_set_relative_mouse(true)) {
                    return 0;
                }
                return 1;
            }
        "#;
        let p11 = dir.join("rel_mouse_bad.aware");
        std::fs::write(&p11, rel_mouse_missing_w).unwrap();
        let errs11 = audit_project_file(&p11, &parse(rel_mouse_missing_w))
            .expect_err("input_set_relative_mouse without w [Input] must fail Stage 3");
        assert!(
            errs11
                .iter()
                .any(|e| e.rule == AuditRule::OsBridge || e.rule == AuditRule::ReadsWritesContract),
            "expected contract/bridge error for missing w [Input], got: {errs11:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
