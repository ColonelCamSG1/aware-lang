use std::fmt;

use crate::lexer::{Span, Token, TokenKind};

/// Root AST node for a `.aware` translation unit.
#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub items: Vec<Item>,
}

/// Top-level declarations in Aware.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Import(ImportDecl),
    Const(ConstDecl),
    Component(ComponentDecl),
    LeaseComponent(ComponentDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    ExternFn(ExternFnDecl),
    Fn(FnDecl),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConstDecl {
    pub name: String,
    pub ty: Type,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConstOverride {
    pub name: String,
    pub value: ArrayLen,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportDecl {
    pub path: String,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    pub has_reads_clause: bool,
    pub has_writes_clause: bool,
    pub const_overrides: Vec<ConstOverride>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComponentDecl {
    pub name: String,
    pub capacity: Option<ArrayLen>,
    pub fields: Vec<Field>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructDecl {
    pub name: String,
    pub fields: Vec<Field>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumDecl {
    pub name: String,
    pub variants: Vec<EnumVariant>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumVariant {
    pub name: String,
    pub payload: Option<Type>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ParamMode {
    #[default]
    Value,
    In,
    InOut,
}

impl fmt::Display for ParamMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParamMode::Value => write!(f, "value"),
            ParamMode::In => write!(f, "in"),
            ParamMode::InOut => write!(f, "inout"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub mode: ParamMode,
    pub name: String,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExternFnDecl {
    pub abi: Option<String>,
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Type,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    pub has_reads_clause: bool,
    pub has_writes_clause: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnDecl {
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Type,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    pub has_reads_clause: bool,
    pub has_writes_clause: bool,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ArrayLen {
    Lit(usize),
    Const(String),
}

impl fmt::Display for ArrayLen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArrayLen::Lit(n) => write!(f, "{n}"),
            ArrayLen::Const(name) => write!(f, "{name}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Int,
    Float,
    Bool,
    String,
    FixedStr(ArrayLen),
    Void,
    List(Box<Type>),
    Array(Box<Type>, ArrayLen),
    Slice(Box<Type>),
    Named(String),
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Int => write!(f, "Int"),
            Type::Float => write!(f, "Float"),
            Type::Bool => write!(f, "Bool"),
            Type::String => write!(f, "String"),
            Type::FixedStr(len) => write!(f, "Str<{len}>"),
            Type::Void => write!(f, "Void"),
            Type::List(inner) => write!(f, "List<{inner}>"),
            Type::Array(inner, len) => write!(f, "[{inner}; {len}]"),
            Type::Slice(inner) => write!(f, "[{inner}]"),
            Type::Named(name) => write!(f, "{name}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ElseBranch {
    Block(Block),
    If(Box<Stmt>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub enum_name: String,
    pub variant_name: String,
    pub binding: Option<String>,
    pub binding_span: Option<Span>,
    pub body: Block,
    pub span: Span,
}

/// A single `bridge_fn => stub_fn` binding inside a `mock (...) { ... }` block.
#[derive(Debug, Clone, PartialEq)]
pub struct MockBinding {
    pub bridge_fn: String,
    pub bridge_span: Span,
    pub stub_fn: String,
    pub stub_span: Span,
    pub span: Span,
}

/// A single generated parameter `name: Type` inside a `forall (...) { ... }` property block.
#[derive(Debug, Clone, PartialEq)]
pub struct ForallParam {
    pub name: String,
    pub ty: Type,
    pub span: Span,
}

/// Built-in fault recovery policies for `try <policy> (CompA, CompB, ...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TryPolicy {
    Rollback,
    Clamp,
    Skip,
    Halt,
}

impl fmt::Display for TryPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TryPolicy::Rollback => write!(f, "rollback"),
            TryPolicy::Clamp => write!(f, "clamp"),
            TryPolicy::Skip => write!(f, "skip"),
            TryPolicy::Halt => write!(f, "halt"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Let {
        name: String,
        mutable: bool,
        ty: Option<Type>,
        value: Expr,
        span: Span,
    },
    Assign {
        target: Expr,
        op: AssignOp,
        value: Expr,
        span: Span,
    },
    /// Mandatory `if alive(x) { ... } else { ... }` guard for lease handles.
    IfAlive {
        target: Expr,
        then_branch: Block,
        else_branch: Block,
        span: Span,
    },
    If {
        condition: Expr,
        then_branch: Block,
        else_branch: Option<ElseBranch>,
        span: Span,
    },
    While {
        condition: Expr,
        body: Block,
        span: Span,
    },
    /// Exclusive range loop: `for i in start..end { ... }` (`start <= i < end`).
    ForRange {
        var: String,
        var_span: Span,
        start: Expr,
        end: Expr,
        body: Block,
        span: Span,
    },
    /// Pure, race-free parallel range loop: `parallel_for i in start..end { ... }`.
    ParallelFor {
        var: String,
        var_span: Span,
        start: Expr,
        end: Expr,
        body: Block,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    /// Exhaustive `match expr { Enum.Var => { ... }, Enum.Var(v) => { ... } }` statement.
    Match {
        scrutinee: Expr,
        arms: Vec<MatchArm>,
        span: Span,
    },
    /// Policy-driven multi-component `try <policy> (CompA, ...) { ... } [catch { ... }]` block.
    TryCatch {
        policy: TryPolicy,
        components: Vec<String>,
        try_block: Block,
        catch_binding: Option<String>,
        catch_block: Option<Block>,
        span: Span,
    },
    /// Scoped temporary bump-allocated memory arena: `brief { ... }`.
    Brief {
        body: Block,
        span: Span,
    },
    /// Scoped runtime-sized heap memory block: `loan { ... }` (auto-freed on exit).
    Loan {
        body: Block,
        span: Span,
    },
    /// Scoped test-only bridge override block: `mock (bridge_fn => stub_fn, ...) { ... }`.
    Mock {
        bindings: Vec<MockBinding>,
        body: Block,
        span: Span,
    },
    /// Scoped test-only property-based test block with deterministic PRNG & shrinking:
    /// `forall (x: Int, y: Float, b: Bool) [runs = N] [seed = S] { ... }`.
    Forall {
        params: Vec<ForallParam>,
        runs: Option<u64>,
        seed: Option<u64>,
        body: Block,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    Fail {
        message: Option<Expr>,
        span: Span,
    },
    Expr {
        expr: Expr,
        span: Span,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Or,
    And,
    BitOr,
    BitXor,
    BitAnd,
    Eq,
    Neq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Shl,
    Shr,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    IntLit(i64, Span),
    FloatLit(f64, Span),
    BoolLit(bool, Span),
    StringLit(String, Span),
    Ident(String, Span),
    /// Qualified path with 2 or more `::`-separated segments (e.g. `ui::update_hud`, `Mode::Idle`, `ui::Mode::Active`).
    Path {
        segments: Vec<String>,
        span: Span,
    },
    ListNew {
        elem_ty: Option<Type>,
        span: Span,
    },
    /// Explicit fixed-size string copy constructor: `Str<N>.from(expr)`.
    StrFrom {
        len: ArrayLen,
        value: Box<Expr>,
        span: Span,
    },
    ArrayLit {
        elements: Vec<Expr>,
        span: Span,
    },
    ArrayRepeat {
        value: Box<Expr>,
        len: ArrayLen,
        span: Span,
    },
    StructLit {
        name: String,
        fields: Vec<(String, Expr, Span)>,
        span: Span,
    },
    Alive {
        target: Box<Expr>,
        span: Span,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
        span: Span,
    },
    Cast {
        expr: Box<Expr>,
        target_ty: Type,
        span: Span,
    },
    Binary {
        left: Box<Expr>,
        op: BinaryOp,
        right: Box<Expr>,
        span: Span,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        span: Span,
    },
    FieldAccess {
        object: Box<Expr>,
        field: String,
        span: Span,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
        span: Span,
    },
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Expr::IntLit(_, s)
            | Expr::FloatLit(_, s)
            | Expr::BoolLit(_, s)
            | Expr::StringLit(_, s)
            | Expr::Ident(_, s)
            | Expr::Path { span: s, .. }
            | Expr::ListNew { span: s, .. }
            | Expr::StrFrom { span: s, .. }
            | Expr::ArrayLit { span: s, .. }
            | Expr::ArrayRepeat { span: s, .. }
            | Expr::StructLit { span: s, .. }
            | Expr::Alive { span: s, .. }
            | Expr::Unary { span: s, .. }
            | Expr::Cast { span: s, .. }
            | Expr::Binary { span: s, .. }
            | Expr::Call { span: s, .. }
            | Expr::FieldAccess { span: s, .. }
            | Expr::Index { span: s, .. } => *s,
        }
    }

    fn is_assignable(&self) -> bool {
        matches!(
            self,
            Expr::Ident(_, _) | Expr::Path { .. } | Expr::FieldAccess { .. } | Expr::Index { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "parse error at {}:{}: {}",
            self.span.line, self.span.col, self.message
        )
    }
}

impl std::error::Error for ParseError {}

/// Stage 2 recursive-descent parser for Aware.
pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    allow_struct_lit: bool,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            pos: 0,
            allow_struct_lit: true,
        }
    }

    pub fn parse_program(&mut self) -> Result<Program, ParseError> {
        let mut items = Vec::new();
        while !self.is_at_end() {
            items.push(self.parse_item()?);
        }
        Ok(Program { items })
    }

    fn parse_item(&mut self) -> Result<Item, ParseError> {
        match self.peek_kind() {
            TokenKind::Import => Ok(Item::Import(self.parse_import_decl()?)),
            TokenKind::Const => Ok(Item::Const(self.parse_const_decl()?)),
            TokenKind::Comp => Ok(Item::Component(self.parse_component_decl(false)?)),
            TokenKind::Lease => Ok(Item::LeaseComponent(self.parse_component_decl(true)?)),
            TokenKind::Struct => Ok(Item::Struct(self.parse_struct_decl()?)),
            TokenKind::Enum => Ok(Item::Enum(self.parse_enum_decl()?)),
            TokenKind::Extern => Ok(Item::ExternFn(self.parse_extern_fn()?)),
            TokenKind::Fn => Ok(Item::Fn(self.parse_fn()?)),
            _ => Err(self.error_here(
                "expected top-level item ('import', 'const', 'comp', 'lease comp', 'struct', 'enum', 'extern fn', or 'fn')",
            )),
        }
    }

    fn parse_const_decl(&mut self) -> Result<ConstDecl, ParseError> {
        let start_span = self.expect(&TokenKind::Const, "expected 'const'")?.span;
        let (name, _) = self.expect_ident("expected constant name after 'const'")?;
        self.expect(&TokenKind::Colon, "expected ':' after constant name")?;
        let (ty, _) = self.parse_type()?;
        self.expect(&TokenKind::Eq, "expected '=' in const declaration")?;
        let value = self.parse_expr()?;
        let end_span = self
            .expect(&TokenKind::Semicolon, "expected ';' after const declaration")?
            .span;
        Ok(ConstDecl {
            name,
            ty,
            value,
            span: start_span.merge(end_span),
        })
    }

    fn parse_import_decl(&mut self) -> Result<ImportDecl, ParseError> {
        let start_span = self.expect(&TokenKind::Import, "expected 'import'")?.span;
        let tok = self.peek().clone();
        let path = match tok.kind {
            TokenKind::StringLit(s) => {
                self.advance();
                s
            }
            _ => {
                return Err(self.error_here("expected string path after 'import'"));
            }
        };

        let mut reads: Vec<String> = Vec::new();
        let mut writes: Vec<String> = Vec::new();
        let mut has_reads_clause = false;
        let mut has_writes_clause = false;
        let mut const_overrides: Vec<ConstOverride> = Vec::new();
        let mut has_with_clause = false;

        loop {
            match self.peek_kind() {
                TokenKind::Ident(kw) if kw == "r" => {
                    if has_reads_clause {
                        return Err(self.error_here("duplicate 'r' ceiling clause in import"));
                    }
                    has_reads_clause = true;
                    reads = self.parse_contract_list("r")?;
                }
                TokenKind::Ident(kw) if kw == "w" => {
                    if has_writes_clause {
                        return Err(self.error_here("duplicate 'w' ceiling clause in import"));
                    }
                    has_writes_clause = true;
                    writes = self.parse_contract_list("w")?;
                }
                TokenKind::Ident(kw) if kw == "with" => {
                    if has_with_clause {
                        return Err(self.error_here("duplicate 'with' clause in import"));
                    }
                    has_with_clause = true;
                    self.advance();
                    self.expect(&TokenKind::LParen, "expected '(' after 'with'")?;
                    if self.check(&TokenKind::RParen) {
                        return Err(self.error_here(
                            "expected at least one 'CONST = VALUE' override inside 'with (...)'",
                        ));
                    }
                    loop {
                        let (cname, cspan) =
                            self.expect_ident("expected constant name in 'with (...)'")?;
                        self.expect(
                            &TokenKind::Eq,
                            "expected '=' after constant name in 'with (...)'",
                        )?;
                        let val = self.parse_array_len()?;
                        let val_end = self.tokens[self.pos.saturating_sub(1)].span;
                        const_overrides.push(ConstOverride {
                            name: cname,
                            value: val,
                            span: cspan.merge(val_end),
                        });
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                        if self.check(&TokenKind::RParen) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RParen, "expected ')' after 'with (...)' overrides")?;
                }
                _ => break,
            }
        }

        let end_span = self
            .expect(&TokenKind::Semicolon, "expected ';' after import declaration")?
            .span;
        Ok(ImportDecl {
            path,
            reads,
            writes,
            has_reads_clause,
            has_writes_clause,
            const_overrides,
            span: start_span.merge(end_span),
        })
    }

    fn parse_struct_decl(&mut self) -> Result<StructDecl, ParseError> {
        let start_span = self.expect(&TokenKind::Struct, "expected 'struct'")?.span;
        let (name, _) = self.expect_ident("expected struct name")?;
        self.expect(&TokenKind::LBrace, "expected '{' after struct name")?;

        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            let (field_name, field_start) = self.expect_ident("expected field name")?;
            self.expect(&TokenKind::Colon, "expected ':' after field name")?;
            let (ty, ty_span) = self.parse_type()?;
            fields.push(Field {
                name: field_name,
                ty,
                span: field_start.merge(ty_span),
            });

            if !self.eat(&TokenKind::Comma) && !self.check(&TokenKind::RBrace) {
                return Err(self.error_here("expected ',' or '}' after struct field"));
            }
        }

        let end_tok = self.expect(&TokenKind::RBrace, "expected '}' to close struct")?;
        Ok(StructDecl {
            name,
            fields,
            span: start_span.merge(end_tok.span),
        })
    }

    fn parse_enum_decl(&mut self) -> Result<EnumDecl, ParseError> {
        let start_span = self.expect(&TokenKind::Enum, "expected 'enum'")?.span;
        let (name, _) = self.expect_ident("expected enum name")?;
        self.expect(&TokenKind::LBrace, "expected '{' after enum name")?;

        let mut variants = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            let (vname, vstart) = self.expect_ident("expected enum variant name")?;
            let mut vend = vstart;
            let payload = if self.eat(&TokenKind::LParen) {
                let (ty, _) = self.parse_type()?;
                vend = self
                    .expect(&TokenKind::RParen, "expected ')' after variant payload type")?
                    .span;
                Some(ty)
            } else {
                None
            };
            variants.push(EnumVariant {
                name: vname,
                payload,
                span: vstart.merge(vend),
            });

            if !self.eat(&TokenKind::Comma) && !self.check(&TokenKind::RBrace) {
                return Err(self.error_here("expected ',' or '}' after enum variant"));
            }
        }

        let end_tok = self.expect(&TokenKind::RBrace, "expected '}' to close enum")?;
        Ok(EnumDecl {
            name,
            variants,
            span: start_span.merge(end_tok.span),
        })
    }

    fn parse_component_decl(&mut self, is_lease: bool) -> Result<ComponentDecl, ParseError> {
        let start_span = if is_lease {
            let lease_tok = self.expect(&TokenKind::Lease, "expected 'lease'")?;
            self.expect(&TokenKind::Comp, "expected 'comp' after 'lease'")?;
            lease_tok.span
        } else {
            self.expect(&TokenKind::Comp, "expected 'comp'")?.span
        };

        let (name, _) = self.expect_ident("expected component name")?;
        let capacity = if self.eat(&TokenKind::Lt) {
            let cap = self.parse_array_len()?;
            self.expect(&TokenKind::Gt, "expected '>' after component capacity")?;
            Some(cap)
        } else {
            None
        };
        self.expect(&TokenKind::LBrace, "expected '{' after component name")?;

        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            let (field_name, field_start) = self.expect_ident("expected field name")?;
            self.expect(&TokenKind::Colon, "expected ':' after field name")?;
            let (ty, ty_span) = self.parse_type()?;
            fields.push(Field {
                name: field_name,
                ty,
                span: field_start.merge(ty_span),
            });

            if !self.eat(&TokenKind::Comma) && !self.check(&TokenKind::RBrace) {
                return Err(self.error_here("expected ',' or '}' after component field"));
            }
        }

        let end_tok = self.expect(&TokenKind::RBrace, "expected '}' to close component")?;
        Ok(ComponentDecl {
            name,
            capacity,
            fields,
            span: start_span.merge(end_tok.span),
        })
    }

    fn parse_extern_fn(&mut self) -> Result<ExternFnDecl, ParseError> {
        let start_span = self.expect(&TokenKind::Extern, "expected 'extern'")?.span;

        let abi = if let TokenKind::StringLit(s) = self.peek_kind().clone() {
            self.advance();
            Some(s)
        } else {
            None
        };

        self.expect(&TokenKind::Fn, "expected 'fn' after 'extern'")?;
        let (name, _) = self.expect_ident("expected extern function name")?;
        self.expect(&TokenKind::LParen, "expected '(' after extern function name")?;
        let params = self.parse_param_list()?;
        let mut end_span = self
            .expect(&TokenKind::RParen, "expected ')' after parameter list")?
            .span;

        let mut return_type: Option<Type> = None;
        let mut reads: Vec<String> = Vec::new();
        let mut writes: Vec<String> = Vec::new();
        let mut has_reads_clause = false;
        let mut has_writes_clause = false;

        loop {
            match self.peek_kind() {
                TokenKind::Arrow => {
                    if return_type.is_some() {
                        return Err(self.error_here("duplicate return type annotation"));
                    }
                    self.advance();
                    let (ty, ty_span) = self.parse_type()?;
                    end_span = ty_span;
                    return_type = Some(ty);
                }
                TokenKind::Ident(kw) if kw == "r" => {
                    if has_reads_clause {
                        return Err(self.error_here("duplicate 'r' contract clause"));
                    }
                    has_reads_clause = true;
                    reads = self.parse_contract_list("r")?;
                    end_span = self.tokens[self.pos.saturating_sub(1)].span;
                }
                TokenKind::Ident(kw) if kw == "w" => {
                    if has_writes_clause {
                        return Err(self.error_here("duplicate 'w' contract clause"));
                    }
                    has_writes_clause = true;
                    writes = self.parse_contract_list("w")?;
                    end_span = self.tokens[self.pos.saturating_sub(1)].span;
                }
                _ => break,
            }
        }

        if let Some(semi) = self.eat_token(&TokenKind::Semicolon) {
            end_span = semi.span;
        }

        Ok(ExternFnDecl {
            abi,
            name,
            params,
            return_type: return_type.unwrap_or(Type::Void),
            reads,
            writes,
            has_reads_clause,
            has_writes_clause,
            span: start_span.merge(end_span),
        })
    }

    fn parse_fn(&mut self) -> Result<FnDecl, ParseError> {
        let start_span = self.expect(&TokenKind::Fn, "expected 'fn'")?.span;
        let (name, _) = self.expect_ident("expected function name")?;
        self.expect(&TokenKind::LParen, "expected '(' after function name")?;
        let params = self.parse_param_list()?;
        self.expect(&TokenKind::RParen, "expected ')' after parameter list")?;

        let mut return_type: Option<Type> = None;
        let mut reads: Vec<String> = Vec::new();
        let mut writes: Vec<String> = Vec::new();
        let mut has_reads_clause = false;
        let mut has_writes_clause = false;

        loop {
            match self.peek_kind() {
                TokenKind::Arrow => {
                    if return_type.is_some() {
                        return Err(self.error_here("duplicate return type annotation"));
                    }
                    self.advance();
                    let (ty, _) = self.parse_type()?;
                    return_type = Some(ty);
                }
                TokenKind::Ident(kw) if kw == "r" => {
                    if has_reads_clause {
                        return Err(self.error_here("duplicate 'r' contract clause"));
                    }
                    has_reads_clause = true;
                    reads = self.parse_contract_list("r")?;
                }
                TokenKind::Ident(kw) if kw == "w" => {
                    if has_writes_clause {
                        return Err(self.error_here("duplicate 'w' contract clause"));
                    }
                    has_writes_clause = true;
                    writes = self.parse_contract_list("w")?;
                }
                _ => break,
            }
        }

        let body = self.parse_block()?;
        let end_span = body.span;

        Ok(FnDecl {
            name,
            params,
            return_type: return_type.unwrap_or(Type::Void),
            reads,
            writes,
            has_reads_clause,
            has_writes_clause,
            body,
            span: start_span.merge(end_span),
        })
    }

    fn parse_contract_list(&mut self, keyword: &str) -> Result<Vec<String>, ParseError> {
        match self.peek_kind() {
            TokenKind::Ident(kw) if kw == keyword => {
                self.advance();
            }
            _ => return Err(self.error_here(&format!("expected '{keyword}'"))),
        }
        self.expect(&TokenKind::LBracket, "expected '[' to open contract list")?;
        let mut components = Vec::new();
        while !self.check(&TokenKind::RBracket) && !self.is_at_end() {
            let (name, _) = self.expect_ident("expected component name in contract list")?;
            components.push(name);
            if !self.eat(&TokenKind::Comma) && !self.check(&TokenKind::RBracket) {
                return Err(self.error_here("expected ',' or ']' in contract list"));
            }
        }
        self.expect(&TokenKind::RBracket, "expected ']' to close contract list")?;
        Ok(components)
    }

    fn parse_param_list(&mut self) -> Result<Vec<Param>, ParseError> {
        let mut params = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.is_at_end() {
            let (mode, mode_span) = if self.check(&TokenKind::In) {
                (ParamMode::In, Some(self.advance().span))
            } else if self.check(&TokenKind::Inout) {
                (ParamMode::InOut, Some(self.advance().span))
            } else {
                (ParamMode::Value, None)
            };
            let (name, name_span) = self.expect_ident("expected parameter name")?;
            let start_span = mode_span.unwrap_or(name_span);
            self.expect(&TokenKind::Colon, "expected ':' after parameter name")?;
            let (ty, ty_span) = self.parse_type()?;
            params.push(Param {
                mode,
                name,
                ty,
                span: start_span.merge(ty_span),
            });
            if !self.eat(&TokenKind::Comma) && !self.check(&TokenKind::RParen) {
                return Err(self.error_here("expected ',' or ')' after parameter"));
            }
        }
        Ok(params)
    }

    fn parse_type(&mut self) -> Result<(Type, Span), ParseError> {
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::TypeInt => {
                self.advance();
                Ok((Type::Int, tok.span))
            }
            TokenKind::TypeFloat => {
                self.advance();
                Ok((Type::Float, tok.span))
            }
            TokenKind::TypeBool => {
                self.advance();
                Ok((Type::Bool, tok.span))
            }
            TokenKind::TypeString => {
                self.advance();
                Ok((Type::String, tok.span))
            }
            TokenKind::TypeStr => {
                self.advance();
                self.expect(&TokenKind::Lt, "expected '<' after 'Str'")?;
                let len = self.parse_array_len()?;
                let end_span = self.expect_generic_gt("expected '>' after Str capacity")?;
                Ok((Type::FixedStr(len), tok.span.merge(end_span)))
            }
            TokenKind::TypeVoid => {
                self.advance();
                Ok((Type::Void, tok.span))
            }
            TokenKind::TypeList => {
                self.advance();
                self.expect(&TokenKind::Lt, "expected '<' after 'List'")?;
                let (elem_ty, _) = self.parse_type()?;
                let end_span = self.expect_generic_gt("expected '>' after List element type")?;
                Ok((Type::List(Box::new(elem_ty)), tok.span.merge(end_span)))
            }
            TokenKind::LBracket => {
                self.advance();
                let (elem_ty, _) = self.parse_type()?;
                if self.eat(&TokenKind::Semicolon) {
                    let len = self.parse_array_len()?;
                    let end_span = self
                        .expect(&TokenKind::RBracket, "expected ']' to close array type '[T; N]'")?
                        .span;
                    Ok((
                        Type::Array(Box::new(elem_ty), len),
                        tok.span.merge(end_span),
                    ))
                } else {
                    let end_span = self
                        .expect(
                            &TokenKind::RBracket,
                            "expected ';' or ']' in array/slice type ('[T; N]' or '[T]')",
                        )?
                        .span;
                    Ok((Type::Slice(Box::new(elem_ty)), tok.span.merge(end_span)))
                }
            }
            TokenKind::Ident(name) => {
                let mut full_name = name.clone();
                let mut end_span = tok.span;
                self.advance();
                if self.eat(&TokenKind::ColonColon) {
                    let (ty_seg, seg_span) =
                        self.expect_ident("expected type name after '::'")?;
                    full_name = format!("{full_name}::{ty_seg}");
                    end_span = seg_span;
                }
                Ok((Type::Named(full_name), tok.span.merge(end_span)))
            }
            _ => Err(self.error_here(
                "expected type ('Int', 'Float', 'Bool', 'String', 'Void', 'List<T>', '[T; N]', or type name)",
            )),
        }
    }

    fn parse_array_len(&mut self) -> Result<ArrayLen, ParseError> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::IntLit(n) => {
                self.advance();
                if n <= 0 {
                    return Err(ParseError {
                        message: format!(
                            "fixed-size array length must be a positive integer (> 0), found {n}"
                        ),
                        span: tok.span,
                    });
                }
                Ok(ArrayLen::Lit(n as usize))
            }
            TokenKind::Ident(name) => {
                self.advance();
                if self.eat(&TokenKind::ColonColon) {
                    let (const_seg, _) =
                        self.expect_ident("expected const name after '::' in array length")?;
                    Ok(ArrayLen::Const(format!("{name}::{const_seg}")))
                } else {
                    Ok(ArrayLen::Const(name))
                }
            }
            _ => Err(self.error_here(
                "expected positive integer literal or const identifier for array length",
            )),
        }
    }

    fn expect_generic_gt(&mut self, msg: &str) -> Result<Span, ParseError> {
        match self.peek_kind() {
            TokenKind::Gt => Ok(self.advance().span),
            TokenKind::Shr => {
                // Split `>>` into two `>` tokens so nested `List<List<T>>` parses cleanly.
                let span = self.tokens[self.pos].span;
                let first_span = Span::new(span.start, span.start + 1, span.line, span.col);
                let second_span = Span::new(span.start + 1, span.end, span.line, span.col + 1);
                self.tokens[self.pos] = Token {
                    kind: TokenKind::Gt,
                    span: second_span,
                };
                Ok(first_span)
            }
            _ => Err(self.error_here(msg)),
        }
    }

    fn parse_block(&mut self) -> Result<Block, ParseError> {
        let start_span = self.expect(&TokenKind::LBrace, "expected '{'")?.span;
        let mut stmts = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            stmts.push(self.parse_stmt()?);
        }
        let end_span = self
            .expect(&TokenKind::RBrace, "expected '}' to close block")?
            .span;
        Ok(Block {
            stmts,
            span: start_span.merge(end_span),
        })
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ParseError> {
        match self.peek_kind() {
            TokenKind::Let => self.parse_let_stmt(),
            TokenKind::If => self.parse_if_stmt(),
            TokenKind::While => self.parse_while_stmt(),
            TokenKind::For => self.parse_for_stmt(),
            TokenKind::ParallelFor => self.parse_parallel_for_stmt(),
            TokenKind::Break => {
                let s = self.advance().span;
                let e = self
                    .expect(&TokenKind::Semicolon, "expected ';' after 'break'")?
                    .span;
                Ok(Stmt::Break { span: s.merge(e) })
            }
            TokenKind::Continue => {
                let s = self.advance().span;
                let e = self
                    .expect(&TokenKind::Semicolon, "expected ';' after 'continue'")?
                    .span;
                Ok(Stmt::Continue { span: s.merge(e) })
            }
            TokenKind::Match => self.parse_match_stmt(),
            TokenKind::Try => self.parse_try_catch_stmt(),
            TokenKind::Brief => self.parse_brief_stmt(),
            TokenKind::Loan => self.parse_loan_stmt(),
            TokenKind::Mock => self.parse_mock_stmt(),
            TokenKind::Forall => self.parse_forall_stmt(),
            TokenKind::Return => self.parse_return_stmt(),
            TokenKind::Fail => self.parse_fail_stmt(),
            _ => self.parse_assign_or_expr_stmt(),
        }
    }

    fn parse_let_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::Let, "expected 'let'")?.span;
        let mutable = self.eat(&TokenKind::Mut);
        let (name, _) = self.expect_ident("expected variable name after 'let'")?;

        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?.0)
        } else {
            None
        };

        if !self.eat(&TokenKind::Eq) {
            if ty.is_none() {
                return Err(self.error_here(&format!(
                    "cannot infer type for '{name}': untyped 'let' declaration requires an initializer ('= <expr>')"
                )));
            }
            return Err(self.error_here(&format!(
                "expected '=' after type annotation for '{name}': 'let' declarations require an initializer"
            )));
        }
        let value = self.parse_expr()?;
        let end_span = self
            .expect(&TokenKind::Semicolon, "expected ';' after let binding")?
            .span;

        Ok(Stmt::Let {
            name,
            mutable,
            ty,
            value,
            span: start_span.merge(end_span),
        })
    }

    fn parse_if_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::If, "expected 'if'")?.span;
        let condition = self.parse_expr_no_struct_lit()?;

        // Both `if alive(x) { ... } else { ... }` and `if (alive(x)) { ... } else { ... }`
        // lower to the mandatory-else `Stmt::IfAlive` lease guard.
        if let Expr::Alive { target, .. } = condition {
            let then_branch = self.parse_block()?;
            if !self.eat(&TokenKind::Else) {
                return Err(self.error_here(
                    "expected 'else' branch: 'if alive(...)' requires a mandatory else branch",
                ));
            }
            let else_branch = self.parse_block()?;
            let end_span = else_branch.span;
            return Ok(Stmt::IfAlive {
                target: *target,
                then_branch,
                else_branch,
                span: start_span.merge(end_span),
            });
        }

        self.finish_regular_if(start_span, condition)
    }

    fn finish_regular_if(&mut self, start_span: Span, condition: Expr) -> Result<Stmt, ParseError> {
        let then_branch = self.parse_block()?;
        let mut end_span = then_branch.span;

        let else_branch = if self.eat(&TokenKind::Else) {
            if self.check(&TokenKind::If) {
                let nested = self.parse_if_stmt()?;
                end_span = match &nested {
                    Stmt::If { span, .. } | Stmt::IfAlive { span, .. } => *span,
                    _ => end_span,
                };
                Some(ElseBranch::If(Box::new(nested)))
            } else {
                let block = self.parse_block()?;
                end_span = block.span;
                Some(ElseBranch::Block(block))
            }
        } else {
            None
        };

        Ok(Stmt::If {
            condition,
            then_branch,
            else_branch,
            span: start_span.merge(end_span),
        })
    }

    fn parse_while_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::While, "expected 'while'")?.span;
        let condition = self.parse_expr_no_struct_lit()?;
        let body = self.parse_block()?;
        let end_span = body.span;
        Ok(Stmt::While {
            condition,
            body,
            span: start_span.merge(end_span),
        })
    }

    fn parse_for_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::For, "expected 'for'")?.span;
        let (var, var_span) =
            self.expect_ident("expected loop variable identifier after 'for'")?;
        self.expect(&TokenKind::In, "expected 'in' after loop variable")?;
        let range_start = self.parse_expr_no_struct_lit()?;
        self.expect(&TokenKind::DotDot, "expected '..' in range loop")?;
        let range_end = self.parse_expr_no_struct_lit()?;
        let body = self.parse_block()?;
        let end_span = body.span;
        Ok(Stmt::ForRange {
            var,
            var_span,
            start: range_start,
            end: range_end,
            body,
            span: start_span.merge(end_span),
        })
    }

    fn parse_parallel_for_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self
            .expect(&TokenKind::ParallelFor, "expected 'parallel_for'")?
            .span;
        let (var, var_span) =
            self.expect_ident("expected loop variable identifier after 'parallel_for'")?;
        self.expect(&TokenKind::In, "expected 'in' after loop variable")?;
        let range_start = self.parse_expr_no_struct_lit()?;
        self.expect(&TokenKind::DotDot, "expected '..' in parallel_for range")?;
        let range_end = self.parse_expr_no_struct_lit()?;
        let body = self.parse_block()?;
        let end_span = body.span;
        Ok(Stmt::ParallelFor {
            var,
            var_span,
            start: range_start,
            end: range_end,
            body,
            span: start_span.merge(end_span),
        })
    }

    fn parse_match_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::Match, "expected 'match'")?.span;
        let scrutinee = self.parse_expr_no_struct_lit()?;
        self.expect(&TokenKind::LBrace, "expected '{' after match scrutinee")?;

        let mut arms = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            let (first, arm_start) =
                self.expect_ident("expected enum name in match arm (e.g., Enum::Variant or mod::Enum::Variant)")?;
            let (enum_name, variant_name) = if self.eat(&TokenKind::ColonColon) {
                let (second, _) = self.expect_ident("expected variant or enum name after '::'")?;
                if self.eat(&TokenKind::ColonColon) || self.eat(&TokenKind::Dot) {
                    let (third, _) =
                        self.expect_ident("expected variant name after enum name")?;
                    (format!("{first}::{second}"), third)
                } else {
                    (first, second)
                }
            } else if self.eat(&TokenKind::Dot) {
                let (second, _) = self.expect_ident("expected variant name after '.'")?;
                (first, second)
            } else {
                return Err(self.error_here("expected '::' or '.' between enum name and variant"));
            };

            let (binding, binding_span) = if self.eat(&TokenKind::LParen) {
                let (bname, bspan) =
                    self.expect_ident("expected payload binding identifier in match arm")?;
                self.expect(&TokenKind::RParen, "expected ')' after payload binding")?;
                (Some(bname), Some(bspan))
            } else {
                (None, None)
            };

            self.expect(&TokenKind::FatArrow, "expected '=>' after match pattern")?;
            let body = self.parse_block()?;
            let arm_span = arm_start.merge(body.span);
            arms.push(MatchArm {
                enum_name,
                variant_name,
                binding,
                binding_span,
                body,
                span: arm_span,
            });

            self.eat(&TokenKind::Comma);
        }

        let end_span = self
            .expect(&TokenKind::RBrace, "expected '}' to close match block")?
            .span;
        Ok(Stmt::Match {
            scrutinee,
            arms,
            span: start_span.merge(end_span),
        })
    }

    fn parse_expr_no_struct_lit(&mut self) -> Result<Expr, ParseError> {
        let prev = self.allow_struct_lit;
        self.allow_struct_lit = false;
        let res = self.parse_expr();
        self.allow_struct_lit = prev;
        res
    }

    fn parse_try_catch_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::Try, "expected 'try'")?.span;

        let policy = match self.peek_kind() {
            TokenKind::Rollback => {
                self.advance();
                TryPolicy::Rollback
            }
            TokenKind::Clamp => {
                self.advance();
                TryPolicy::Clamp
            }
            TokenKind::Skip => {
                self.advance();
                TryPolicy::Skip
            }
            TokenKind::Halt => {
                self.advance();
                TryPolicy::Halt
            }
            _ => {
                return Err(self.error_here(
                    "expected try policy ('rollback', 'clamp', 'skip', or 'halt') after 'try'",
                ));
            }
        };

        self.expect(
            &TokenKind::LParen,
            "expected '(' with scoped component list after try policy",
        )?;
        let mut components = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.is_at_end() {
            let (comp_name, _) =
                self.expect_ident("expected component name inside 'try <policy> (...)'")?;
            components.push(comp_name);
            if !self.eat(&TokenKind::Comma) && !self.check(&TokenKind::RParen) {
                return Err(self.error_here("expected ',' or ')' in try component list"));
            }
        }
        if components.is_empty() {
            return Err(self.error_here("expected at least one component name inside 'try <policy> (...)'"));
        }
        self.expect(&TokenKind::RParen, "expected ')' after component list")?;

        let try_block = self.parse_block()?;
        let mut end_span = try_block.span;

        let (catch_binding, catch_block) = if self.eat(&TokenKind::Catch) {
            let binding = if self.eat(&TokenKind::LParen) {
                let (err_name, _) = self.expect_ident("expected error binding identifier")?;
                self.expect(&TokenKind::RParen, "expected ')' after catch binding")?;
                Some(err_name)
            } else {
                None
            };
            let cb = self.parse_block()?;
            end_span = cb.span;
            (binding, Some(cb))
        } else {
            (None, None)
        };

        Ok(Stmt::TryCatch {
            policy,
            components,
            try_block,
            catch_binding,
            catch_block,
            span: start_span.merge(end_span),
        })
    }

    fn parse_brief_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::Brief, "expected 'brief'")?.span;
        let body = self.parse_block()?;
        let end_span = body.span;
        Ok(Stmt::Brief {
            body,
            span: start_span.merge(end_span),
        })
    }

    fn parse_loan_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::Loan, "expected 'loan'")?.span;
        let body = self.parse_block()?;
        let end_span = body.span;
        Ok(Stmt::Loan {
            body,
            span: start_span.merge(end_span),
        })
    }

    fn parse_mock_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::Mock, "expected 'mock'")?.span;
        self.expect(&TokenKind::LParen, "expected '(' after 'mock'")?;
        let mut bindings = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.is_at_end() {
            let (bridge_fn, bridge_span) =
                self.expect_ident("expected bridge function name in 'mock (...)'")?;
            self.expect(
                &TokenKind::FatArrow,
                "expected '=>' after bridge function name in 'mock (...)'",
            )?;
            let (stub_first, stub_start_span) =
                self.expect_ident("expected stub function name after '=>' in 'mock (...)'")?;
            let (stub_fn, stub_span) = if self.eat(&TokenKind::ColonColon) {
                let (member, member_span) =
                    self.expect_ident("expected function name after '::' in mock stub")?;
                (
                    format!("{stub_first}::{member}"),
                    stub_start_span.merge(member_span),
                )
            } else {
                (stub_first, stub_start_span)
            };
            bindings.push(MockBinding {
                bridge_fn,
                bridge_span,
                stub_fn,
                stub_span,
                span: bridge_span.merge(stub_span),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        if bindings.is_empty() {
            return Err(self.error_here(
                "expected at least one 'bridge_fn => stub_fn' binding inside 'mock (...)'",
            ));
        }
        self.expect(&TokenKind::RParen, "expected ')' after mock bindings")?;
        let body = self.parse_block()?;
        let end_span = body.span;
        Ok(Stmt::Mock {
            bindings,
            body,
            span: start_span.merge(end_span),
        })
    }

    fn parse_forall_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::Forall, "expected 'forall'")?.span;
        self.expect(&TokenKind::LParen, "expected '(' after 'forall'")?;
        let mut params = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.is_at_end() {
            let (name, name_span) =
                self.expect_ident("expected parameter name inside 'forall (...)'")?;
            self.expect(
                &TokenKind::Colon,
                "expected ':' and type after parameter name in 'forall (...)'",
            )?;
            let (ty, ty_span) = self.parse_type()?;
            params.push(ForallParam {
                name,
                ty,
                span: name_span.merge(ty_span),
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        if params.is_empty() {
            return Err(self.error_here(
                "expected at least one 'name: Type' parameter inside 'forall (...)'",
            ));
        }
        self.expect(&TokenKind::RParen, "expected ')' after forall parameters")?;

        let mut runs: Option<u64> = None;
        let mut seed: Option<u64> = None;
        while !self.check(&TokenKind::LBrace) && !self.is_at_end() {
            let (opt_name, _) =
                self.expect_ident("expected 'runs', 'seed', or '{' after 'forall (...)'")?;
            self.expect(
                &TokenKind::Eq,
                &format!("expected '=' after '{opt_name}' in 'forall' header"),
            )?;
            let val = match self.peek_kind() {
                TokenKind::IntLit(v) => {
                    let v = *v;
                    self.advance();
                    v
                }
                _ => {
                    return Err(self.error_here(&format!(
                        "expected non-negative integer literal after '{opt_name} =' in 'forall'"
                    )));
                }
            };
            match opt_name.as_str() {
                "runs" => {
                    if runs.is_some() {
                        return Err(self.error_here("duplicate 'runs' option in 'forall' header"));
                    }
                    if val < 1 {
                        return Err(
                            self.error_here("forall 'runs' must be a positive integer (>= 1)")
                        );
                    }
                    runs = Some(val as u64);
                }
                "seed" => {
                    if seed.is_some() {
                        return Err(self.error_here("duplicate 'seed' option in 'forall' header"));
                    }
                    if val < 0 {
                        return Err(
                            self.error_here("forall 'seed' must be a non-negative integer")
                        );
                    }
                    seed = Some(val as u64);
                }
                other => {
                    return Err(self.error_here(&format!(
                        "unknown 'forall' option '{other}' (expected 'runs' or 'seed')"
                    )));
                }
            }
            self.eat(&TokenKind::Comma);
        }

        let body = self.parse_block()?;
        let end_span = body.span;
        Ok(Stmt::Forall {
            params,
            runs,
            seed,
            body,
            span: start_span.merge(end_span),
        })
    }

    fn parse_return_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::Return, "expected 'return'")?.span;
        let value = if self.check(&TokenKind::Semicolon) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        let end_span = self
            .expect(&TokenKind::Semicolon, "expected ';' after return statement")?
            .span;
        Ok(Stmt::Return {
            value,
            span: start_span.merge(end_span),
        })
    }

    fn parse_fail_stmt(&mut self) -> Result<Stmt, ParseError> {
        let start_span = self.expect(&TokenKind::Fail, "expected 'fail'")?.span;
        let message = if self.check(&TokenKind::Semicolon) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        let end_span = self
            .expect(&TokenKind::Semicolon, "expected ';' after fail statement")?
            .span;
        Ok(Stmt::Fail {
            message,
            span: start_span.merge(end_span),
        })
    }

    fn parse_assign_or_expr_stmt(&mut self) -> Result<Stmt, ParseError> {
        let expr = self.parse_expr()?;
        let assign_op = match self.peek_kind() {
            TokenKind::Eq => Some(AssignOp::Assign),
            TokenKind::PlusEq => Some(AssignOp::AddAssign),
            TokenKind::MinusEq => Some(AssignOp::SubAssign),
            TokenKind::StarEq => Some(AssignOp::MulAssign),
            TokenKind::SlashEq => Some(AssignOp::DivAssign),
            _ => None,
        };

        if let Some(op) = assign_op {
            if !expr.is_assignable() {
                return Err(ParseError {
                    message: "invalid assignment target".to_string(),
                    span: expr.span(),
                });
            }
            self.advance();
            let value = self.parse_expr()?;
            let end_span = self
                .expect(&TokenKind::Semicolon, "expected ';' after assignment")?
                .span;
            let span = expr.span().merge(end_span);
            Ok(Stmt::Assign {
                target: expr,
                op,
                value,
                span,
            })
        } else {
            let end_span = self
                .expect(&TokenKind::Semicolon, "expected ';' after expression")?
                .span;
            let span = expr.span().merge(end_span);
            Ok(Stmt::Expr { expr, span })
        }
    }

    // --- Expressions (precedence climbing) ---

    fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        let lhs = self.parse_cast()?;
        self.parse_expr_from_left(lhs)
    }

    fn parse_expr_from_left(&mut self, lhs: Expr) -> Result<Expr, ParseError> {
        self.parse_binary_rhs(0, lhs)
    }

    fn parse_binary_rhs(&mut self, min_prec: u8, mut lhs: Expr) -> Result<Expr, ParseError> {
        while let Some((op, prec)) = self.peek_binary_op() {
            if prec < min_prec {
                break;
            }
            self.advance();
            let mut rhs = self.parse_cast()?;
            while let Some((_, next_prec)) = self.peek_binary_op() {
                if next_prec > prec {
                    rhs = self.parse_binary_rhs(next_prec, rhs)?;
                } else {
                    break;
                }
            }
            let span = lhs.span().merge(rhs.span());
            lhs = Expr::Binary {
                left: Box::new(lhs),
                op,
                right: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_cast(&mut self) -> Result<Expr, ParseError> {
        let mut expr = self.parse_unary()?;
        while self.eat(&TokenKind::As) {
            let (target_ty, ty_span) = self.parse_type()?;
            let span = expr.span().merge(ty_span);
            expr = Expr::Cast {
                expr: Box::new(expr),
                target_ty,
                span,
            };
        }
        Ok(expr)
    }

    fn peek_binary_op(&self) -> Option<(BinaryOp, u8)> {
        // Standard C11 binary operator precedence (lowest to highest).
        match self.peek_kind() {
            TokenKind::OrOr => Some((BinaryOp::Or, 1)),
            TokenKind::AndAnd => Some((BinaryOp::And, 2)),
            TokenKind::Pipe => Some((BinaryOp::BitOr, 3)),
            TokenKind::Caret => Some((BinaryOp::BitXor, 4)),
            TokenKind::Amp => Some((BinaryOp::BitAnd, 5)),
            TokenKind::EqEq => Some((BinaryOp::Eq, 6)),
            TokenKind::BangEq => Some((BinaryOp::Neq, 6)),
            TokenKind::Lt => Some((BinaryOp::Lt, 7)),
            TokenKind::LtEq => Some((BinaryOp::LtEq, 7)),
            TokenKind::Gt => Some((BinaryOp::Gt, 7)),
            TokenKind::GtEq => Some((BinaryOp::GtEq, 7)),
            TokenKind::Shl => Some((BinaryOp::Shl, 8)),
            TokenKind::Shr => Some((BinaryOp::Shr, 8)),
            TokenKind::Plus => Some((BinaryOp::Add, 9)),
            TokenKind::Minus => Some((BinaryOp::Sub, 9)),
            TokenKind::Star => Some((BinaryOp::Mul, 10)),
            TokenKind::Slash => Some((BinaryOp::Div, 10)),
            TokenKind::Percent => Some((BinaryOp::Mod, 10)),
            _ => None,
        }
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        match self.peek_kind() {
            TokenKind::Minus => {
                let start = self.advance().span;
                let operand = self.parse_unary()?;
                let span = start.merge(operand.span());
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    operand: Box::new(operand),
                    span,
                })
            }
            TokenKind::Bang => {
                let start = self.advance().span;
                let operand = self.parse_unary()?;
                let span = start.merge(operand.span());
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    operand: Box::new(operand),
                    span,
                })
            }
            TokenKind::Tilde => {
                let start = self.advance().span;
                let operand = self.parse_unary()?;
                let span = start.merge(operand.span());
                Ok(Expr::Unary {
                    op: UnaryOp::BitNot,
                    operand: Box::new(operand),
                    span,
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let mut expr = self.parse_primary()?;
        loop {
            match self.peek_kind() {
                TokenKind::LParen => {
                    self.advance();
                    let prev = self.allow_struct_lit;
                    self.allow_struct_lit = true;
                    let mut args = Vec::new();
                    while !self.check(&TokenKind::RParen) && !self.is_at_end() {
                        match self.parse_expr() {
                            Ok(arg) => args.push(arg),
                            Err(err) => {
                                self.allow_struct_lit = prev;
                                return Err(err);
                            }
                        }
                        if !self.eat(&TokenKind::Comma) && !self.check(&TokenKind::RParen) {
                            self.allow_struct_lit = prev;
                            return Err(self.error_here("expected ',' or ')' in argument list"));
                        }
                    }
                    self.allow_struct_lit = prev;
                    let end = self
                        .expect(&TokenKind::RParen, "expected ')' after arguments")?
                        .span;
                    let span = expr.span().merge(end);
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                        span,
                    };
                }
                TokenKind::Dot => {
                    self.advance();
                    let (field, field_span) = self.expect_ident("expected field name after '.'")?;
                    let span = expr.span().merge(field_span);
                    expr = Expr::FieldAccess {
                        object: Box::new(expr),
                        field,
                        span,
                    };
                }
                TokenKind::LBracket => {
                    self.advance();
                    let index = self.parse_expr()?;
                    let end = self
                        .expect(&TokenKind::RBracket, "expected ']' after index expression")?
                        .span;
                    let span = expr.span().merge(end);
                    expr = Expr::Index {
                        object: Box::new(expr),
                        index: Box::new(index),
                        span,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::IntLit(v) => {
                self.advance();
                Ok(Expr::IntLit(v, tok.span))
            }
            TokenKind::FloatLit(v) => {
                self.advance();
                Ok(Expr::FloatLit(v, tok.span))
            }
            TokenKind::True => {
                self.advance();
                Ok(Expr::BoolLit(true, tok.span))
            }
            TokenKind::False => {
                self.advance();
                Ok(Expr::BoolLit(false, tok.span))
            }
            TokenKind::StringLit(s) => {
                self.advance();
                Ok(Expr::StringLit(s, tok.span))
            }
            TokenKind::Ident(ref name)
                if name == "alive" && matches!(self.peek_kind_at(1), TokenKind::LParen) =>
            {
                let start = self.advance().span;
                self.expect(&TokenKind::LParen, "expected '(' after 'alive'")?;
                let prev = self.allow_struct_lit;
                self.allow_struct_lit = true;
                let target_res = self.parse_expr();
                self.allow_struct_lit = prev;
                let target = target_res?;
                let end = self
                    .expect(&TokenKind::RParen, "expected ')' after alive target")?
                    .span;
                Ok(Expr::Alive {
                    target: Box::new(target),
                    span: start.merge(end),
                })
            }
            TokenKind::Ident(name) => {
                self.advance();
                let mut segments = vec![name];
                let mut path_span = tok.span;
                while self.eat(&TokenKind::ColonColon) {
                    let (seg, seg_span) = self.expect_ident("expected identifier after '::'")?;
                    path_span = path_span.merge(seg_span);
                    segments.push(seg);
                }

                if self.allow_struct_lit && self.check(&TokenKind::LBrace) {
                    self.advance(); // consume '{'
                    let mut fields = Vec::new();
                    while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
                        let (fname, fstart) =
                            self.expect_ident("expected field name in struct literal")?;
                        self.expect(&TokenKind::Colon, "expected ':' after struct field name")?;
                        let prev = self.allow_struct_lit;
                        self.allow_struct_lit = true;
                        let val_res = self.parse_expr();
                        self.allow_struct_lit = prev;
                        let val = val_res?;
                        let fspan = fstart.merge(val.span());
                        fields.push((fname, val, fspan));
                        if !self.eat(&TokenKind::Comma) && !self.check(&TokenKind::RBrace) {
                            return Err(self.error_here(
                                "expected ',' or '}' after struct literal field",
                            ));
                        }
                    }
                    let end = self
                        .expect(&TokenKind::RBrace, "expected '}' to close struct literal")?
                        .span;
                    Ok(Expr::StructLit {
                        name: segments.join("::"),
                        fields,
                        span: path_span.merge(end),
                    })
                } else if segments.len() == 1 {
                    Ok(Expr::Ident(segments.pop().unwrap(), path_span))
                } else {
                    Ok(Expr::Path {
                        segments,
                        span: path_span,
                    })
                }
            }
            TokenKind::TypeStr => {
                let start = self.advance().span;
                self.expect(&TokenKind::Lt, "expected '<' after 'Str'")?;
                let len = self.parse_array_len()?;
                self.expect_generic_gt("expected '>' after Str capacity")?;
                self.expect(&TokenKind::Dot, "expected '.from(...)' after 'Str<N>'")?;
                let (method, method_span) = self.expect_ident("expected 'from' after 'Str<N>.'")?;
                if method != "from" {
                    return Err(ParseError {
                        message: format!(
                            "unknown Str constructor 'Str.{method}'; expected 'Str<N>.from(expr)'"
                        ),
                        span: method_span,
                    });
                }
                self.expect(&TokenKind::LParen, "expected '(' after 'Str<N>.from'")?;
                let prev = self.allow_struct_lit;
                self.allow_struct_lit = true;
                let val_res = self.parse_expr();
                self.allow_struct_lit = prev;
                let value = val_res?;
                let end = self
                    .expect(&TokenKind::RParen, "expected ')' after 'Str<N>.from(...)'")?
                    .span;
                Ok(Expr::StrFrom {
                    len,
                    value: Box::new(value),
                    span: start.merge(end),
                })
            }
            TokenKind::TypeList => {
                let start = self.advance().span;
                let elem_ty = if self.eat(&TokenKind::Lt) {
                    let (ty, _) = self.parse_type()?;
                    self.expect_generic_gt("expected '>' after List element type")?;
                    Some(ty)
                } else {
                    None
                };
                self.expect(&TokenKind::Dot, "expected '.new()' after 'List'")?;
                let (method, method_span) = self.expect_ident("expected 'new' after 'List.'")?;
                if method != "new" {
                    return Err(ParseError {
                        message: format!("unknown List constructor 'List.{method}'; expected 'List.new()'"),
                        span: method_span,
                    });
                }
                self.expect(&TokenKind::LParen, "expected '(' after 'List.new'")?;
                let end = self
                    .expect(&TokenKind::RParen, "expected ')' to close 'List.new()'")?
                    .span;
                Ok(Expr::ListNew {
                    elem_ty,
                    span: start.merge(end),
                })
            }
            TokenKind::LBracket => {
                let start = self.advance().span;
                if self.check(&TokenKind::RBracket) {
                    return Err(self.error_here(
                        "empty array literal '[]' is not allowed; fixed-size arrays require at least one element",
                    ));
                }
                let prev = self.allow_struct_lit;
                self.allow_struct_lit = true;
                let first_res = self.parse_expr();
                self.allow_struct_lit = prev;
                let first = first_res?;

                if self.eat(&TokenKind::Semicolon) {
                    let len = self.parse_array_len()?;
                    let end = self
                        .expect(&TokenKind::RBracket, "expected ']' after array repeat literal")?
                        .span;
                    return Ok(Expr::ArrayRepeat {
                        value: Box::new(first),
                        len,
                        span: start.merge(end),
                    });
                }

                let mut elements = vec![first];
                while self.eat(&TokenKind::Comma) {
                    if self.check(&TokenKind::RBracket) {
                        break;
                    }
                    let prev = self.allow_struct_lit;
                    self.allow_struct_lit = true;
                    let elem_res = self.parse_expr();
                    self.allow_struct_lit = prev;
                    elements.push(elem_res?);
                }
                let end = self
                    .expect(&TokenKind::RBracket, "expected ',' or ']' in array literal")?
                    .span;
                Ok(Expr::ArrayLit {
                    elements,
                    span: start.merge(end),
                })
            }
            TokenKind::Clamp if matches!(self.peek_kind_at(1), TokenKind::LParen) => {
                self.advance();
                Ok(Expr::Ident("clamp".to_string(), tok.span))
            }
            TokenKind::LParen => {
                self.advance();
                let prev = self.allow_struct_lit;
                self.allow_struct_lit = true;
                let inner_res = self.parse_expr();
                self.allow_struct_lit = prev;
                let inner = inner_res?;
                self.expect(&TokenKind::RParen, "expected ')' after expression")?;
                Ok(inner)
            }
            _ => Err(self.error_here("expected expression")),
        }
    }

    // --- Token stream helpers ---

    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len().saturating_sub(1))]
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    fn peek_kind_at(&self, offset: usize) -> &TokenKind {
        let idx = self.pos.saturating_add(offset);
        self.tokens
            .get(idx)
            .map(|t| &t.kind)
            .unwrap_or(&TokenKind::Eof)
    }

    fn is_at_end(&self) -> bool {
        matches!(self.peek_kind(), TokenKind::Eof)
    }

    fn advance(&mut self) -> Token {
        let tok = self.peek().clone();
        if !self.is_at_end() {
            self.pos += 1;
        }
        tok
    }

    fn check(&self, kind: &TokenKind) -> bool {
        self.peek_kind() == kind
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.check(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn eat_token(&mut self, kind: &TokenKind) -> Option<Token> {
        if self.check(kind) {
            Some(self.advance())
        } else {
            None
        }
    }

    fn expect(&mut self, kind: &TokenKind, msg: &str) -> Result<Token, ParseError> {
        if self.check(kind) {
            Ok(self.advance())
        } else {
            Err(self.error_here(msg))
        }
    }

    fn expect_ident(&mut self, msg: &str) -> Result<(String, Span), ParseError> {
        let tok = self.peek().clone();
        if let TokenKind::Ident(name) = tok.kind {
            self.advance();
            Ok((name, tok.span))
        } else {
            Err(self.error_here(msg))
        }
    }

    fn error_here(&self, msg: &str) -> ParseError {
        let tok = self.peek();
        ParseError {
            message: format!("{msg} (found {:?})", tok.kind),
            span: tok.span,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;

    fn parse_src(src: &str) -> Result<Program, ParseError> {
        let tokens = Lexer::new(src).tokenize().expect("lex should succeed");
        Parser::new(tokens).parse_program()
    }

    #[test]
    fn parses_components_leases_externs_and_functions() {
        let src = r#"
            extern fn write_log(msg: String) -> Int;

            comp Position {
                x: Float,
                y: Float,
            }

            lease comp Projectile {
                damage: Int,
                active: Bool,
            }

            fn tick(proj: Projectile, dt: Float) -> Void r [Position] w [Position] {
                if alive(proj) {
                    Position[0].x += dt;
                } else {
                    write_log("expired");
                }

                try rollback (Position, Projectile) {
                    if Position[0].x < 0.0 {
                        fail "out of bounds";
                    }
                }
            }
        "#;

        let program = parse_src(src).expect("should parse cleanly");
        assert_eq!(program.items.len(), 4);
        assert!(matches!(program.items[0], Item::ExternFn(_)));
        assert!(matches!(program.items[1], Item::Component(_)));
        assert!(matches!(program.items[2], Item::LeaseComponent(_)));
        if let Item::Fn(f) = &program.items[3] {
            assert_eq!(f.name, "tick");
            assert_eq!(f.reads, vec!["Position"]);
            assert_eq!(f.writes, vec!["Position"]);
            assert_eq!(f.body.stmts.len(), 2);
            assert!(matches!(f.body.stmts[0], Stmt::IfAlive { .. }));
            assert!(matches!(
                &f.body.stmts[1],
                Stmt::TryCatch {
                    policy: TryPolicy::Rollback,
                    components,
                    catch_block: None,
                    ..
                } if components == &vec!["Position".to_string(), "Projectile".to_string()]
            ));
        } else {
            panic!("expected Item::Fn");
        }
    }

    #[test]
    fn parses_parenthesized_if_else_while_and_operator_precedence() {
        let src = r#"
            fn check(a: Int, b: Int, c: Int) -> Bool r [] w [] {
                let mut i: Int = 0;
                let mut ok: Bool = false;
                while (i < a && b >= 0) {
                    if (i == c || i != b && i <= a && i > 0) {
                        ok = true;
                    } else {
                        ok = false;
                    }
                    i += 1;
                }
                return ok;
            }
        "#;
        let prog = parse_src(src).expect("should parse cleanly");
        let Item::Fn(f) = &prog.items[0] else {
            panic!("expected fn");
        };
        let Stmt::While {
            condition, body, ..
        } = &f.body.stmts[2]
        else {
            panic!("expected while stmt");
        };
        assert!(matches!(
            condition,
            Expr::Binary {
                op: BinaryOp::And,
                ..
            }
        ));
        let Stmt::If {
            condition: if_cond,
            else_branch,
            ..
        } = &body.stmts[0]
        else {
            panic!("expected if stmt");
        };
        // `||` must have lower precedence than `&&`
        assert!(matches!(
            if_cond,
            Expr::Binary {
                op: BinaryOp::Or,
                right,
                ..
            } if matches!(right.as_ref(), Expr::Binary { op: BinaryOp::And, .. })
        ));
        assert!(else_branch.is_some());
    }

    #[test]
    fn rejects_if_alive_without_else_branch() {
        let src = r#"
            fn bad(proj: Projectile) r [] w [] {
                if alive(proj) {
                    let x: Int = 1;
                }
            }
        "#;
        let err = parse_src(src).unwrap_err();
        assert!(err.message.contains("mandatory else branch"));

        let src_paren = r#"
            fn bad_paren(proj: Projectile) r [] w [] {
                if (alive(proj)) {
                    let x: Int = 1;
                }
            }
        "#;
        let err_paren = parse_src(src_paren).unwrap_err();
        assert!(err_paren.message.contains("mandatory else branch"));
    }

    #[test]
    fn parses_list_types_constructors_and_methods() {
        let src = r#"
            fn demo(input: List<Int>) -> Int r [] w [] {
                let scores: List<Int> = List.new();
                let tags = List<String>.new();
                scores.push(10);
                scores.set(0, 20);
                tags.push("ok");
                let n: Int = scores.len() + input.len();
                let v: Int = scores.get(0);
                scores.clear();
                return n + v;
            }
        "#;
        let prog = parse_src(src).expect("should parse List<T> syntax cleanly");
        let Item::Fn(f) = &prog.items[0] else {
            panic!("expected fn");
        };
        assert_eq!(f.params[0].ty, Type::List(Box::new(Type::Int)));
        assert!(matches!(
            &f.body.stmts[0],
            Stmt::Let {
                ty: Some(Type::List(inner)),
                value: Expr::ListNew { elem_ty: None, .. },
                ..
            } if **inner == Type::Int
        ));
        assert!(matches!(
            &f.body.stmts[1],
            Stmt::Let {
                ty: None,
                value: Expr::ListNew {
                    elem_ty: Some(Type::String),
                    ..
                },
                ..
            }
        ));
    }

    #[test]
    fn rejects_try_without_policy_and_legacy_keywords() {
        let missing_policy = r#"
            fn bad() r [] w [] {
                try (Health) {
                    let x: Int = 1;
                }
            }
        "#;
        let err = parse_src(missing_policy).unwrap_err();
        assert!(err.message.contains("expected try policy"));

        let legacy_comp = "component Pos { x: Float }";
        assert!(parse_src(legacy_comp).is_err());

        let legacy_reads = "fn f() reads [] writes [] { return; }";
        assert!(parse_src(legacy_reads).is_err());
    }

    #[test]
    fn parses_string_methods_concat_and_conversions() {
        let src = r#"
            fn parse_cmd(cmd: String, n: Int) -> Int r [] w [] {
                let tagged: String = "hp=" + int_to_str(n);
                if (cmd.starts_with("hp=") && cmd.contains("=")) {
                    let sub: String = cmd.slice(3, cmd.len());
                    let first: String = sub.char_at(0);
                    if (first != "-" && tagged == cmd) {
                        return str_to_int(sub);
                    }
                }
                return 0;
            }
        "#;
        let prog = parse_src(src).expect("should parse string methods and conversions cleanly");
        assert_eq!(prog.items.len(), 1);
    }

    #[test]
    fn parses_struct_enum_struct_literal_and_match() {
        let src = r#"
            struct CommandLog {
                raw: String,
                applied_hp: Int,
            }

            enum Command {
                SetHp(Int),
                Reset,
                Invalid,
            }

            fn handle(cmd: Command) -> CommandLog r [] w [] {
                let mut hp: Int = 0;
                match cmd {
                    Command.SetHp(v) => {
                        hp = v;
                    },
                    Command.Reset => {
                        hp = 100;
                    },
                    Command.Invalid => {
                        hp = 0;
                    },
                }
                return CommandLog { raw: "ok", applied_hp: hp };
            }
        "#;
        let prog = parse_src(src).expect("should parse struct, enum, literal, and match cleanly");
        assert_eq!(prog.items.len(), 3);
        assert!(matches!(prog.items[0], Item::Struct(_)));
        assert!(matches!(prog.items[1], Item::Enum(_)));
        if let Item::Fn(f) = &prog.items[2] {
            assert!(matches!(f.body.stmts[1], Stmt::Match { .. }));
        } else {
            panic!("expected Item::Fn");
        }
    }

    #[test]
    fn parses_import_declarations() {
        let src = r#"
            import "game_math.aware";
            import "os_bridge/proc.aware";

            fn main() -> Int r [] w [] {
                return 0;
            }
        "#;
        let prog = parse_src(src).expect("should parse import declarations cleanly");
        assert_eq!(prog.items.len(), 3);
        assert!(matches!(
            &prog.items[0],
            Item::Import(imp) if imp.path == "game_math.aware"
        ));
        assert!(matches!(
            &prog.items[1],
            Item::Import(imp) if imp.path == "os_bridge/proc.aware"
        ));
    }

    #[test]
    fn parses_extern_fn_with_explicit_rw_contracts() {
        let src = r#"
            extern fn sdl_poll_quit() -> Int r [Input] w [];
            extern fn display_open(title: String, width: Int, height: Int) -> Int r [] w [Display];
            extern fn raw_helper(x: Int) -> Int;
        "#;
        let prog = parse_src(src).expect("should parse contract-annotated extern fns");
        assert_eq!(prog.items.len(), 3);
        if let Item::ExternFn(ext) = &prog.items[0] {
            assert_eq!(ext.name, "sdl_poll_quit");
            assert_eq!(ext.return_type, Type::Int);
            assert!(ext.has_reads_clause && ext.has_writes_clause);
            assert_eq!(ext.reads, vec!["Input"]);
            assert!(ext.writes.is_empty());
        } else {
            panic!("expected ExternFn");
        }
        if let Item::ExternFn(ext) = &prog.items[1] {
            assert_eq!(ext.name, "display_open");
            assert!(ext.reads.is_empty());
            assert_eq!(ext.writes, vec!["Display"]);
        } else {
            panic!("expected ExternFn");
        }
        if let Item::ExternFn(ext) = &prog.items[2] {
            assert!(!ext.has_reads_clause && !ext.has_writes_clause);
        } else {
            panic!("expected ExternFn");
        }
    }

    #[test]
    fn parses_casts_math_intrinsics_and_for_range_loops() {
        let src = r#"
            fn demo(n: Int) -> Float r [] w [] {
                let mut acc: Float = 0.0;
                for i in 0..n {
                    let f: Float = clamp(i as Float, 0.0, 10.0);
                    acc += sqrt(abs(f)) + min(f, max(1.0, 2.0));
                }
                return acc;
            }
        "#;
        let prog = parse_src(src).expect("should parse casts, math intrinsics, and for loops");
        assert_eq!(prog.items.len(), 1);
        if let Item::Fn(f) = &prog.items[0] {
            assert!(matches!(f.body.stmts[1], Stmt::ForRange { .. }));
        } else {
            panic!("expected Fn");
        }
    }

    #[test]
    fn parses_const_decls_and_break_continue_stmts() {
        let src = r#"
            const WIDTH: Int = 800;
            const GRAVITY: Float = -9.8;
            const ENABLED: Bool = true;
            const TITLE: String = "Aware";

            fn main() -> Int r [] w [] {
                for i in 0..WIDTH {
                    if (i == 2) {
                        continue;
                    }
                    if (i == 5) {
                        break;
                    }
                }
                return 0;
            }
        "#;
        let prog = parse_src(src).expect("should parse const declarations and break/continue");
        assert_eq!(prog.items.len(), 5);
        assert!(matches!(&prog.items[0], Item::Const(c) if c.name == "WIDTH"));
        assert!(matches!(&prog.items[1], Item::Const(c) if c.name == "GRAVITY"));
        assert!(matches!(&prog.items[2], Item::Const(c) if c.name == "ENABLED"));
        assert!(matches!(&prog.items[3], Item::Const(c) if c.name == "TITLE"));
    }

    #[test]
    fn parses_inferred_let_and_rejects_untyped_without_initializer() {
        let ok_src = r#"
            fn main() -> Int r [] w [] {
                let x = 10;
                let mut speed = 250.0;
                let hit = speed > 18.0;
                let explicit: Int = x;
                if (hit) {
                    return explicit;
                }
                return 0;
            }
        "#;
        let prog = parse_src(ok_src).expect("should parse inferred and explicit let bindings");
        if let Item::Fn(f) = &prog.items[0] {
            assert!(matches!(&f.body.stmts[0], Stmt::Let { name, mutable: false, ty: None, .. } if name == "x"));
            assert!(matches!(&f.body.stmts[1], Stmt::Let { name, mutable: true, ty: None, .. } if name == "speed"));
            assert!(matches!(&f.body.stmts[2], Stmt::Let { name, mutable: false, ty: None, .. } if name == "hit"));
            assert!(matches!(&f.body.stmts[3], Stmt::Let { name, mutable: false, ty: Some(Type::Int), .. } if name == "explicit"));
        } else {
            panic!("expected Fn");
        }

        let bad_untyped = r#"
            fn main() -> Int r [] w [] {
                let x;
                return 0;
            }
        "#;
        let err = parse_src(bad_untyped).unwrap_err();
        assert!(
            err.message.contains("cannot infer type for 'x'")
                && err.message.contains("requires an initializer"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn parses_fixed_arrays_bitwise_c_precedence_and_enum_coloncolon() {
        let src = r#"
            const N: Int = 3;

            enum State {
                Idle,
                Active(Int),
            }

            fn main() -> Int r [] w [] {
                let mut a: [Int; N] = [1, 2, 3];
                let z = [0; 4];
                let nested: List<List<Int>> = List.new();
                let bits = 1 | 2 ^ 3 & 4 << 1 + 1;
                let s = State::Active(bits);
                a[0] = z[0];
                match s {
                    State::Idle => { return a[0]; },
                    State::Active(v) => { return v + nested.len(); },
                }
            }
        "#;
        let prog = parse_src(src).expect("should parse arrays, bitwise ops, nested generics, and :: enums");
        if let Item::Fn(f) = &prog.items[2] {
            // Verify C11 precedence on `1 | 2 ^ 3 & 4 << 1 + 1`:
            // parses as `1 | (2 ^ (3 & (4 << (1 + 1))))`.
            if let Stmt::Let { value, .. } = &f.body.stmts[3] {
                match value {
                    Expr::Binary {
                        op: BinaryOp::BitOr,
                        right,
                        ..
                    } => match right.as_ref() {
                        Expr::Binary {
                            op: BinaryOp::BitXor,
                            right,
                            ..
                        } => match right.as_ref() {
                            Expr::Binary {
                                op: BinaryOp::BitAnd,
                                right,
                                ..
                            } => match right.as_ref() {
                                Expr::Binary {
                                    op: BinaryOp::Shl,
                                    right,
                                    ..
                                } => assert!(matches!(
                                    right.as_ref(),
                                    Expr::Binary {
                                        op: BinaryOp::Add,
                                        ..
                                    }
                                )),
                                other => panic!("expected Shl, got {other:?}"),
                            },
                            other => panic!("expected BitAnd, got {other:?}"),
                        },
                        other => panic!("expected BitXor, got {other:?}"),
                    },
                    other => panic!("expected BitOr at root, got {other:?}"),
                }
            } else {
                panic!("expected bits let statement");
            }
        } else {
            panic!("expected main fn");
        }

        // Empty array literal and zero-length array type must be rejected.
        assert!(parse_src("fn main() -> Int r [] w [] { let a = []; return 0; }").is_err());
        assert!(parse_src("fn main() -> Int r [] w [] { let a: [Int; 0] = [1]; return 0; }").is_err());
    }

    #[test]
    fn parses_import_ceilings_and_module_prefixed_paths() {
        let src = r#"
            import "math.aware";
            import "systems/ui.aware" r [Health, Position] w [Display];

            fn main() -> Int r [Health, Position] w [Display] {
                let p: ui::HudPos = ui::HudPos { x: math::BASE_X };
                let mode: ui::Mode = ui::Mode::Active(p.x);
                match mode {
                    ui::Mode::Idle => { return 0; },
                    ui::Mode::Active(v) => { return ui::update_hud(v); },
                }
            }
        "#;
        let prog = parse_src(src).expect("should parse import ceilings and prefixed paths");
        if let Item::Import(imp0) = &prog.items[0] {
            assert_eq!(imp0.path, "math.aware");
            assert!(imp0.reads.is_empty() && imp0.writes.is_empty());
            assert!(!imp0.has_reads_clause && !imp0.has_writes_clause);
        } else {
            panic!("expected Import");
        }
        if let Item::Import(imp1) = &prog.items[1] {
            assert_eq!(imp1.path, "systems/ui.aware");
            assert_eq!(imp1.reads, vec!["Health", "Position"]);
            assert_eq!(imp1.writes, vec!["Display"]);
            assert!(imp1.has_reads_clause && imp1.has_writes_clause);
        } else {
            panic!("expected Import");
        }
    }

    #[test]
    fn parses_fixed_str_types_constructors_and_nested_brief_blocks() {
        let src = r#"
            const NAME_CAP: Int = 32;

            comp Player {
                name: Str<NAME_CAP>,
            }

            struct Badge {
                title: Str<16>,
                tags: [Str<8>; 4],
            }

            fn echo(s: Str<16>) -> Str<16> r [] w [] {
                return s;
            }

            fn main() -> Int r [] w [Player] {
                let mut labels: List<Str<16>> = List.new();
                labels.push(Str<16>.from("alpha"));
                let b = Badge {
                    title: Str<16>.from("vip"),
                    tags: ["a", "b", "c", "d"],
                };
                brief {
                    let outer: String = "p_" + b.title;
                    brief {
                        let inner: String = outer + "_1";
                        Player[0].name = inner;
                    }
                }
                let _e: Str<16> = echo(b.title);
                return labels.len();
            }
        "#;
        let prog = parse_src(src).expect("should parse Str<N>, Str<N>.from, and nested brief");
        // Check Player.name is Type::FixedStr(ArrayLen::Const("NAME_CAP"))
        match &prog.items[1] {
            Item::Component(c) => {
                assert_eq!(
                    c.fields[0].ty,
                    Type::FixedStr(ArrayLen::Const("NAME_CAP".to_string()))
                );
            }
            _ => panic!("expected Component"),
        }
        // Check Badge.tags is [Str<8>; 4]
        match &prog.items[2] {
            Item::Struct(s) => {
                assert_eq!(s.fields[0].ty, Type::FixedStr(ArrayLen::Lit(16)));
                assert_eq!(
                    s.fields[1].ty,
                    Type::Array(
                        Box::new(Type::FixedStr(ArrayLen::Lit(8))),
                        ArrayLen::Lit(4)
                    )
                );
            }
            _ => panic!("expected Struct"),
        }
        // Check nested Brief in main
        match &prog.items[4] {
            Item::Fn(f) => {
                let brief_stmt = f
                    .body
                    .stmts
                    .iter()
                    .find(|s| matches!(s, Stmt::Brief { .. }))
                    .expect("expected outer Brief stmt");
                if let Stmt::Brief { body, .. } = brief_stmt {
                    assert!(
                        body.stmts.iter().any(|s| matches!(s, Stmt::Brief { .. })),
                        "expected nested Brief stmt"
                    );
                }
            }
            _ => panic!("expected Function"),
        }
        // Zero-length Str<0> must be rejected at parse time
        assert!(parse_src("fn main() -> Int r [] w [] { let s: Str<0> = \"\"; return 0; }").is_err());
    }

    #[test]
    fn parses_loan_blocks_nested_and_file_io_calls() {
        let src = r#"
            fn main() -> Int r [] w [] {
                loan {
                    let a = file_read("a.txt");
                    loan {
                        let b = file_read("b.txt");
                        file_write("out.txt", b);
                    }
                    file_write("copy.txt", a);
                }
                return 0;
            }
        "#;
        let prog = parse_src(src).expect("should parse nested loan blocks and file I/O calls");
        match &prog.items[0] {
            Item::Fn(f) => {
                let outer_loan = f
                    .body
                    .stmts
                    .iter()
                    .find(|s| matches!(s, Stmt::Loan { .. }))
                    .expect("expected outer Loan stmt");
                if let Stmt::Loan { body, .. } = outer_loan {
                    assert!(
                        body.stmts.iter().any(|s| matches!(s, Stmt::Loan { .. })),
                        "expected nested Loan stmt"
                    );
                }
            }
            _ => panic!("expected Fn"),
        }
    }

    #[test]
    fn parses_contextual_alive_as_identifier_and_lease_guard() {
        let src = r#"
            lease comp Proj {
                speed: Float,
            }

            struct Enemy {
                alive: Bool,
            }

            fn tick(alive: Bool, proj: Proj) -> Bool r [Proj] w [Proj] {
                let mut local = Enemy { alive: alive };
                let mut flag = true;
                if (local.alive) {
                    local.alive = false;
                }
                if alive(proj) {
                    flag = proj.speed > 0.0;
                } else {
                    flag = false;
                }
                return flag;
            }

            fn main() -> Int r [] w [] {
                let mut alive = true;
                if (alive) {
                    alive = false;
                }
                if (alive) {
                    return 1;
                }
                return 0;
            }
        "#;
        let tokens = Lexer::new(src).tokenize().expect("lex should succeed");
        let prog = Parser::new(tokens)
            .parse_program()
            .expect("contextual 'alive' variable/param/field and 'if alive(...)' should parse cleanly");
        assert_eq!(prog.items.len(), 4);
        match &prog.items[2] {
            Item::Fn(f) => {
                assert_eq!(f.params[0].name, "alive");
                assert!(matches!(f.body.stmts[3], Stmt::IfAlive { .. }));
            }
            other => panic!("expected fn tick, got {other:?}"),
        }
        match &prog.items[3] {
            Item::Fn(f) => {
                assert!(matches!(&f.body.stmts[0], Stmt::Let { name, mutable: true, .. } if name == "alive"));
            }
            other => panic!("expected fn main, got {other:?}"),
        }
    }

    #[test]
    fn parses_contextual_r_and_w_as_identifiers_and_contracts() {
        let src = r#"
            struct Rgb {
                r: Int,
                g: Int,
                b: Int,
            }

            struct Rect {
                x: Int,
                y: Int,
                w: Int,
                h: Int,
            }

            fn paint(r: Int, w: Int) -> Int r [OsFs] w [OsFs] {
                let col = Rgb { r: r, g: 128, b: 255 };
                let rect = Rect { x: 0, y: 0, w: w, h: 480 };
                let r2 = col.r;
                let w2 = rect.w;
                return r2 + w2;
            }
        "#;
        let prog = parse_src(src).expect("r and w should work as identifiers alongside r/w contracts");
        match &prog.items[2] {
            Item::Fn(f) => {
                assert_eq!(f.params[0].name, "r");
                assert_eq!(f.params[1].name, "w");
                assert_eq!(f.reads, vec!["OsFs"]);
                assert_eq!(f.writes, vec!["OsFs"]);
            }
            _ => panic!("expected Fn"),
        }
    }

    #[test]
    fn parses_in_and_inout_parameter_modes() {
        let src = r#"
            struct Mesh { count: Int }
            struct Frame { drawn: Int }

            fn build_frame(in mesh: Mesh, inout frame: Frame, inout buf: [Int; 4], scale: Float) -> Void r [] w [] {
                frame.drawn = mesh.count + buf[0] + (scale as Int);
            }
        "#;
        let prog = parse_src(src).expect("should parse in and inout parameter modes");
        match &prog.items[2] {
            Item::Fn(f) => {
                assert_eq!(f.params.len(), 4);
                assert_eq!(f.params[0].mode, ParamMode::In);
                assert_eq!(f.params[0].name, "mesh");
                assert_eq!(f.params[1].mode, ParamMode::InOut);
                assert_eq!(f.params[1].name, "frame");
                assert_eq!(f.params[2].mode, ParamMode::InOut);
                assert_eq!(f.params[2].name, "buf");
                assert_eq!(f.params[3].mode, ParamMode::Value);
                assert_eq!(f.params[3].name, "scale");
            }
            _ => panic!("expected Fn"),
        }
    }

    #[test]
    fn parses_in_and_inout_slice_parameters() {
        let src = r#"
            struct Vec2 { x: Float, y: Float }

            fn process(in nums: [Int], inout pts: [Vec2]) -> Int r [] w [] {
                pts[0].x = (nums[0] as Float);
                return nums.len() + pts.len();
            }
        "#;
        let prog = parse_src(src).expect("should parse in [T] and inout [T] slice parameters");
        match &prog.items[1] {
            Item::Fn(f) => {
                assert_eq!(f.params.len(), 2);
                assert_eq!(f.params[0].mode, ParamMode::In);
                assert_eq!(f.params[0].ty, Type::Slice(Box::new(Type::Int)));
                assert_eq!(f.params[1].mode, ParamMode::InOut);
                assert_eq!(
                    f.params[1].ty,
                    Type::Slice(Box::new(Type::Named("Vec2".to_string())))
                );
            }
            _ => panic!("expected Fn"),
        }
    }

    #[test]
    fn parses_parallel_for_statement() {
        let src = r#"
            fn work(in src: [Float], inout dst: [Float], n: Int) -> Void r [] w [] {
                parallel_for i in 0..n {
                    dst[i] = src[i] * 2.0;
                }
            }
        "#;
        let prog = parse_src(src).expect("should parse parallel_for");
        match &prog.items[0] {
            Item::Fn(f) => {
                assert!(matches!(
                    &f.body.stmts[0],
                    Stmt::ParallelFor { var, .. } if var == "i"
                ));
            }
            _ => panic!("expected Fn"),
        }
    }

    #[test]
    fn parses_mock_statement_and_rejects_empty_bindings() {
        let src = r#"
            fn main() -> Int r [OsFs] w [] {
                mock (fs_read => fake_read, fs_exists => stubs::fake_exists,) {
                    let s = fs_read("cfg.txt");
                    return s.len();
                }
            }
        "#;
        let prog = parse_src(src).expect("should parse mock statement with qualified stub");
        match &prog.items[0] {
            Item::Fn(f) => match &f.body.stmts[0] {
                Stmt::Mock { bindings, body, .. } => {
                    assert_eq!(bindings.len(), 2);
                    assert_eq!(bindings[0].bridge_fn, "fs_read");
                    assert_eq!(bindings[0].stub_fn, "fake_read");
                    assert_eq!(bindings[1].bridge_fn, "fs_exists");
                    assert_eq!(bindings[1].stub_fn, "stubs::fake_exists");
                    assert_eq!(body.stmts.len(), 2);
                }
                other => panic!("expected Stmt::Mock, got {other:?}"),
            },
            _ => panic!("expected Fn"),
        }

        let empty_src = r#"
            fn main() -> Int r [] w [] {
                mock () {
                    return 0;
                }
            }
        "#;
        let err = parse_src(empty_src).expect_err("empty mock () must be rejected");
        assert!(
            err.message.contains("at least one"),
            "unexpected error for empty mock: {}",
            err.message
        );
    }

    #[test]
    fn parses_forall_statement_with_options_and_rejects_invalid_headers() {
        let src = r#"
            fn main() -> Int r [] w [] {
                forall (x: Int, y: Float, b: Bool) runs = 250, seed = 42 {
                    if (b) {
                        return x == x && y == y;
                    }
                    return true;
                }
                forall (n: Int) {
                    return n == n;
                }
                return 0;
            }
        "#;
        let prog = parse_src(src).expect("should parse forall statements");
        match &prog.items[0] {
            Item::Fn(f) => {
                match &f.body.stmts[0] {
                    Stmt::Forall {
                        params,
                        runs,
                        seed,
                        body,
                        ..
                    } => {
                        assert_eq!(params.len(), 3);
                        assert_eq!(params[0].name, "x");
                        assert_eq!(params[0].ty, Type::Int);
                        assert_eq!(params[1].name, "y");
                        assert_eq!(params[1].ty, Type::Float);
                        assert_eq!(params[2].name, "b");
                        assert_eq!(params[2].ty, Type::Bool);
                        assert_eq!(*runs, Some(250));
                        assert_eq!(*seed, Some(42));
                        assert_eq!(body.stmts.len(), 2);
                    }
                    other => panic!("expected Stmt::Forall, got {other:?}"),
                }
                match &f.body.stmts[1] {
                    Stmt::Forall {
                        params, runs, seed, ..
                    } => {
                        assert_eq!(params.len(), 1);
                        assert_eq!(*runs, None);
                        assert_eq!(*seed, None);
                    }
                    other => panic!("expected second Stmt::Forall, got {other:?}"),
                }
            }
            _ => panic!("expected Fn"),
        }

        assert!(
            parse_src("fn main() -> Int r [] w [] { forall () { return true; } return 0; }")
                .is_err()
        );
        assert!(
            parse_src(
                "fn main() -> Int r [] w [] { forall (x: Int) runs = 0 { return x == x; } return 0; }"
            )
            .is_err()
        );
    }
}
