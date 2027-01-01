use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use crate::audit::find_project_root_for;
use crate::diag::{escape_json_string, span_to_1based_range};
use crate::lexer::{Lexer, Span, Token, TokenKind};
use crate::parser::{
    ArrayLen, Block, ElseBranch, Expr, Item, ParamMode, Parser, Program, Stmt, Type,
};

/// Semantic kind of a symbol declaration or identifier reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    Function,
    ExternFn,
    Struct,
    Component,
    LeaseComponent,
    Enum,
    Const,
    Field,
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamSig {
    pub mode: ParamMode,
    pub name: String,
    pub ty: String,
}

impl ParamSig {
    pub fn format_compact(&self) -> String {
        match self.mode {
            ParamMode::Value => format!("{}: {}", self.name, self.ty),
            ParamMode::In => format!("in {}: {}", self.name, self.ty),
            ParamMode::InOut => format!("inout {}: {}", self.name, self.ty),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSig {
    pub name: String,
    pub ty: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnSig {
    pub name: String,
    pub file: String,
    pub module: String,
    pub is_extern: bool,
    pub params: Vec<ParamSig>,
    pub return_type: String,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    pub decl_span: Span,
    pub name_span: Span,
}

impl FnSig {
    pub fn format_compact(&self) -> String {
        let params: Vec<String> = self.params.iter().map(ParamSig::format_compact).collect();
        let prefix = if self.is_extern { "extern fn" } else { "fn" };
        format!(
            "{prefix} {}({}) -> {} r [{}] w [{}]",
            self.name,
            params.join(", "),
            self.return_type,
            self.reads.join(", "),
            self.writes.join(", "),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructSig {
    pub name: String,
    pub file: String,
    pub module: String,
    pub fields: Vec<FieldSig>,
    pub decl_span: Span,
    pub name_span: Span,
}

impl StructSig {
    pub fn format_compact(&self) -> String {
        if self.fields.is_empty() {
            return format!("struct {} {{}}", self.name);
        }
        let fields: Vec<String> = self
            .fields
            .iter()
            .map(|f| format!("{}: {}", f.name, f.ty))
            .collect();
        format!("struct {} {{ {} }}", self.name, fields.join(", "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompSig {
    pub name: String,
    pub file: String,
    pub module: String,
    pub is_lease: bool,
    pub capacity: Option<String>,
    pub fields: Vec<FieldSig>,
    pub decl_span: Span,
    pub name_span: Span,
}

impl CompSig {
    pub fn format_compact(&self) -> String {
        let kw = if self.is_lease { "lease comp" } else { "comp" };
        let cap_suffix = match &self.capacity {
            Some(cap) => format!("<{cap}>"),
            None => String::new(),
        };
        if self.fields.is_empty() {
            return format!("{kw} {}{cap_suffix} {{}}", self.name);
        }
        let fields: Vec<String> = self
            .fields
            .iter()
            .map(|f| format!("{}: {}", f.name, f.ty))
            .collect();
        format!("{kw} {}{cap_suffix} {{ {} }}", self.name, fields.join(", "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumSig {
    pub name: String,
    pub file: String,
    pub module: String,
    pub variants: Vec<(String, Option<String>)>,
    pub decl_span: Span,
    pub name_span: Span,
}

impl EnumSig {
    pub fn format_compact(&self) -> String {
        let vars: Vec<String> = self
            .variants
            .iter()
            .map(|(v, payload)| match payload {
                Some(ty) => format!("{v}({ty})"),
                None => v.clone(),
            })
            .collect();
        format!("enum {} {{ {} }}", self.name, vars.join(", "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstSig {
    pub name: String,
    pub file: String,
    pub module: String,
    pub ty: String,
    pub value_preview: Option<String>,
    pub decl_span: Span,
    pub name_span: Span,
}

impl ConstSig {
    pub fn format_compact(&self) -> String {
        match &self.value_preview {
            Some(v) => format!("const {}: {} = {v}", self.name, self.ty),
            None => format!("const {}: {}", self.name, self.ty),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSig {
    pub raw_path: String,
    pub resolved_path: Option<PathBuf>,
    pub module_stem: String,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    pub span: Span,
}

/// Exact identifier occurrence (declaration or reference) with byte/line/col span and owning scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolRef {
    pub file: String,
    pub abs_path: PathBuf,
    pub name: String,
    /// Optional `mod::` prefix if this reference was qualified (e.g., `Some("math")` in `math::foo`).
    pub module_qualifier: Option<String>,
    pub kind: SymbolKind,
    /// Owning function name for `Local` symbols, or owning struct/comp name for `Field` declarations.
    pub owner_scope: Option<String>,
    pub span: Span,
    pub is_decl: bool,
}

/// Parsed symbol & reference index for a single `.aware` source file.
#[derive(Debug, Clone)]
pub struct FileIndex {
    pub file: String,
    pub abs_path: PathBuf,
    pub module_stem: String,
    pub source: String,
    pub imports: Vec<ImportSig>,
    pub functions: Vec<FnSig>,
    pub structs: Vec<StructSig>,
    pub components: Vec<CompSig>,
    pub enums: Vec<EnumSig>,
    pub consts: Vec<ConstSig>,
    pub refs: Vec<SymbolRef>,
}

/// Workspace-wide collection of indexed `.aware` files.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceIndex {
    pub files: Vec<FileIndex>,
}

/// A single byte-accurate text edit planned by `awarec rename` (or future LSP rename).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameEdit {
    pub file: String,
    pub abs_path: PathBuf,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub old: String,
    pub new: String,
}

/// Returns true if `name` is a syntactically legal Aware identifier (`[A-Za-z_][A-Za-z0-9_]*`).
pub fn is_valid_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Returns true if `name` is a hard reserved Aware keyword or built-in type name that cannot be
/// used as an identifier. (`r`, `w`, and `alive` are contextual keywords and remain legal identifiers.)
pub fn is_hard_keyword(name: &str) -> bool {
    matches!(
        name,
        "import"
            | "comp"
            | "lease"
            | "struct"
            | "enum"
            | "match"
            | "fn"
            | "extern"
            | "try"
            | "catch"
            | "rollback"
            | "clamp"
            | "skip"
            | "halt"
            | "if"
            | "else"
            | "while"
            | "for"
            | "parallel_for"
            | "in"
            | "inout"
            | "break"
            | "continue"
            | "const"
            | "as"
            | "let"
            | "mut"
            | "return"
            | "fail"
            | "brief"
            | "loan"
            | "mock"
            | "forall"
            | "true"
            | "false"
            | "Int"
            | "Float"
            | "Bool"
            | "String"
            | "Str"
            | "Void"
            | "List"
    )
}

pub fn is_internal_bridge_extern(name: &str) -> bool {
    name.starts_with("aware_rt_")
        || name.starts_with("aware_sdl_")
        || name.starts_with("aware_gfx3d_")
        || name.starts_with("aware_audio_")
        || name.starts_with("aware_net_")
}

/// Returns true if `path` resides inside an `os_bridge/` directory (flat Zone 1 exports).
pub fn is_bridge_path(path: &Path, project_root: Option<&Path>) -> bool {
    let rel = if let Some(root) = project_root {
        path.strip_prefix(root).unwrap_or(path)
    } else {
        path
    };
    let norm = rel.to_string_lossy().replace('\\', "/");
    norm.starts_with("os_bridge/") || norm.contains("/os_bridge/")
}

/// Returns true if `path` resides inside an `ext/` user extension directory.
pub fn is_ext_path(path: &Path, project_root: Option<&Path>) -> bool {
    let rel = if let Some(root) = project_root {
        path.strip_prefix(root).unwrap_or(path)
    } else {
        path
    };
    let norm = rel.to_string_lossy().replace('\\', "/");
    norm.starts_with("ext/") || norm.contains("/ext/")
}

/// Returns true if `path` is a flat-exported boundary module (`os_bridge/` or `ext/<name>/<name>.aware`).
pub fn is_flat_boundary_path(path: &Path, project_root: Option<&Path>) -> bool {
    if is_bridge_path(path, project_root) {
        return true;
    }
    let rel = if let Some(root) = project_root {
        path.strip_prefix(root).unwrap_or(path)
    } else {
        path
    };
    let norm = rel.to_string_lossy().replace('\\', "/");
    crate::audit::ext_name_from_aware_path(&norm).is_some()
}

fn path_module_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("main")
        .to_string()
}

fn is_std_or_bridge_path(path: &Path, project_root: Option<&Path>) -> bool {
    let rel = if let Some(root) = project_root {
        path.strip_prefix(root).unwrap_or(path)
    } else {
        path
    };
    let norm = rel.to_string_lossy().replace('\\', "/");
    norm.starts_with("std/")
        || norm.starts_with("os_bridge/")
        || norm.starts_with("ext/")
        || norm.contains("/std/")
        || norm.contains("/os_bridge/")
        || norm.contains("/ext/")
}

fn resolve_import_path(
    importing_abs: &Path,
    raw_import: &str,
    project_root: Option<&Path>,
) -> Option<PathBuf> {
    let base_dir = importing_abs.parent().unwrap_or_else(|| Path::new("."));
    let rel_candidate = base_dir.join(raw_import);
    if rel_candidate.is_file() {
        return Some(fs::canonicalize(&rel_candidate).unwrap_or(rel_candidate));
    }
    if let Some(root) = project_root {
        let root_candidate = root.join(raw_import);
        if root_candidate.is_file() {
            return Some(fs::canonicalize(&root_candidate).unwrap_or(root_candidate));
        }
    }
    None
}

fn preview_const_expr(expr: &Expr) -> Option<String> {
    match expr {
        Expr::IntLit(v, _) => Some(v.to_string()),
        Expr::FloatLit(v, _) => {
            let s = v.to_string();
            if s.contains('.') || s.contains('e') || s.contains('E') {
                Some(s)
            } else {
                Some(format!("{s}.0"))
            }
        }
        Expr::BoolLit(b, _) => Some(if *b { "true" } else { "false" }.to_string()),
        Expr::StringLit(s, _) => Some(format!("\"{}\"", escape_json_string(s))),
        Expr::Unary {
            op: crate::parser::UnaryOp::Neg,
            operand,
            ..
        } => preview_const_expr(operand).map(|inner| format!("-{inner}")),
        _ => None,
    }
}

/// Returns the sub-span of `container` starting immediately after the first token matching `kind`.
fn span_after_token_kind(tokens: &[Token], container: Span, kind: &TokenKind) -> Span {
    for tok in tokens {
        if tok.span.start >= container.start && tok.span.end <= container.end && &tok.kind == kind {
            return Span::new(tok.span.end, container.end, tok.span.line, tok.span.col);
        }
    }
    container
}

/// Finds the exact `TokenKind::Ident(name)` span within `container` (optionally after a given
/// byte offset `min_start`).
fn find_ident_span_in(tokens: &[Token], name: &str, min_start: usize, max_end: usize) -> Option<Span> {
    tokens.iter().find_map(|tok| {
        if tok.span.start >= min_start && tok.span.end <= max_end {
            if let TokenKind::Ident(ref id) = tok.kind {
                if id == name {
                    return Some(tok.span);
                }
            }
        }
        None
    })
}

/// Finds the last `TokenKind::Ident(name)` inside `[min_start, max_end]`.
fn find_last_ident_span_in(
    tokens: &[Token],
    name: &str,
    min_start: usize,
    max_end: usize,
) -> Option<Span> {
    tokens.iter().rev().find_map(|tok| {
        if tok.span.start >= min_start && tok.span.end <= max_end {
            if let TokenKind::Ident(ref id) = tok.kind {
                if id == name {
                    return Some(tok.span);
                }
            }
        }
        None
    })
}

impl FileIndex {
    /// Lexes, parses, and indexes a single `.aware` source buffer without running codegen or `gcc`.
    pub fn from_source(
        file_display: &str,
        abs_path: PathBuf,
        source: &str,
    ) -> Result<Self, String> {
        let tokens = Lexer::new(source)
            .tokenize()
            .map_err(|err| format!("{file_display}:{}:{}: {}", err.span.line, err.span.col, err.message))?;
        let program = Parser::new(tokens.clone())
            .parse_program()
            .map_err(|err| format!("{file_display}:{}:{}: {}", err.span.line, err.span.col, err.message))?;
        Ok(Self::from_parsed(file_display, abs_path, source, &tokens, &program))
    }

    pub fn from_parsed(
        file_display: &str,
        abs_path: PathBuf,
        source: &str,
        tokens: &[Token],
        program: &Program,
    ) -> Self {
        let module_stem = path_module_stem(&abs_path);
        let project_root = find_project_root_for(&abs_path);

        let mut index = FileIndex {
            file: file_display.to_string(),
            abs_path: abs_path.clone(),
            module_stem: module_stem.clone(),
            source: source.to_string(),
            imports: Vec::new(),
            functions: Vec::new(),
            structs: Vec::new(),
            components: Vec::new(),
            enums: Vec::new(),
            consts: Vec::new(),
            refs: Vec::new(),
        };

        // Pass 1: Collect top-level declarations and their exact name spans.
        let mut top_level_kinds: HashMap<String, SymbolKind> = HashMap::new();
        for item in &program.items {
            match item {
                Item::Import(imp) => {
                    let resolved = resolve_import_path(&abs_path, &imp.path, project_root.as_deref());
                    let stem = path_module_stem(Path::new(&imp.path));
                    index.imports.push(ImportSig {
                        raw_path: imp.path.clone(),
                        resolved_path: resolved,
                        module_stem: stem,
                        reads: imp.reads.clone(),
                        writes: imp.writes.clone(),
                        span: imp.span,
                    });
                }
                Item::Const(c) => {
                    let name_span =
                        find_ident_span_in(tokens, &c.name, c.span.start, c.span.end)
                            .unwrap_or(c.span);
                    top_level_kinds.insert(c.name.clone(), SymbolKind::Const);
                    index.consts.push(ConstSig {
                        name: c.name.clone(),
                        file: file_display.to_string(),
                        module: module_stem.clone(),
                        ty: c.ty.to_string(),
                        value_preview: preview_const_expr(&c.value),
                        decl_span: c.span,
                        name_span,
                    });
                    index.push_ref(c.name.clone(), None, SymbolKind::Const, None, name_span, true);
                }
                Item::Component(c) => {
                    let name_span =
                        find_ident_span_in(tokens, &c.name, c.span.start, c.span.end)
                            .unwrap_or(c.span);
                    top_level_kinds.insert(c.name.clone(), SymbolKind::Component);
                    let mut fields = Vec::new();
                    for f in &c.fields {
                        let fspan = find_ident_span_in(tokens, &f.name, f.span.start, f.span.end)
                            .unwrap_or(f.span);
                        fields.push(FieldSig {
                            name: f.name.clone(),
                            ty: f.ty.to_string(),
                            span: fspan,
                        });
                        index.push_ref(
                            f.name.clone(),
                            None,
                            SymbolKind::Field,
                            Some(c.name.clone()),
                            fspan,
                            true,
                        );
                    }
                    index.components.push(CompSig {
                        name: c.name.clone(),
                        file: file_display.to_string(),
                        module: module_stem.clone(),
                        is_lease: false,
                        capacity: c.capacity.as_ref().map(|cap| cap.to_string()),
                        fields,
                        decl_span: c.span,
                        name_span,
                    });
                    index.push_ref(
                        c.name.clone(),
                        None,
                        SymbolKind::Component,
                        None,
                        name_span,
                        true,
                    );
                }
                Item::LeaseComponent(c) => {
                    let name_span =
                        find_ident_span_in(tokens, &c.name, c.span.start, c.span.end)
                            .unwrap_or(c.span);
                    top_level_kinds.insert(c.name.clone(), SymbolKind::LeaseComponent);
                    let mut fields = Vec::new();
                    for f in &c.fields {
                        let fspan = find_ident_span_in(tokens, &f.name, f.span.start, f.span.end)
                            .unwrap_or(f.span);
                        fields.push(FieldSig {
                            name: f.name.clone(),
                            ty: f.ty.to_string(),
                            span: fspan,
                        });
                        index.push_ref(
                            f.name.clone(),
                            None,
                            SymbolKind::Field,
                            Some(c.name.clone()),
                            fspan,
                            true,
                        );
                    }
                    index.components.push(CompSig {
                        name: c.name.clone(),
                        file: file_display.to_string(),
                        module: module_stem.clone(),
                        is_lease: true,
                        capacity: c.capacity.as_ref().map(|cap| cap.to_string()),
                        fields,
                        decl_span: c.span,
                        name_span,
                    });
                    index.push_ref(
                        c.name.clone(),
                        None,
                        SymbolKind::LeaseComponent,
                        None,
                        name_span,
                        true,
                    );
                }
                Item::Struct(s) => {
                    let name_span =
                        find_ident_span_in(tokens, &s.name, s.span.start, s.span.end)
                            .unwrap_or(s.span);
                    top_level_kinds.insert(s.name.clone(), SymbolKind::Struct);
                    let mut fields = Vec::new();
                    for f in &s.fields {
                        let fspan = find_ident_span_in(tokens, &f.name, f.span.start, f.span.end)
                            .unwrap_or(f.span);
                        fields.push(FieldSig {
                            name: f.name.clone(),
                            ty: f.ty.to_string(),
                            span: fspan,
                        });
                        index.push_ref(
                            f.name.clone(),
                            None,
                            SymbolKind::Field,
                            Some(s.name.clone()),
                            fspan,
                            true,
                        );
                    }
                    index.structs.push(StructSig {
                        name: s.name.clone(),
                        file: file_display.to_string(),
                        module: module_stem.clone(),
                        fields,
                        decl_span: s.span,
                        name_span,
                    });
                    index.push_ref(s.name.clone(), None, SymbolKind::Struct, None, name_span, true);
                }
                Item::Enum(e) => {
                    let name_span =
                        find_ident_span_in(tokens, &e.name, e.span.start, e.span.end)
                            .unwrap_or(e.span);
                    top_level_kinds.insert(e.name.clone(), SymbolKind::Enum);
                    let variants = e
                        .variants
                        .iter()
                        .map(|v| (v.name.clone(), v.payload.as_ref().map(ToString::to_string)))
                        .collect();
                    index.enums.push(EnumSig {
                        name: e.name.clone(),
                        file: file_display.to_string(),
                        module: module_stem.clone(),
                        variants,
                        decl_span: e.span,
                        name_span,
                    });
                    index.push_ref(e.name.clone(), None, SymbolKind::Enum, None, name_span, true);
                }
                Item::ExternFn(ef) => {
                    let name_span =
                        find_ident_span_in(tokens, &ef.name, ef.span.start, ef.span.end)
                            .unwrap_or(ef.span);
                    top_level_kinds.insert(ef.name.clone(), SymbolKind::ExternFn);
                    let params = ef
                        .params
                        .iter()
                        .map(|p| ParamSig {
                            mode: p.mode,
                            name: p.name.clone(),
                            ty: p.ty.to_string(),
                        })
                        .collect();
                    index.functions.push(FnSig {
                        name: ef.name.clone(),
                        file: file_display.to_string(),
                        module: module_stem.clone(),
                        is_extern: true,
                        params,
                        return_type: ef.return_type.to_string(),
                        reads: ef.reads.clone(),
                        writes: ef.writes.clone(),
                        decl_span: ef.span,
                        name_span,
                    });
                    index.push_ref(
                        ef.name.clone(),
                        None,
                        SymbolKind::ExternFn,
                        None,
                        name_span,
                        true,
                    );
                }
                Item::Fn(f) => {
                    let name_span =
                        find_ident_span_in(tokens, &f.name, f.span.start, f.body.span.start)
                            .unwrap_or(f.span);
                    top_level_kinds.insert(f.name.clone(), SymbolKind::Function);
                    let params = f
                        .params
                        .iter()
                        .map(|p| ParamSig {
                            mode: p.mode,
                            name: p.name.clone(),
                            ty: p.ty.to_string(),
                        })
                        .collect();
                    index.functions.push(FnSig {
                        name: f.name.clone(),
                        file: file_display.to_string(),
                        module: module_stem.clone(),
                        is_extern: false,
                        params,
                        return_type: f.return_type.to_string(),
                        reads: f.reads.clone(),
                        writes: f.writes.clone(),
                        decl_span: f.span,
                        name_span,
                    });
                    index.push_ref(
                        f.name.clone(),
                        None,
                        SymbolKind::Function,
                        None,
                        name_span,
                        true,
                    );
                }
            }
        }

        // Pass 2: Walk type annotations, contracts, and function bodies to collect exact reference spans.
        for item in &program.items {
            match item {
                Item::Import(imp) => {
                    index.collect_contract_refs(tokens, &imp.reads, &imp.writes, imp.span, &top_level_kinds);
                    for ov in &imp.const_overrides {
                        let rhs_span = span_after_token_kind(tokens, ov.span, &TokenKind::Eq);
                        index.collect_array_len_ref(tokens, &ov.value, rhs_span);
                    }
                }
                Item::Struct(s) => {
                    for f in &s.fields {
                        let ty_span = span_after_token_kind(tokens, f.span, &TokenKind::Colon);
                        index.collect_type_refs(tokens, &f.ty, ty_span, &top_level_kinds);
                    }
                }
                Item::Component(c) | Item::LeaseComponent(c) => {
                    if let Some(cap) = &c.capacity {
                        index.collect_array_len_ref(tokens, cap, c.span);
                    }
                    for f in &c.fields {
                        let ty_span = span_after_token_kind(tokens, f.span, &TokenKind::Colon);
                        index.collect_type_refs(tokens, &f.ty, ty_span, &top_level_kinds);
                    }
                }
                Item::Enum(e) => {
                    for v in &e.variants {
                        if let Some(ty) = &v.payload {
                            index.collect_type_refs(tokens, ty, v.span, &top_level_kinds);
                        }
                    }
                }
                Item::ExternFn(ef) => {
                    for p in &ef.params {
                        let ty_span = span_after_token_kind(tokens, p.span, &TokenKind::Colon);
                        index.collect_type_refs(tokens, &p.ty, ty_span, &top_level_kinds);
                    }
                    let ret_start = ef.params.last().map(|p| p.span.end).unwrap_or(ef.span.start);
                    let ret_tail = span_after_token_kind(
                        tokens,
                        Span::new(ret_start, ef.span.end, ef.span.line, ef.span.col),
                        &TokenKind::Arrow,
                    );
                    index.collect_type_refs(tokens, &ef.return_type, ret_tail, &top_level_kinds);
                    index.collect_contract_refs(
                        tokens,
                        &ef.reads,
                        &ef.writes,
                        ef.span,
                        &top_level_kinds,
                    );
                }
                Item::Fn(f) => {
                    let mut locals: HashSet<String> = HashSet::new();
                    for p in &f.params {
                        let pspan = find_ident_span_in(tokens, &p.name, p.span.start, p.span.end)
                            .unwrap_or(p.span);
                        locals.insert(p.name.clone());
                        index.push_ref(
                            p.name.clone(),
                            None,
                            SymbolKind::Local,
                            Some(f.name.clone()),
                            pspan,
                            true,
                        );
                        let ty_span = span_after_token_kind(tokens, p.span, &TokenKind::Colon);
                        index.collect_type_refs(tokens, &p.ty, ty_span, &top_level_kinds);
                    }
                    let sig_end = f.body.span.start;
                    let ret_start = f.params.last().map(|p| p.span.end).unwrap_or(f.span.start);
                    let sig_tail = Span::new(ret_start, sig_end, f.span.line, f.span.col);
                    let ret_tail = span_after_token_kind(tokens, sig_tail, &TokenKind::Arrow);
                    index.collect_type_refs(tokens, &f.return_type, ret_tail, &top_level_kinds);
                    index.collect_contract_refs(
                        tokens,
                        &f.reads,
                        &f.writes,
                        sig_tail,
                        &top_level_kinds,
                    );
                    index.collect_block_refs(tokens, &f.body, &f.name, &mut locals, &top_level_kinds);
                }
                Item::Const(_) => {}
            }
        }

        // Deduplicate any overlapping identical spans while preserving deterministic source order.
        index.refs.sort_by_key(|r| (r.span.start, r.span.end, !r.is_decl));
        index.refs.dedup_by_key(|r| (r.span.start, r.span.end));
        index
    }

    fn push_ref(
        &mut self,
        name: String,
        module_qualifier: Option<String>,
        kind: SymbolKind,
        owner_scope: Option<String>,
        span: Span,
        is_decl: bool,
    ) {
        self.refs.push(SymbolRef {
            file: self.file.clone(),
            abs_path: self.abs_path.clone(),
            name,
            module_qualifier,
            kind,
            owner_scope,
            span,
            is_decl,
        });
    }

    fn collect_contract_refs(
        &mut self,
        tokens: &[Token],
        reads: &[String],
        writes: &[String],
        container: Span,
        top_level_kinds: &HashMap<String, SymbolKind>,
    ) {
        // Scan tokens inside container for `[ ... ]` contract lists after `r` or `w`.
        let mut i = 0usize;
        while i < tokens.len() {
            let tok = &tokens[i];
            if tok.span.start < container.start || tok.span.end > container.end {
                i += 1;
                continue;
            }
            if let TokenKind::Ident(ref kw) = tok.kind {
                if (kw == "r" || kw == "w")
                    && tokens.get(i + 1).is_some_and(|t| t.kind == TokenKind::LBracket)
                {
                    let mut j = i + 2;
                    while j < tokens.len() && tokens[j].kind != TokenKind::RBracket {
                        if let TokenKind::Ident(ref cname) = tokens[j].kind {
                            if reads.contains(cname) || writes.contains(cname) {
                                let kind = top_level_kinds
                                    .get(cname)
                                    .copied()
                                    .unwrap_or(SymbolKind::Component);
                                self.push_ref(cname.clone(), None, kind, None, tokens[j].span, false);
                            }
                        }
                        j += 1;
                    }
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
    }

    fn collect_array_len_ref(&mut self, tokens: &[Token], len: &ArrayLen, container: Span) {
        if let ArrayLen::Const(raw) = len {
            if let Some((mod_q, name)) = raw.split_once("::") {
                if let Some(span) =
                    find_qualified_ident_span(tokens, mod_q, name, container.start, container.end)
                {
                    self.push_ref(
                        name.to_string(),
                        Some(mod_q.to_string()),
                        SymbolKind::Const,
                        None,
                        span,
                        false,
                    );
                }
            } else if let Some(span) =
                find_ident_span_in(tokens, raw, container.start, container.end)
            {
                self.push_ref(raw.clone(), None, SymbolKind::Const, None, span, false);
            }
        }
    }

    fn collect_type_refs(
        &mut self,
        tokens: &[Token],
        ty: &Type,
        container: Span,
        top_level_kinds: &HashMap<String, SymbolKind>,
    ) {
        match ty {
            Type::Named(raw) => {
                if let Some((mod_q, name)) = raw.split_once("::") {
                    if let Some(span) = find_qualified_ident_span(
                        tokens,
                        mod_q,
                        name,
                        container.start,
                        container.end,
                    ) {
                        self.push_ref(
                            name.to_string(),
                            Some(mod_q.to_string()),
                            SymbolKind::Struct,
                            None,
                            span,
                            false,
                        );
                    }
                } else if let Some(span) =
                    find_ident_span_in(tokens, raw, container.start, container.end)
                {
                    let kind = top_level_kinds
                        .get(raw)
                        .copied()
                        .unwrap_or(SymbolKind::Struct);
                    self.push_ref(raw.clone(), None, kind, None, span, false);
                }
            }
            Type::FixedStr(len) => self.collect_array_len_ref(tokens, len, container),
            Type::List(inner) | Type::Slice(inner) => {
                self.collect_type_refs(tokens, inner, container, top_level_kinds);
            }
            Type::Array(inner, len) => {
                self.collect_type_refs(tokens, inner, container, top_level_kinds);
                self.collect_array_len_ref(tokens, len, container);
            }
            Type::Int | Type::Float | Type::Bool | Type::String | Type::Void => {}
        }
    }

    fn collect_block_refs(
        &mut self,
        tokens: &[Token],
        block: &Block,
        fn_name: &str,
        outer_locals: &mut HashSet<String>,
        top_level_kinds: &HashMap<String, SymbolKind>,
    ) {
        let mut locals = outer_locals.clone();
        for stmt in &block.stmts {
            self.collect_stmt_refs(tokens, stmt, fn_name, &mut locals, top_level_kinds);
        }
    }

    fn collect_stmt_refs(
        &mut self,
        tokens: &[Token],
        stmt: &Stmt,
        fn_name: &str,
        locals: &mut HashSet<String>,
        top_level_kinds: &HashMap<String, SymbolKind>,
    ) {
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                self.collect_expr_refs(tokens, value, fn_name, locals, top_level_kinds);
                let header_end = value.span().start;
                if let Some(nspan) = find_ident_span_in(tokens, name, span.start, header_end) {
                    self.push_ref(
                        name.clone(),
                        None,
                        SymbolKind::Local,
                        Some(fn_name.to_string()),
                        nspan,
                        true,
                    );
                }
                if let Some(t) = ty {
                    let type_span = Span::new(span.start, header_end, span.line, span.col);
                    self.collect_type_refs(tokens, t, type_span, top_level_kinds);
                }
                locals.insert(name.clone());
            }
            Stmt::Assign { target, value, .. } => {
                self.collect_expr_refs(tokens, target, fn_name, locals, top_level_kinds);
                self.collect_expr_refs(tokens, value, fn_name, locals, top_level_kinds);
            }
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                ..
            } => {
                self.collect_expr_refs(tokens, target, fn_name, locals, top_level_kinds);
                self.collect_block_refs(tokens, then_branch, fn_name, locals, top_level_kinds);
                self.collect_block_refs(tokens, else_branch, fn_name, locals, top_level_kinds);
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.collect_expr_refs(tokens, condition, fn_name, locals, top_level_kinds);
                self.collect_block_refs(tokens, then_branch, fn_name, locals, top_level_kinds);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => {
                            self.collect_block_refs(tokens, b, fn_name, locals, top_level_kinds);
                        }
                        ElseBranch::If(nested) => {
                            self.collect_stmt_refs(tokens, nested, fn_name, locals, top_level_kinds);
                        }
                    }
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.collect_expr_refs(tokens, condition, fn_name, locals, top_level_kinds);
                self.collect_block_refs(tokens, body, fn_name, locals, top_level_kinds);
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
                self.collect_expr_refs(tokens, start, fn_name, locals, top_level_kinds);
                self.collect_expr_refs(tokens, end, fn_name, locals, top_level_kinds);
                let mut inner = locals.clone();
                if var != "_" {
                    inner.insert(var.clone());
                    self.push_ref(
                        var.clone(),
                        None,
                        SymbolKind::Local,
                        Some(fn_name.to_string()),
                        *var_span,
                        true,
                    );
                }
                self.collect_block_refs(tokens, body, fn_name, &mut inner, top_level_kinds);
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.collect_expr_refs(tokens, scrutinee, fn_name, locals, top_level_kinds);
                for arm in arms {
                    if let Some((mod_q, ename)) = arm.enum_name.split_once("::") {
                        if let Some(espan) = find_qualified_ident_span(
                            tokens,
                            mod_q,
                            ename,
                            arm.span.start,
                            arm.body.span.start,
                        ) {
                            self.push_ref(
                                ename.to_string(),
                                Some(mod_q.to_string()),
                                SymbolKind::Enum,
                                None,
                                espan,
                                false,
                            );
                        }
                    } else if let Some(espan) = find_ident_span_in(
                        tokens,
                        &arm.enum_name,
                        arm.span.start,
                        arm.body.span.start,
                    ) {
                        self.push_ref(
                            arm.enum_name.clone(),
                            None,
                            SymbolKind::Enum,
                            None,
                            espan,
                            false,
                        );
                    }
                    let mut arm_locals = locals.clone();
                    if let (Some(b), Some(bspan)) = (&arm.binding, arm.binding_span) {
                        arm_locals.insert(b.clone());
                        self.push_ref(
                            b.clone(),
                            None,
                            SymbolKind::Local,
                            Some(fn_name.to_string()),
                            bspan,
                            true,
                        );
                    }
                    self.collect_block_refs(
                        tokens,
                        &arm.body,
                        fn_name,
                        &mut arm_locals,
                        top_level_kinds,
                    );
                }
            }
            Stmt::TryCatch {
                components,
                try_block,
                catch_binding,
                catch_block,
                span,
                ..
            } => {
                for cname in components {
                    if let Some(cspan) =
                        find_ident_span_in(tokens, cname, span.start, try_block.span.start)
                    {
                        let kind = top_level_kinds
                            .get(cname)
                            .copied()
                            .unwrap_or(SymbolKind::Component);
                        self.push_ref(cname.clone(), None, kind, None, cspan, false);
                    }
                }
                self.collect_block_refs(tokens, try_block, fn_name, locals, top_level_kinds);
                if let Some(cb) = catch_block {
                    let mut catch_locals = locals.clone();
                    if let Some(b) = catch_binding {
                        if let Some(bspan) =
                            find_ident_span_in(tokens, b, try_block.span.end, cb.span.start)
                        {
                            catch_locals.insert(b.clone());
                            self.push_ref(
                                b.clone(),
                                None,
                                SymbolKind::Local,
                                Some(fn_name.to_string()),
                                bspan,
                                true,
                            );
                        }
                    }
                    self.collect_block_refs(tokens, cb, fn_name, &mut catch_locals, top_level_kinds);
                }
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } => {
                self.collect_block_refs(tokens, body, fn_name, locals, top_level_kinds);
            }
            Stmt::Mock { bindings, body, .. } => {
                for b in bindings {
                    self.push_ref(
                        b.bridge_fn.clone(),
                        None,
                        SymbolKind::Function,
                        None,
                        b.bridge_span,
                        false,
                    );
                    if let Some((mod_q, sname)) = b.stub_fn.split_once("::") {
                        if let Some(sspan) = find_qualified_ident_span(
                            tokens,
                            mod_q,
                            sname,
                            b.stub_span.start,
                            b.stub_span.end,
                        ) {
                            self.push_ref(
                                sname.to_string(),
                                Some(mod_q.to_string()),
                                SymbolKind::Function,
                                None,
                                sspan,
                                false,
                            );
                        }
                    } else {
                        self.push_ref(
                            b.stub_fn.clone(),
                            None,
                            SymbolKind::Function,
                            None,
                            b.stub_span,
                            false,
                        );
                    }
                }
                self.collect_block_refs(tokens, body, fn_name, locals, top_level_kinds);
            }
            Stmt::Forall { params, body, .. } => {
                let mut inner = locals.clone();
                for p in params {
                    let pspan = find_ident_span_in(tokens, &p.name, p.span.start, p.span.end)
                        .unwrap_or(p.span);
                    inner.insert(p.name.clone());
                    self.push_ref(
                        p.name.clone(),
                        None,
                        SymbolKind::Local,
                        Some(fn_name.to_string()),
                        pspan,
                        true,
                    );
                    self.collect_type_refs(tokens, &p.ty, p.span, top_level_kinds);
                }
                self.collect_block_refs(tokens, body, fn_name, &mut inner, top_level_kinds);
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.collect_expr_refs(tokens, v, fn_name, locals, top_level_kinds);
                }
            }
            Stmt::Fail { message, .. } => {
                if let Some(m) = message {
                    self.collect_expr_refs(tokens, m, fn_name, locals, top_level_kinds);
                }
            }
            Stmt::Expr { expr, .. } => {
                self.collect_expr_refs(tokens, expr, fn_name, locals, top_level_kinds);
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }

    fn collect_expr_refs(
        &mut self,
        tokens: &[Token],
        expr: &Expr,
        fn_name: &str,
        locals: &HashSet<String>,
        top_level_kinds: &HashMap<String, SymbolKind>,
    ) {
        match expr {
            Expr::Ident(name, span) => {
                if locals.contains(name) {
                    self.push_ref(
                        name.clone(),
                        None,
                        SymbolKind::Local,
                        Some(fn_name.to_string()),
                        *span,
                        false,
                    );
                } else {
                    let kind = top_level_kinds
                        .get(name)
                        .copied()
                        .unwrap_or(SymbolKind::Function);
                    self.push_ref(name.clone(), None, kind, None, *span, false);
                }
            }
            Expr::Path { segments, span } => {
                // `mod::sym` -> qualified reference to `sym` in module `mod`.
                // `mod::Enum::Variant` -> qualified reference to `Enum` in module `mod`.
                // `Enum::Variant` (when `Enum` is local enum) -> reference to local `Enum`.
                if segments.len() == 2 {
                    let first = &segments[0];
                    let second = &segments[1];
                    if top_level_kinds.get(first) == Some(&SymbolKind::Enum) {
                        if let Some(espan) = find_ident_span_in(tokens, first, span.start, span.end)
                        {
                            self.push_ref(
                                first.clone(),
                                None,
                                SymbolKind::Enum,
                                None,
                                espan,
                                false,
                            );
                        }
                    } else if let Some(qspan) =
                        find_qualified_ident_span(tokens, first, second, span.start, span.end)
                    {
                        self.push_ref(
                            second.clone(),
                            Some(first.clone()),
                            SymbolKind::Function,
                            None,
                            qspan,
                            false,
                        );
                    }
                } else if segments.len() >= 3 {
                    let first = &segments[0];
                    let second = &segments[1];
                    if let Some(qspan) =
                        find_qualified_ident_span(tokens, first, second, span.start, span.end)
                    {
                        self.push_ref(
                            second.clone(),
                            Some(first.clone()),
                            SymbolKind::Enum,
                            None,
                            qspan,
                            false,
                        );
                    }
                }
            }
            Expr::StructLit { name, fields, span } => {
                let first_field_start = fields.first().map(|(_, _, fs)| fs.start).unwrap_or(span.end);
                if let Some((mod_q, sname)) = name.split_once("::") {
                    if let Some(sspan) = find_qualified_ident_span(
                        tokens,
                        mod_q,
                        sname,
                        span.start,
                        first_field_start,
                    ) {
                        self.push_ref(
                            sname.to_string(),
                            Some(mod_q.to_string()),
                            SymbolKind::Struct,
                            None,
                            sspan,
                            false,
                        );
                    }
                } else if let Some(sspan) =
                    find_ident_span_in(tokens, name, span.start, first_field_start)
                {
                    self.push_ref(name.clone(), None, SymbolKind::Struct, None, sspan, false);
                }
                for (fname, fval, fspan) in fields {
                    if let Some(kspan) =
                        find_ident_span_in(tokens, fname, fspan.start, fval.span().start)
                    {
                        self.push_ref(
                            fname.clone(),
                            None,
                            SymbolKind::Field,
                            Some(name.clone()),
                            kspan,
                            false,
                        );
                    }
                    self.collect_expr_refs(tokens, fval, fn_name, locals, top_level_kinds);
                }
            }
            Expr::FieldAccess {
                object,
                field,
                span,
            } => {
                self.collect_expr_refs(tokens, object, fn_name, locals, top_level_kinds);
                if let Some(fspan) =
                    find_last_ident_span_in(tokens, field, object.span().end, span.end)
                {
                    self.push_ref(field.clone(), None, SymbolKind::Field, None, fspan, false);
                }
            }
            Expr::Call { callee, args, .. } => {
                // Skip recording method names on `obj.method(...)` as standalone functions,
                // while still collecting `obj` and all arguments.
                if let Expr::FieldAccess { object, .. } = callee.as_ref() {
                    self.collect_expr_refs(tokens, object, fn_name, locals, top_level_kinds);
                } else {
                    self.collect_expr_refs(tokens, callee, fn_name, locals, top_level_kinds);
                }
                for arg in args {
                    self.collect_expr_refs(tokens, arg, fn_name, locals, top_level_kinds);
                }
            }
            Expr::Index { object, index, .. } => {
                self.collect_expr_refs(tokens, object, fn_name, locals, top_level_kinds);
                self.collect_expr_refs(tokens, index, fn_name, locals, top_level_kinds);
            }
            Expr::Unary { operand, .. } => {
                self.collect_expr_refs(tokens, operand, fn_name, locals, top_level_kinds);
            }
            Expr::Binary { left, right, .. } => {
                self.collect_expr_refs(tokens, left, fn_name, locals, top_level_kinds);
                self.collect_expr_refs(tokens, right, fn_name, locals, top_level_kinds);
            }
            Expr::Cast {
                expr,
                target_ty,
                span,
            } => {
                self.collect_expr_refs(tokens, expr, fn_name, locals, top_level_kinds);
                self.collect_type_refs(tokens, target_ty, *span, top_level_kinds);
            }
            Expr::Alive { target, .. } => {
                self.collect_expr_refs(tokens, target, fn_name, locals, top_level_kinds);
            }
            Expr::ArrayLit { elements, .. } => {
                for el in elements {
                    self.collect_expr_refs(tokens, el, fn_name, locals, top_level_kinds);
                }
            }
            Expr::ArrayRepeat { value, len, span } => {
                self.collect_expr_refs(tokens, value, fn_name, locals, top_level_kinds);
                self.collect_array_len_ref(tokens, len, *span);
            }
            Expr::StrFrom { len, value, span } => {
                self.collect_array_len_ref(tokens, len, *span);
                self.collect_expr_refs(tokens, value, fn_name, locals, top_level_kinds);
            }
            Expr::ListNew { elem_ty, span } => {
                if let Some(ty) = elem_ty {
                    self.collect_type_refs(tokens, ty, *span, top_level_kinds);
                }
            }
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StringLit(_, _) => {}
        }
    }

    /// Finds the identifier reference covering `byte_offset` (preferring interior matches,
    /// falling back to cursor immediately at the end of an identifier).
    pub fn ref_at_offset(&self, byte_offset: usize) -> Option<&SymbolRef> {
        if let Some(r) = self
            .refs
            .iter()
            .find(|r| r.span.start <= byte_offset && byte_offset < r.span.end)
        {
            return Some(r);
        }
        self.refs
            .iter()
            .find(|r| r.span.start <= byte_offset && byte_offset <= r.span.end)
    }

    /// Returns true if `func` is an internal raw C-FFI extern binding that should be hidden
    /// from public API dumps and LSP suggestions (built-in `aware_*` prefixes or any `extern fn`
    /// wrapped/called by a `fn` in the same bridge/extension file).
    pub fn is_hidden_internal_extern(&self, func: &FnSig) -> bool {
        if !func.is_extern {
            return false;
        }
        if is_internal_bridge_extern(&func.name) {
            return true;
        }
        self.refs
            .iter()
            .any(|r| !r.is_decl && r.module_qualifier.is_none() && r.name == func.name)
    }

    /// Formats a compact hover signature for a top-level declaration in this file matching `name`.
    pub fn format_top_level_signature(&self, name: &str) -> Option<String> {
        if let Some(f) = self
            .functions
            .iter()
            .find(|f| f.name == name && !self.is_hidden_internal_extern(f))
        {
            return Some(f.format_compact());
        }
        if let Some(s) = self.structs.iter().find(|s| s.name == name) {
            return Some(s.format_compact());
        }
        if let Some(c) = self.components.iter().find(|c| c.name == name) {
            return Some(c.format_compact());
        }
        if let Some(e) = self.enums.iter().find(|e| e.name == name) {
            return Some(e.format_compact());
        }
        if let Some(c) = self.consts.iter().find(|c| c.name == name) {
            return Some(c.format_compact());
        }
        None
    }

    /// Formats a compact hover label for a local binding or parameter inside `fn_name`.
    pub fn format_local_signature(&self, fn_name: &str, local_name: &str) -> Option<String> {
        if let Some(func) = self.functions.iter().find(|f| f.name == fn_name) {
            if let Some(param) = func.params.iter().find(|p| p.name == local_name) {
                return Some(format!("param {}", param.format_compact()));
            }
        }
        Some(format!("local {local_name}"))
    }

    fn top_level_names(&self) -> HashSet<String> {
        let mut names = HashSet::new();
        for f in &self.functions {
            names.insert(f.name.clone());
        }
        for s in &self.structs {
            names.insert(s.name.clone());
        }
        for c in &self.components {
            names.insert(c.name.clone());
        }
        for e in &self.enums {
            names.insert(e.name.clone());
        }
        for c in &self.consts {
            names.insert(c.name.clone());
        }
        names
    }
}

/// Finds the exact span of `name` in a `mod_q :: name` token sequence within `[min_start, max_end]`.
fn find_qualified_ident_span(
    tokens: &[Token],
    mod_q: &str,
    name: &str,
    min_start: usize,
    max_end: usize,
) -> Option<Span> {
    for i in 0..tokens.len().saturating_sub(2) {
        let t0 = &tokens[i];
        let t1 = &tokens[i + 1];
        let t2 = &tokens[i + 2];
        if t0.span.start < min_start || t2.span.end > max_end {
            continue;
        }
        if let (TokenKind::Ident(a), TokenKind::ColonColon, TokenKind::Ident(b)) =
            (&t0.kind, &t1.kind, &t2.kind)
        {
            if a == mod_q && b == name {
                return Some(t2.span);
            }
        }
    }
    None
}

/// Best-effort import extraction for buffers that temporarily fail to parse mid-edit (e.g. during completion).
pub fn extract_import_paths_lossy(abs_path: &Path, source: &str) -> Vec<ImportSig> {
    let project_root = find_project_root_for(abs_path);
    let mut out = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("import") {
            let rest = rest.trim_start();
            if let Some(after_quote) = rest.strip_prefix('"') {
                if let Some(end_q) = after_quote.find('"') {
                    let raw = &after_quote[..end_q];
                    let resolved = resolve_import_path(abs_path, raw, project_root.as_deref());
                    out.push(ImportSig {
                        raw_path: raw.to_string(),
                        resolved_path: resolved,
                        module_stem: path_module_stem(Path::new(raw)),
                        reads: Vec::new(),
                        writes: Vec::new(),
                        span: Span::new(0, 0, 1, 1),
                    });
                }
            }
        }
    }
    out
}

/// Collects `.aware` files from explicit CLI paths (files or directories) or the current workspace.
pub fn collect_aware_files(
    raw_paths: &[String],
    include_std_and_bridge_by_default: bool,
) -> Result<Vec<PathBuf>, String> {
    collect_aware_files_with_options(raw_paths, include_std_and_bridge_by_default, false)
}

/// Collects `.aware` files with explicit control over whether `ext/` is included during directory scans.
pub fn collect_aware_files_with_options(
    raw_paths: &[String],
    include_std_and_bridge_by_default: bool,
    include_ext_by_default: bool,
) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    if raw_paths.is_empty() {
        let cwd = std::env::current_dir().map_err(|e| format!("failed to read cwd: {e}"))?;
        collect_dir_recursive(
            &cwd,
            include_std_and_bridge_by_default,
            include_ext_by_default,
            &mut out,
        )?;
        out.sort();
        return Ok(out);
    }

    for raw in raw_paths {
        let p = PathBuf::from(raw);
        if p.is_file() {
            out.push(p);
        } else if p.is_dir() {
            collect_dir_recursive(&p, true, include_ext_by_default || raw != ".", &mut out)?;
        } else {
            return Err(format!("path '{}' does not exist", raw));
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn collect_dir_recursive(
    dir: &Path,
    include_std_and_bridge: bool,
    include_ext: bool,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory '{}': {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|d| d.path())).collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name == "target" {
            continue;
        }
        if path.is_dir() {
            if !include_std_and_bridge && (name == "std" || name == "os_bridge") {
                continue;
            }
            if !include_ext && name == "ext" {
                continue;
            }
            collect_dir_recursive(&path, include_std_and_bridge, include_ext, out)?;
        } else if path.is_file() && name.ends_with(".aware") {
            out.push(path);
        }
    }
    Ok(())
}

fn display_path_relative_to_cwd(path: &Path) -> String {
    if let Ok(cwd) = std::env::current_dir() {
        let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let abs_cwd = fs::canonicalize(&cwd).unwrap_or(cwd);
        if let Ok(rel) = abs.strip_prefix(&abs_cwd) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    path.to_string_lossy().replace('\\', "/")
}

impl WorkspaceIndex {
    /// Indexes the specified paths and optionally follows local project imports
    /// (excluding `std/` and `os_bridge/` unless explicitly targeted).
    pub fn build(
        entry_paths: &[PathBuf],
        follow_local_imports: bool,
    ) -> Result<Self, String> {
        Self::build_with_overrides(
            entry_paths,
            follow_local_imports,
            false,
            &HashMap::new(),
            false,
        )
    }

    /// Indexes `entry_paths` using in-memory `overrides` (keyed by canonical `PathBuf`) whenever
    /// available, falling back to disk for unopened files. When `include_std_and_bridge_imports`
    /// is true, `std/` and `os_bridge/` imports are indexed too (used by LSP hover/completion).
    pub fn build_with_overrides(
        entry_paths: &[PathBuf],
        follow_imports: bool,
        include_std_and_bridge_imports: bool,
        overrides: &HashMap<PathBuf, String>,
        tolerate_parse_errors: bool,
    ) -> Result<Self, String> {
        let explicit_abs: HashSet<PathBuf> = entry_paths
            .iter()
            .map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
            .collect();

        let mut queue: Vec<PathBuf> = entry_paths.to_vec();
        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut files: Vec<FileIndex> = Vec::new();

        while let Some(path) = queue.pop() {
            let abs = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(abs.clone()) {
                continue;
            }
            let display = display_path_relative_to_cwd(&abs);
            let source = if let Some(in_mem) = overrides.get(&abs) {
                in_mem.clone()
            } else {
                match fs::read_to_string(&abs) {
                    Ok(s) => s,
                    Err(e) => {
                        if tolerate_parse_errors {
                            continue;
                        }
                        return Err(format!("failed to read '{display}': {e}"));
                    }
                }
            };

            let file_idx = match FileIndex::from_source(&display, abs.clone(), &source) {
                Ok(idx) => idx,
                Err(err) => {
                    if !tolerate_parse_errors {
                        return Err(err);
                    }
                    // Keep lossy import list so LSP completion still sees imported modules mid-edit.
                    let lossy_imports = extract_import_paths_lossy(&abs, &source);
                    FileIndex {
                        file: display,
                        abs_path: abs.clone(),
                        module_stem: path_module_stem(&abs),
                        source,
                        imports: lossy_imports,
                        functions: Vec::new(),
                        structs: Vec::new(),
                        components: Vec::new(),
                        enums: Vec::new(),
                        consts: Vec::new(),
                        refs: Vec::new(),
                    }
                }
            };

            if follow_imports {
                let project_root = find_project_root_for(&abs);
                for imp in &file_idx.imports {
                    if let Some(target_abs) = &imp.resolved_path {
                        let is_explicit = explicit_abs.contains(target_abs);
                        if include_std_and_bridge_imports
                            || is_explicit
                            || !is_std_or_bridge_path(target_abs, project_root.as_deref())
                        {
                            if !seen.contains(target_abs) {
                                queue.push(target_abs.clone());
                            }
                        }
                    }
                }
            }
            files.push(file_idx);
        }

        files.sort_by(|a, b| a.file.cmp(&b.file));
        Ok(WorkspaceIndex { files })
    }

    /// Finds an indexed file by canonical path.
    pub fn find_file(&self, abs_path: &Path) -> Option<&FileIndex> {
        let canon = fs::canonicalize(abs_path).unwrap_or_else(|_| abs_path.to_path_buf());
        self.files.iter().find(|f| f.abs_path == canon || f.abs_path == abs_path)
    }

    /// Looks up a compact Markdown hover signature for the symbol at `byte_offset` in `doc_abs`.
    pub fn lookup_hover_markdown(
        &self,
        doc_abs: &Path,
        byte_offset: usize,
    ) -> Option<(String, Span)> {
        let doc = self.find_file(doc_abs)?;
        let sym_ref = doc.ref_at_offset(byte_offset)?;

        let sig_text: Option<String> = if let Some(mod_q) = &sym_ref.module_qualifier {
            // Qualified reference `mod_q::name` -> find imported file matching `mod_q`.
            let target_file = doc.imports.iter().find_map(|imp| {
                if imp.module_stem == *mod_q {
                    imp.resolved_path
                        .as_deref()
                        .and_then(|p| self.find_file(p))
                        .or_else(|| self.files.iter().find(|f| f.module_stem == *mod_q))
                } else {
                    None
                }
            });
            target_file.and_then(|tf| tf.format_top_level_signature(&sym_ref.name))
        } else if sym_ref.kind == SymbolKind::Local {
            sym_ref
                .owner_scope
                .as_deref()
                .and_then(|owner| doc.format_local_signature(owner, &sym_ref.name))
        } else if sym_ref.kind == SymbolKind::Field {
            self.lookup_field_signature(doc, sym_ref)
        } else {
            // Check current document first, then flat-exported `os_bridge/` and `ext/` imports.
            doc.format_top_level_signature(&sym_ref.name).or_else(|| {
                let root = find_project_root_for(&doc.abs_path);
                for imp in &doc.imports {
                    if let Some(target_abs) = &imp.resolved_path {
                        if is_flat_boundary_path(target_abs, root.as_deref()) {
                            if let Some(tf) = self.find_file(target_abs) {
                                if let Some(sig) = tf.format_top_level_signature(&sym_ref.name) {
                                    return Some(sig);
                                }
                            }
                        }
                    }
                }
                None
            })
        };

        sig_text.map(|sig| (format!("```aware\n{sig}\n```"), sym_ref.span))
    }

    fn lookup_field_signature(&self, doc: &FileIndex, sym_ref: &SymbolRef) -> Option<String> {
        let owner_hint = sym_ref.owner_scope.as_deref();
        // Check owner hint in current doc or imported files first.
        if let Some(owner_raw) = owner_hint {
            let (mod_hint, owner_name) = match owner_raw.split_once("::") {
                Some((m, n)) => (Some(m), n),
                None => (None, owner_raw),
            };
            for f in &self.files {
                if let Some(m) = mod_hint {
                    if f.module_stem != m {
                        continue;
                    }
                }
                if let Some(s) = f.structs.iter().find(|s| s.name == owner_name) {
                    if let Some(fld) = s.fields.iter().find(|fl| fl.name == sym_ref.name) {
                        return Some(format!("{}.{}: {}", s.name, fld.name, fld.ty));
                    }
                }
                if let Some(c) = f.components.iter().find(|c| c.name == owner_name) {
                    if let Some(fld) = c.fields.iter().find(|fl| fl.name == sym_ref.name) {
                        return Some(format!("{}.{}: {}", c.name, fld.name, fld.ty));
                    }
                }
            }
        }
        // Fallback: search structs/comps in current doc first, then imported files.
        for f in std::iter::once(doc).chain(self.files.iter().filter(|f| f.abs_path != doc.abs_path))
        {
            for s in &f.structs {
                if let Some(fld) = s.fields.iter().find(|fl| fl.name == sym_ref.name) {
                    return Some(format!("{}.{}: {}", s.name, fld.name, fld.ty));
                }
            }
            for c in &f.components {
                if let Some(fld) = c.fields.iter().find(|fl| fl.name == sym_ref.name) {
                    return Some(format!("{}.{}: {}", c.name, fld.name, fld.ty));
                }
            }
        }
        None
    }

    /// Formats ultra-compact, one-line-per-item API signatures (zero bodies, zero comments).
    pub fn format_api_text(&self) -> String {
        let mut out = String::new();
        let multi = self.files.len() > 1;
        for (idx, f) in self.files.iter().enumerate() {
            if multi {
                if idx > 0 {
                    out.push('\n');
                }
                let _ = writeln!(out, "// {}", f.file);
            }
            for c in &f.consts {
                let _ = writeln!(out, "{}", c.format_compact());
            }
            for c in &f.components {
                let _ = writeln!(out, "{}", c.format_compact());
            }
            for s in &f.structs {
                let _ = writeln!(out, "{}", s.format_compact());
            }
            for e in &f.enums {
                let _ = writeln!(out, "{}", e.format_compact());
            }
            for func in &f.functions {
                if f.is_hidden_internal_extern(func) {
                    continue;
                }
                let _ = writeln!(out, "{}", func.format_compact());
            }
        }
        out
    }

    /// Formats structured API signatures as clean JSON for `awarec api --json`.
    pub fn format_api_json(&self) -> String {
        let mut items: Vec<String> = Vec::new();
        for f in &self.files {
            for c in &f.consts {
                let (l, col, el, ecol) = span_to_1based_range(Some(c.name_span), Some(&f.source));
                items.push(format!(
                    "  {{\"kind\":\"const\",\"file\":\"{}\",\"module\":\"{}\",\"name\":\"{}\",\"type\":\"{}\",\"line\":{},\"column\":{},\"end_line\":{},\"end_column\":{},\"signature\":\"{}\"}}",
                    escape_json_string(&f.file),
                    escape_json_string(&f.module_stem),
                    escape_json_string(&c.name),
                    escape_json_string(&c.ty),
                    l,
                    col,
                    el,
                    ecol,
                    escape_json_string(&c.format_compact()),
                ));
            }
            for c in &f.components {
                let (l, col, el, ecol) = span_to_1based_range(Some(c.name_span), Some(&f.source));
                let kind = if c.is_lease { "lease_comp" } else { "comp" };
                let fields_json: Vec<String> = c
                    .fields
                    .iter()
                    .map(|fld| {
                        format!(
                            "{{\"name\":\"{}\",\"type\":\"{}\"}}",
                            escape_json_string(&fld.name),
                            escape_json_string(&fld.ty)
                        )
                    })
                    .collect();
                items.push(format!(
                    "  {{\"kind\":\"{}\",\"file\":\"{}\",\"module\":\"{}\",\"name\":\"{}\",\"fields\":[{}],\"line\":{},\"column\":{},\"end_line\":{},\"end_column\":{},\"signature\":\"{}\"}}",
                    kind,
                    escape_json_string(&f.file),
                    escape_json_string(&f.module_stem),
                    escape_json_string(&c.name),
                    fields_json.join(","),
                    l,
                    col,
                    el,
                    ecol,
                    escape_json_string(&c.format_compact()),
                ));
            }
            for s in &f.structs {
                let (l, col, el, ecol) = span_to_1based_range(Some(s.name_span), Some(&f.source));
                let fields_json: Vec<String> = s
                    .fields
                    .iter()
                    .map(|fld| {
                        format!(
                            "{{\"name\":\"{}\",\"type\":\"{}\"}}",
                            escape_json_string(&fld.name),
                            escape_json_string(&fld.ty)
                        )
                    })
                    .collect();
                items.push(format!(
                    "  {{\"kind\":\"struct\",\"file\":\"{}\",\"module\":\"{}\",\"name\":\"{}\",\"fields\":[{}],\"line\":{},\"column\":{},\"end_line\":{},\"end_column\":{},\"signature\":\"{}\"}}",
                    escape_json_string(&f.file),
                    escape_json_string(&f.module_stem),
                    escape_json_string(&s.name),
                    fields_json.join(","),
                    l,
                    col,
                    el,
                    ecol,
                    escape_json_string(&s.format_compact()),
                ));
            }
            for e in &f.enums {
                let (l, col, el, ecol) = span_to_1based_range(Some(e.name_span), Some(&f.source));
                let vars_json: Vec<String> = e
                    .variants
                    .iter()
                    .map(|(v, p)| match p {
                        Some(ty) => format!(
                            "{{\"name\":\"{}\",\"payload\":\"{}\"}}",
                            escape_json_string(v),
                            escape_json_string(ty)
                        ),
                        None => format!("{{\"name\":\"{}\",\"payload\":null}}", escape_json_string(v)),
                    })
                    .collect();
                items.push(format!(
                    "  {{\"kind\":\"enum\",\"file\":\"{}\",\"module\":\"{}\",\"name\":\"{}\",\"variants\":[{}],\"line\":{},\"column\":{},\"end_line\":{},\"end_column\":{},\"signature\":\"{}\"}}",
                    escape_json_string(&f.file),
                    escape_json_string(&f.module_stem),
                    escape_json_string(&e.name),
                    vars_json.join(","),
                    l,
                    col,
                    el,
                    ecol,
                    escape_json_string(&e.format_compact()),
                ));
            }
            for func in &f.functions {
                if f.is_hidden_internal_extern(func) {
                    continue;
                }
                let (l, col, el, ecol) =
                    span_to_1based_range(Some(func.name_span), Some(&f.source));
                let params_json: Vec<String> = func
                    .params
                    .iter()
                    .map(|p| {
                        format!(
                            "{{\"mode\":\"{}\",\"name\":\"{}\",\"type\":\"{}\"}}",
                            p.mode,
                            escape_json_string(&p.name),
                            escape_json_string(&p.ty)
                        )
                    })
                    .collect();
                let reads_json: Vec<String> = func
                    .reads
                    .iter()
                    .map(|r| format!("\"{}\"", escape_json_string(r)))
                    .collect();
                let writes_json: Vec<String> = func
                    .writes
                    .iter()
                    .map(|w| format!("\"{}\"", escape_json_string(w)))
                    .collect();
                items.push(format!(
                    "  {{\"kind\":\"{}\",\"file\":\"{}\",\"module\":\"{}\",\"name\":\"{}\",\"params\":[{}],\"return_type\":\"{}\",\"reads\":[{}],\"writes\":[{}],\"line\":{},\"column\":{},\"end_line\":{},\"end_column\":{},\"signature\":\"{}\"}}",
                    if func.is_extern { "extern_fn" } else { "fn" },
                    escape_json_string(&f.file),
                    escape_json_string(&f.module_stem),
                    escape_json_string(&func.name),
                    params_json.join(","),
                    escape_json_string(&func.return_type),
                    reads_json.join(","),
                    writes_json.join(","),
                    l,
                    col,
                    el,
                    ecol,
                    escape_json_string(&func.format_compact()),
                ));
            }
        }
        if items.is_empty() {
            return "[]\n".to_string();
        }
        format!("[\n{}\n]\n", items.join(",\n"))
    }

    fn validate_rename_names(old_name: &str, new_name: &str) -> Result<(), String> {
        if !is_valid_ident(old_name) {
            return Err(format!("invalid source identifier '{old_name}'"));
        }
        if !is_valid_ident(new_name) {
            return Err(format!(
                "invalid target identifier '{new_name}': must match [A-Za-z_][A-Za-z0-9_]*"
            ));
        }
        if is_hard_keyword(new_name) {
            return Err(format!(
                "cannot rename '{old_name}' to reserved keyword '{new_name}'"
            ));
        }
        if old_name == new_name {
            return Err(format!("source and target names are identical ('{old_name}')"));
        }
        Ok(())
    }

    fn plan_top_level_rename(
        &self,
        decl_files: &[&FileIndex],
        old_name: &str,
        new_name: &str,
    ) -> Result<Vec<RenameEdit>, String> {
        for df in decl_files {
            if df.top_level_names().contains(new_name) {
                return Err(format!(
                    "name collision: '{}' already exists in '{}'",
                    new_name, df.file
                ));
            }
        }

        let decl_abs_set: HashSet<&PathBuf> = decl_files.iter().map(|f| &f.abs_path).collect();
        let decl_stems: HashSet<&str> = decl_files.iter().map(|f| f.module_stem.as_str()).collect();
        let mut edits: Vec<RenameEdit> = Vec::new();

        for f in &self.files {
            let is_decl_file = decl_abs_set.contains(&f.abs_path);
            let imported_stems_pointing_to_decl: HashSet<&str> = f
                .imports
                .iter()
                .filter_map(|imp| {
                    let points = imp
                        .resolved_path
                        .as_ref()
                        .is_some_and(|p| decl_abs_set.contains(p))
                        || decl_stems.contains(imp.module_stem.as_str());
                    if points {
                        Some(imp.module_stem.as_str())
                    } else {
                        None
                    }
                })
                .collect();

            for r in &f.refs {
                if r.name != old_name {
                    continue;
                }
                if matches!(r.kind, SymbolKind::Field | SymbolKind::Local) {
                    continue;
                }
                let matches_target = match &r.module_qualifier {
                    None => is_decl_file,
                    Some(q) => imported_stems_pointing_to_decl.contains(q.as_str()),
                };
                if matches_target {
                    let (l, c, el, ec) = span_to_1based_range(Some(r.span), Some(&f.source));
                    edits.push(RenameEdit {
                        file: f.file.clone(),
                        abs_path: f.abs_path.clone(),
                        start: r.span.start,
                        end: r.span.end,
                        line: l,
                        col: c,
                        end_line: el,
                        end_col: ec,
                        old: old_name.to_string(),
                        new: new_name.to_string(),
                    });
                }
            }
        }
        Ok(edits)
    }

    fn plan_local_scopes_rename(
        local_scopes: &[(&FileIndex, String)],
        old_name: &str,
        new_name: &str,
    ) -> Result<Vec<RenameEdit>, String> {
        let mut edits = Vec::new();
        for (f, owner) in local_scopes {
            let collides_local = f.refs.iter().any(|r| {
                r.is_decl
                    && r.kind == SymbolKind::Local
                    && r.owner_scope.as_deref() == Some(owner.as_str())
                    && r.name == new_name
            });
            if collides_local {
                return Err(format!(
                    "name collision: local '{}' already exists in function '{}' ({})",
                    new_name, owner, f.file
                ));
            }
            if f.top_level_names().contains(new_name) {
                return Err(format!(
                    "name collision: '{}' already exists as a top-level symbol in '{}'",
                    new_name, f.file
                ));
            }
            for r in &f.refs {
                if r.kind == SymbolKind::Local
                    && r.owner_scope.as_deref() == Some(owner.as_str())
                    && r.name == old_name
                {
                    let (l, c, el, ec) = span_to_1based_range(Some(r.span), Some(&f.source));
                    edits.push(RenameEdit {
                        file: f.file.clone(),
                        abs_path: f.abs_path.clone(),
                        start: r.span.start,
                        end: r.span.end,
                        line: l,
                        col: c,
                        end_line: el,
                        end_col: ec,
                        old: old_name.to_string(),
                        new: new_name.to_string(),
                    });
                }
            }
        }
        Ok(edits)
    }

    fn plan_field_rename(
        &self,
        old_name: &str,
        new_name: &str,
    ) -> Result<Vec<RenameEdit>, String> {
        let mut field_owners: Vec<(&FileIndex, String)> = Vec::new();
        for f in &self.files {
            for s in &f.structs {
                if s.fields.iter().any(|fld| fld.name == old_name) {
                    if s.fields.iter().any(|fld| fld.name == new_name) {
                        return Err(format!(
                            "name collision: field '{}' already exists on struct '{}' ({})",
                            new_name, s.name, f.file
                        ));
                    }
                    field_owners.push((f, s.name.clone()));
                }
            }
            for c in &f.components {
                if c.fields.iter().any(|fld| fld.name == old_name) {
                    if c.fields.iter().any(|fld| fld.name == new_name) {
                        return Err(format!(
                            "name collision: field '{}' already exists on component '{}' ({})",
                            new_name, c.name, f.file
                        ));
                    }
                    field_owners.push((f, c.name.clone()));
                }
            }
        }

        let mut edits = Vec::new();
        if !field_owners.is_empty() {
            for f in &self.files {
                for r in &f.refs {
                    if r.kind == SymbolKind::Field && r.name == old_name {
                        let (l, c, el, ec) = span_to_1based_range(Some(r.span), Some(&f.source));
                        edits.push(RenameEdit {
                            file: f.file.clone(),
                            abs_path: f.abs_path.clone(),
                            start: r.span.start,
                            end: r.span.end,
                            line: l,
                            col: c,
                            end_line: el,
                            end_col: ec,
                            old: old_name.to_string(),
                            new: new_name.to_string(),
                        });
                    }
                }
            }
        }
        Ok(edits)
    }

    fn finalize_rename_edits(
        mut edits: Vec<RenameEdit>,
        old_name: &str,
    ) -> Result<Vec<RenameEdit>, String> {
        if edits.is_empty() {
            return Err(format!(
                "symbol '{}' not found in indexed target file(s)",
                old_name
            ));
        }
        edits.sort_by(|a, b| a.file.cmp(&b.file).then(a.start.cmp(&b.start)));
        edits.dedup_by(|a, b| a.abs_path == b.abs_path && a.start == b.start && a.end == b.end);
        Ok(edits)
    }

    /// Plans a cursor-targeted rename at `byte_offset` in `doc_abs` (used by `awarec lsp`),
    /// reusing the exact validation and scope-aware planning rules of `plan_rename`.
    pub fn plan_rename_at_offset(
        &self,
        doc_abs: &Path,
        byte_offset: usize,
        new_name: &str,
    ) -> Result<Vec<RenameEdit>, String> {
        let doc = self
            .find_file(doc_abs)
            .ok_or_else(|| "active document is not indexed".to_string())?;
        let sym_ref = doc
            .ref_at_offset(byte_offset)
            .ok_or_else(|| "no renameable symbol at cursor position".to_string())?;
        let old_name = sym_ref.name.as_str();
        Self::validate_rename_names(old_name, new_name)?;

        let edits = match sym_ref.kind {
            SymbolKind::Local => {
                let owner = sym_ref
                    .owner_scope
                    .clone()
                    .ok_or_else(|| "local symbol has no owning function scope".to_string())?;
                Self::plan_local_scopes_rename(&[(doc, owner)], old_name, new_name)?
            }
            SymbolKind::Field => self.plan_field_rename(old_name, new_name)?,
            _ => {
                let decl_files: Vec<&FileIndex> = if let Some(mod_q) = &sym_ref.module_qualifier {
                    doc.imports
                        .iter()
                        .filter(|imp| imp.module_stem == *mod_q)
                        .filter_map(|imp| {
                            imp.resolved_path
                                .as_deref()
                                .and_then(|p| self.find_file(p))
                                .or_else(|| self.files.iter().find(|f| f.module_stem == *mod_q))
                        })
                        .filter(|f| f.top_level_names().contains(old_name))
                        .collect()
                } else if doc.top_level_names().contains(old_name) {
                    vec![doc]
                } else {
                    self.files
                        .iter()
                        .filter(|f| f.top_level_names().contains(old_name))
                        .collect()
                };

                if decl_files.is_empty() {
                    return Err(format!(
                        "symbol '{}' is not declared in editable project files",
                        old_name
                    ));
                }
                self.plan_top_level_rename(&decl_files, old_name, new_name)?
            }
        };

        Self::finalize_rename_edits(edits, old_name)
    }

    /// Plans a scope-aware, span-exact rename of `old_name` -> `new_name` across the indexed files.
    /// Validates `new_name` is a legal non-keyword identifier and rejects same-scope collisions.
    pub fn plan_rename(&self, old_name: &str, new_name: &str) -> Result<Vec<RenameEdit>, String> {
        Self::validate_rename_names(old_name, new_name)?;

        // 1. Check if `old_name` is declared as a top-level symbol in one or more indexed files.
        let decl_files: Vec<&FileIndex> = self
            .files
            .iter()
            .filter(|f| f.top_level_names().contains(old_name))
            .collect();

        let edits = if !decl_files.is_empty() {
            self.plan_top_level_rename(&decl_files, old_name, new_name)?
        } else {
            // 2. Otherwise check for local variable/param declarations in any indexed file.
            let mut local_scopes: Vec<(&FileIndex, String)> = Vec::new();
            for f in &self.files {
                for r in &f.refs {
                    if r.is_decl && r.kind == SymbolKind::Local && r.name == old_name {
                        if let Some(ref owner) = r.owner_scope {
                            if !local_scopes
                                .iter()
                                .any(|(lf, o)| lf.abs_path == f.abs_path && o == owner)
                            {
                                local_scopes.push((f, owner.clone()));
                            }
                        }
                    }
                }
            }

            if !local_scopes.is_empty() {
                Self::plan_local_scopes_rename(&local_scopes, old_name, new_name)?
            } else {
                // 3. Otherwise check for struct/component field declarations.
                self.plan_field_rename(old_name, new_name)?
            }
        };

        Self::finalize_rename_edits(edits, old_name)
    }
}

/// Formats planned or applied rename edits as JSON (`[{file, line, col, old, new}]`).
pub fn format_rename_edits_json(edits: &[RenameEdit]) -> String {
    if edits.is_empty() {
        return "[]\n".to_string();
    }
    let mut out = String::from("[\n");
    for (idx, e) in edits.iter().enumerate() {
        let _ = write!(
            out,
            "  {{\"file\":\"{}\",\"line\":{},\"col\":{},\"end_line\":{},\"end_col\":{},\"old\":\"{}\",\"new\":\"{}\"}}",
            escape_json_string(&e.file),
            e.line,
            e.col,
            e.end_line,
            e.end_col,
            escape_json_string(&e.old),
            escape_json_string(&e.new),
        );
        if idx + 1 < edits.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("]\n");
    out
}

/// Applies `RenameEdit`s safely per file in reverse byte-offset order so earlier spans never shift.
/// Returns the list of modified `(display_file, abs_path)` pairs.
pub fn apply_rename_edits(edits: &[RenameEdit]) -> Result<Vec<(String, PathBuf)>, String> {
    let mut by_file: BTreeMap<PathBuf, Vec<&RenameEdit>> = BTreeMap::new();
    for e in edits {
        by_file.entry(e.abs_path.clone()).or_default().push(e);
    }

    let mut modified_files = Vec::new();
    for (abs_path, mut file_edits) in by_file {
        let display = file_edits[0].file.clone();
        let mut content = fs::read_to_string(&abs_path)
            .map_err(|err| format!("failed to read '{display}' for rename: {err}"))?;

        // Sort strictly in reverse byte-offset order before rewriting.
        file_edits.sort_by(|a, b| b.start.cmp(&a.start));
        for e in &file_edits {
            if e.end > content.len() || e.start > e.end {
                return Err(format!(
                    "internal rename span out of bounds in '{display}' ({}..{})",
                    e.start, e.end
                ));
            }
            let actual = &content[e.start..e.end];
            if actual != e.old {
                return Err(format!(
                    "span mismatch in '{display}' at {}:{}: expected '{}', found '{}'",
                    e.line, e.col, e.old, actual
                ));
            }
            content.replace_range(e.start..e.end, &e.new);
        }

        fs::write(&abs_path, content)
            .map_err(|err| format!("failed to write '{display}' after rename: {err}"))?;
        modified_files.push((display, abs_path));
    }
    Ok(modified_files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_signatures_and_skips_strings_and_comments_on_rename() {
        let src = r#"// comment mentioning old_fn
struct Stats {
    old_fn: Int,
}

fn old_fn(x: Int) -> Int r [] w [] {
    let msg = "old_fn should stay untouched";
    let st = Stats { old_fn: x + msg.len() };
    return st.old_fn;
}

fn main() -> Int r [] w [] {
    return old_fn(1);
}
"#;
        let idx = FileIndex::from_source("demo.aware", PathBuf::from("demo.aware"), src)
            .expect("index should succeed");
        let ws = WorkspaceIndex { files: vec![idx] };
        let api_txt = ws.format_api_text();
        assert!(api_txt.contains("struct Stats { old_fn: Int }"));
        assert!(api_txt.contains("fn old_fn(x: Int) -> Int r [] w []"));
        assert!(!api_txt.contains("should stay untouched"));

        let edits = ws.plan_rename("old_fn", "new_fn").expect("rename should plan cleanly");
        // Should ONLY rename the fn decl and the call in main(), NOT comment, string, or struct field!
        assert_eq!(edits.len(), 2, "expected exactly 2 edits, got: {edits:?}");
        assert_eq!(edits[0].line, 6);
        assert_eq!(edits[1].line, 13);
    }

    #[test]
    fn rejects_invalid_identifiers_keywords_and_collisions() {
        let src = r#"fn alpha() -> Int r [] w [] { return 1; }
fn beta() -> Int r [] w [] { return alpha(); }
"#;
        let idx = FileIndex::from_source("a.aware", PathBuf::from("a.aware"), src).unwrap();
        let ws = WorkspaceIndex { files: vec![idx] };

        assert!(ws.plan_rename("alpha", "123bad").is_err());
        assert!(ws.plan_rename("alpha", "fn").is_err());
        assert!(ws.plan_rename("alpha", "while").is_err());
        assert!(ws.plan_rename("alpha", "beta").is_err());
        assert!(ws.plan_rename("missing", "gamma").is_err());
        assert!(ws.plan_rename("alpha", "gamma").is_ok());
    }
}
