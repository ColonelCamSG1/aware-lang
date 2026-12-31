use std::fmt;

/// Source span tracking byte offsets and 1-based line/column positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub col: usize,
}

impl Span {
    pub fn new(start: usize, end: usize, line: usize, col: usize) -> Self {
        Self {
            start,
            end,
            line,
            col,
        }
    }

    pub fn merge(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
            line: self.line,
            col: self.col,
        }
    }
}

/// All token kinds recognized by Stage 1 of `awarec`.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Keywords
    Import,
    Comp,
    Lease,
    Struct,
    Enum,
    Match,
    Fn,
    Extern,
    Try,
    Catch,
    Rollback,
    Clamp,
    Skip,
    Halt,
    If,
    Else,
    While,
    For,
    ParallelFor,
    In,
    Inout,
    Break,
    Continue,
    Const,
    As,
    Let,
    Mut,
    Return,
    Fail,
    Brief,
    Loan,
    Mock,
    Forall,
    True,
    False,

    // Built-in basic types
    TypeInt,
    TypeFloat,
    TypeBool,
    TypeString,
    TypeStr,
    TypeVoid,
    TypeList,

    // Identifiers and literals
    Ident(String),
    IntLit(i64),
    FloatLit(f64),
    StringLit(String),

    // Delimiters and punctuation
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    ColonColon,
    Semicolon,
    Dot,
    DotDot,
    Arrow,
    FatArrow,

    // Operators
    Eq,
    EqEq,
    Bang,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    AndAnd,
    OrOr,
    Amp,
    Pipe,
    Caret,
    Tilde,
    Shl,
    Shr,

    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexError {
    pub message: String,
    pub span: Span,
}

impl fmt::Display for LexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "lex error at {}:{}: {}",
            self.span.line, self.span.col, self.message
        )
    }
}

impl std::error::Error for LexError {}

/// Stage 1 lexer for the Aware programming language.
pub struct Lexer<'a> {
    source: &'a str,
    pos: usize,
    line: usize,
    col: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(source: &'a str) -> Self {
        Self {
            source,
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    pub fn tokenize(mut self) -> Result<Vec<Token>, LexError> {
        let mut tokens = Vec::new();
        loop {
            self.skip_whitespace_and_comments()?;
            let start = self.pos;
            let line = self.line;
            let col = self.col;

            let Some(ch) = self.peek_char() else {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    span: Span::new(start, start, line, col),
                });
                break;
            };

            let kind = match ch {
                '(' => {
                    self.advance_char();
                    TokenKind::LParen
                }
                ')' => {
                    self.advance_char();
                    TokenKind::RParen
                }
                '{' => {
                    self.advance_char();
                    TokenKind::LBrace
                }
                '}' => {
                    self.advance_char();
                    TokenKind::RBrace
                }
                '[' => {
                    self.advance_char();
                    TokenKind::LBracket
                }
                ']' => {
                    self.advance_char();
                    TokenKind::RBracket
                }
                ',' => {
                    self.advance_char();
                    TokenKind::Comma
                }
                ':' => {
                    self.advance_char();
                    if self.eat_char(':') {
                        TokenKind::ColonColon
                    } else {
                        TokenKind::Colon
                    }
                }
                ';' => {
                    self.advance_char();
                    TokenKind::Semicolon
                }
                '.' => {
                    self.advance_char();
                    if self.eat_char('.') {
                        TokenKind::DotDot
                    } else {
                        TokenKind::Dot
                    }
                }
                '%' => {
                    self.advance_char();
                    TokenKind::Percent
                }
                '+' => {
                    self.advance_char();
                    if self.eat_char('=') {
                        TokenKind::PlusEq
                    } else {
                        TokenKind::Plus
                    }
                }
                '-' => {
                    self.advance_char();
                    if self.eat_char('>') {
                        TokenKind::Arrow
                    } else if self.eat_char('=') {
                        TokenKind::MinusEq
                    } else {
                        TokenKind::Minus
                    }
                }
                '*' => {
                    self.advance_char();
                    if self.eat_char('=') {
                        TokenKind::StarEq
                    } else {
                        TokenKind::Star
                    }
                }
                '/' => {
                    self.advance_char();
                    if self.eat_char('=') {
                        TokenKind::SlashEq
                    } else {
                        TokenKind::Slash
                    }
                }
                '=' => {
                    self.advance_char();
                    if self.eat_char('=') {
                        TokenKind::EqEq
                    } else if self.eat_char('>') {
                        TokenKind::FatArrow
                    } else {
                        TokenKind::Eq
                    }
                }
                '!' => {
                    self.advance_char();
                    if self.eat_char('=') {
                        TokenKind::BangEq
                    } else {
                        TokenKind::Bang
                    }
                }
                '<' => {
                    self.advance_char();
                    if self.eat_char('=') {
                        TokenKind::LtEq
                    } else if self.eat_char('<') {
                        TokenKind::Shl
                    } else {
                        TokenKind::Lt
                    }
                }
                '>' => {
                    self.advance_char();
                    if self.eat_char('=') {
                        TokenKind::GtEq
                    } else if self.eat_char('>') {
                        TokenKind::Shr
                    } else {
                        TokenKind::Gt
                    }
                }
                '&' => {
                    self.advance_char();
                    if self.eat_char('&') {
                        TokenKind::AndAnd
                    } else {
                        TokenKind::Amp
                    }
                }
                '|' => {
                    self.advance_char();
                    if self.eat_char('|') {
                        TokenKind::OrOr
                    } else {
                        TokenKind::Pipe
                    }
                }
                '^' => {
                    self.advance_char();
                    TokenKind::Caret
                }
                '~' => {
                    self.advance_char();
                    TokenKind::Tilde
                }
                '"' => self.lex_string(start, line, col)?,
                c if c.is_ascii_digit() => self.lex_number(start, line, col)?,
                c if is_ident_start(c) => self.lex_ident_or_keyword(start),
                other => {
                    self.advance_char();
                    return Err(LexError {
                        message: format!("unexpected character '{other}'"),
                        span: Span::new(start, self.pos, line, col),
                    });
                }
            };

            tokens.push(Token {
                kind,
                span: Span::new(start, self.pos, line, col),
            });
        }

        Ok(tokens)
    }

    fn peek_char(&self) -> Option<char> {
        self.source[self.pos..].chars().next()
    }

    fn peek_next_char(&self) -> Option<char> {
        let mut iter = self.source[self.pos..].chars();
        iter.next()?;
        iter.next()
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn eat_char(&mut self, expected: char) -> bool {
        if self.peek_char() == Some(expected) {
            self.advance_char();
            true
        } else {
            false
        }
    }

    fn skip_whitespace_and_comments(&mut self) -> Result<(), LexError> {
        loop {
            while let Some(c) = self.peek_char() {
                if c.is_whitespace() {
                    self.advance_char();
                } else {
                    break;
                }
            }

            if self.peek_char() == Some('/') && self.peek_next_char() == Some('/') {
                while let Some(c) = self.advance_char() {
                    if c == '\n' {
                        break;
                    }
                }
                continue;
            }

            if self.peek_char() == Some('/') && self.peek_next_char() == Some('*') {
                let start = self.pos;
                let line = self.line;
                let col = self.col;
                self.advance_char();
                self.advance_char();
                let mut closed = false;
                while let Some(c) = self.advance_char() {
                    if c == '*' && self.peek_char() == Some('/') {
                        self.advance_char();
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err(LexError {
                        message: "unterminated block comment".to_string(),
                        span: Span::new(start, self.pos, line, col),
                    });
                }
                continue;
            }

            break;
        }
        Ok(())
    }

    fn lex_string(&mut self, start: usize, line: usize, col: usize) -> Result<TokenKind, LexError> {
        self.advance_char(); // opening '"'
        let mut value = String::new();
        while let Some(ch) = self.advance_char() {
            match ch {
                '"' => return Ok(TokenKind::StringLit(value)),
                '\\' => {
                    let Some(esc) = self.advance_char() else {
                        return Err(LexError {
                            message: "unterminated escape sequence in string literal".to_string(),
                            span: Span::new(start, self.pos, line, col),
                        });
                    };
                    match esc {
                        'n' => value.push('\n'),
                        'r' => value.push('\r'),
                        't' => value.push('\t'),
                        '0' => value.push('\0'),
                        '\\' => value.push('\\'),
                        '"' => value.push('"'),
                        other => {
                            return Err(LexError {
                                message: format!("unknown string escape '\\{other}'"),
                                span: Span::new(start, self.pos, line, col),
                            });
                        }
                    }
                }
                '\n' => {
                    return Err(LexError {
                        message: "unterminated string literal".to_string(),
                        span: Span::new(start, self.pos, line, col),
                    });
                }
                other => value.push(other),
            }
        }
        Err(LexError {
            message: "unterminated string literal".to_string(),
            span: Span::new(start, self.pos, line, col),
        })
    }

    fn lex_number(&mut self, start: usize, line: usize, col: usize) -> Result<TokenKind, LexError> {
        while let Some(c) = self.peek_char() {
            if c.is_ascii_digit() || c == '_' {
                self.advance_char();
            } else {
                break;
            }
        }

        let mut is_float = false;
        if self.peek_char() == Some('.')
            && self.peek_next_char().is_some_and(|c| c.is_ascii_digit())
        {
            is_float = true;
            self.advance_char(); // consume '.'
            while let Some(c) = self.peek_char() {
                if c.is_ascii_digit() || c == '_' {
                    self.advance_char();
                } else {
                    break;
                }
            }
        }

        let raw: String = self.source[start..self.pos]
            .chars()
            .filter(|&c| c != '_')
            .collect();

        if is_float {
            let parsed = raw.parse::<f64>().map_err(|_| LexError {
                message: format!("invalid float literal '{raw}'"),
                span: Span::new(start, self.pos, line, col),
            })?;
            Ok(TokenKind::FloatLit(parsed))
        } else {
            let parsed = raw.parse::<i64>().map_err(|_| LexError {
                message: format!("invalid integer literal '{raw}'"),
                span: Span::new(start, self.pos, line, col),
            })?;
            Ok(TokenKind::IntLit(parsed))
        }
    }

    fn lex_ident_or_keyword(&mut self, start: usize) -> TokenKind {
        while let Some(c) = self.peek_char() {
            if is_ident_continue(c) {
                self.advance_char();
            } else {
                break;
            }
        }

        let lexeme = &self.source[start..self.pos];
        match lexeme {
            "import" => TokenKind::Import,
            "comp" => TokenKind::Comp,
            "lease" => TokenKind::Lease,
            "struct" => TokenKind::Struct,
            "enum" => TokenKind::Enum,
            "match" => TokenKind::Match,
            "fn" => TokenKind::Fn,
            "extern" => TokenKind::Extern,
            "try" => TokenKind::Try,
            "catch" => TokenKind::Catch,
            "rollback" => TokenKind::Rollback,
            "clamp" => TokenKind::Clamp,
            "skip" => TokenKind::Skip,
            "halt" => TokenKind::Halt,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "while" => TokenKind::While,
            "for" => TokenKind::For,
            "parallel_for" => TokenKind::ParallelFor,
            "in" => TokenKind::In,
            "inout" => TokenKind::Inout,
            "break" => TokenKind::Break,
            "continue" => TokenKind::Continue,
            "const" => TokenKind::Const,
            "as" => TokenKind::As,
            "let" => TokenKind::Let,
            "mut" => TokenKind::Mut,
            "return" => TokenKind::Return,
            "fail" => TokenKind::Fail,
            "brief" => TokenKind::Brief,
            "loan" => TokenKind::Loan,
            "mock" => TokenKind::Mock,
            "forall" => TokenKind::Forall,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "Int" => TokenKind::TypeInt,
            "Float" => TokenKind::TypeFloat,
            "Bool" => TokenKind::TypeBool,
            "String" => TokenKind::TypeString,
            "Str" => TokenKind::TypeStr,
            "Void" => TokenKind::TypeVoid,
            "List" => TokenKind::TypeList,
            _ => TokenKind::Ident(lexeme.to_string()),
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lexes_aware_keywords_and_types() {
        let src = "import comp lease struct enum match => fn extern r w alive try rollback clamp skip halt catch Int Float Bool String Void List";
        let tokens = Lexer::new(src).tokenize().expect("should lex cleanly");
        let kinds: Vec<TokenKind> = tokens.into_iter().map(|t| t.kind).collect();
        assert_eq!(
            kinds,
            vec![
                TokenKind::Import,
                TokenKind::Comp,
                TokenKind::Lease,
                TokenKind::Struct,
                TokenKind::Enum,
                TokenKind::Match,
                TokenKind::FatArrow,
                TokenKind::Fn,
                TokenKind::Extern,
                TokenKind::Ident("r".to_string()),
                TokenKind::Ident("w".to_string()),
                TokenKind::Ident("alive".to_string()),
                TokenKind::Try,
                TokenKind::Rollback,
                TokenKind::Clamp,
                TokenKind::Skip,
                TokenKind::Halt,
                TokenKind::Catch,
                TokenKind::TypeInt,
                TokenKind::TypeFloat,
                TokenKind::TypeBool,
                TokenKind::TypeString,
                TokenKind::TypeVoid,
                TokenKind::TypeList,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn lexes_literals_operators_and_comments() {
        let src = r#"
            // line comment
            let x: Int = 42;
            /* block comment */
            let y: Float = 3.14;
            let msg: String = "hello\nworld";
            let ok: Bool = true && !false;
        "#;
        let tokens = Lexer::new(src).tokenize().expect("should lex cleanly");
        assert!(tokens.iter().any(|t| t.kind == TokenKind::IntLit(42)));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::FloatLit(3.14)));
        assert!(tokens
            .iter()
            .any(|t| t.kind == TokenKind::StringLit("hello\nworld".to_string())));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::AndAnd));
    }

    #[test]
    fn lexes_comparison_and_logical_operators() {
        let src = "== != < <= > >= && ||";
        let tokens = Lexer::new(src).tokenize().expect("should lex cleanly");
        let kinds: Vec<TokenKind> = tokens.into_iter().map(|t| t.kind).collect();
        assert_eq!(
            kinds,
            vec![
                TokenKind::EqEq,
                TokenKind::BangEq,
                TokenKind::Lt,
                TokenKind::LtEq,
                TokenKind::Gt,
                TokenKind::GtEq,
                TokenKind::AndAnd,
                TokenKind::OrOr,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn lexes_for_range_and_as_cast_tokens() {
        let src = "for i in 0..10 { let f: Float = i as Float; }";
        let tokens = Lexer::new(src).tokenize().expect("should lex cleanly");
        let kinds: Vec<TokenKind> = tokens.into_iter().map(|t| t.kind).collect();
        assert_eq!(
            kinds,
            vec![
                TokenKind::For,
                TokenKind::Ident("i".to_string()),
                TokenKind::In,
                TokenKind::IntLit(0),
                TokenKind::DotDot,
                TokenKind::IntLit(10),
                TokenKind::LBrace,
                TokenKind::Let,
                TokenKind::Ident("f".to_string()),
                TokenKind::Colon,
                TokenKind::TypeFloat,
                TokenKind::Eq,
                TokenKind::Ident("i".to_string()),
                TokenKind::As,
                TokenKind::TypeFloat,
                TokenKind::Semicolon,
                TokenKind::RBrace,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn lexes_const_break_continue_tokens() {
        let src = "const MAX: Int = 10; while (true) { continue; break; }";
        let tokens = Lexer::new(src).tokenize().expect("should lex cleanly");
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Const));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Continue));
        assert!(tokens.iter().any(|t| t.kind == TokenKind::Break));
    }

    #[test]
    fn lexes_bitwise_and_enum_path_tokens() {
        let src = "a & b | c ^ d << 2 >> 1 Mode::Idle [Int; 4]";
        let tokens = Lexer::new(src).tokenize().expect("should lex cleanly");
        let kinds: Vec<TokenKind> = tokens.into_iter().map(|t| t.kind).collect();
        assert_eq!(
            kinds,
            vec![
                TokenKind::Ident("a".to_string()),
                TokenKind::Amp,
                TokenKind::Ident("b".to_string()),
                TokenKind::Pipe,
                TokenKind::Ident("c".to_string()),
                TokenKind::Caret,
                TokenKind::Ident("d".to_string()),
                TokenKind::Shl,
                TokenKind::IntLit(2),
                TokenKind::Shr,
                TokenKind::IntLit(1),
                TokenKind::Ident("Mode".to_string()),
                TokenKind::ColonColon,
                TokenKind::Ident("Idle".to_string()),
                TokenKind::LBracket,
                TokenKind::TypeInt,
                TokenKind::Semicolon,
                TokenKind::IntLit(4),
                TokenKind::RBracket,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn rejects_unterminated_string() {
        let err = Lexer::new("let s = \"oops").tokenize().unwrap_err();
        assert!(err.message.contains("unterminated string"));
    }
}
