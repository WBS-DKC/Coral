//! Token model shared by the lexer, parser and tooling.

use coralc_span::{SourceFile, Span};

/// Strict Coral keyword.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Keyword {
    /// `fn`
    Fn,
    /// `proc`
    Proc,
    /// `let`
    Let,
    /// `mut`
    Mut,
    /// `const`
    Const,
    /// `static`
    Static,
    /// `mod`
    Mod,
    /// `use`
    Use,
    /// `pub`
    Pub,
    /// `struct`
    Struct,
    /// `enum`
    Enum,
    /// `trait`
    Trait,
    /// `impl`
    Impl,
    /// `for`
    For,
    /// `in`
    In,
    /// `where`
    Where,
    /// `type`
    Type,
    /// `tag`
    Tag,
    /// `assert`
    Assert,
    /// `ensures`
    Ensures,
    /// `preserves`
    Preserves,
    /// `trust`
    Trust,
    /// `if`
    If,
    /// `else`
    Else,
    /// `match`
    Match,
    /// `loop`
    Loop,
    /// `while`
    While,
    /// `do`
    Do,
    /// `continue`
    Continue,
    /// `break`
    Break,
    /// `return`
    Return,
    /// `unsafe`
    Unsafe,
    /// `async`
    Async,
    /// `await`
    Await,
    /// `move`
    Move,
    /// `dyn`
    Dyn,
    /// `as`
    As,
    /// `self`
    SelfValue,
    /// `Self`
    SelfType,
    /// `super`
    Super,
    /// `crate`
    Crate,
    /// `extern`
    Extern,
    /// `union`
    Union,
    /// `macro`
    Macro,
    /// `launch`
    Launch,
    /// `true`
    True,
    /// `false`
    False,
}

impl Keyword {
    /// Returns the source spelling of the keyword.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fn => "fn",
            Self::Proc => "proc",
            Self::Let => "let",
            Self::Mut => "mut",
            Self::Const => "const",
            Self::Static => "static",
            Self::Mod => "mod",
            Self::Use => "use",
            Self::Pub => "pub",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Impl => "impl",
            Self::For => "for",
            Self::In => "in",
            Self::Where => "where",
            Self::Type => "type",
            Self::Tag => "tag",
            Self::Assert => "assert",
            Self::Ensures => "ensures",
            Self::Preserves => "preserves",
            Self::Trust => "trust",
            Self::If => "if",
            Self::Else => "else",
            Self::Match => "match",
            Self::Loop => "loop",
            Self::While => "while",
            Self::Do => "do",
            Self::Continue => "continue",
            Self::Break => "break",
            Self::Return => "return",
            Self::Unsafe => "unsafe",
            Self::Async => "async",
            Self::Await => "await",
            Self::Move => "move",
            Self::Dyn => "dyn",
            Self::As => "as",
            Self::SelfValue => "self",
            Self::SelfType => "Self",
            Self::Super => "super",
            Self::Crate => "crate",
            Self::Extern => "extern",
            Self::Union => "union",
            Self::Macro => "macro",
            Self::Launch => "launch",
            Self::True => "true",
            Self::False => "false",
        }
    }

    /// Looks up a strict keyword by spelling.
    #[must_use]
    pub fn lookup(word: &str) -> Option<Self> {
        Some(match word {
            "fn" => Self::Fn,
            "proc" => Self::Proc,
            "let" => Self::Let,
            "mut" => Self::Mut,
            "const" => Self::Const,
            "static" => Self::Static,
            "mod" => Self::Mod,
            "use" => Self::Use,
            "pub" => Self::Pub,
            "struct" => Self::Struct,
            "enum" => Self::Enum,
            "trait" => Self::Trait,
            "impl" => Self::Impl,
            "for" => Self::For,
            "in" => Self::In,
            "where" => Self::Where,
            "type" => Self::Type,
            "tag" => Self::Tag,
            "assert" => Self::Assert,
            "ensures" => Self::Ensures,
            "preserves" => Self::Preserves,
            "trust" => Self::Trust,
            "if" => Self::If,
            "else" => Self::Else,
            "match" => Self::Match,
            "loop" => Self::Loop,
            "while" => Self::While,
            "do" => Self::Do,
            "continue" => Self::Continue,
            "break" => Self::Break,
            "return" => Self::Return,
            "unsafe" => Self::Unsafe,
            "async" => Self::Async,
            "await" => Self::Await,
            "move" => Self::Move,
            "dyn" => Self::Dyn,
            "as" => Self::As,
            "self" => Self::SelfValue,
            "Self" => Self::SelfType,
            "super" => Self::Super,
            "crate" => Self::Crate,
            "extern" => Self::Extern,
            "union" => Self::Union,
            "macro" => Self::Macro,
            "launch" => Self::Launch,
            "true" => Self::True,
            "false" => Self::False,
            _ => return None,
        })
    }
}

/// Radix of an integer literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Radix {
    /// Base 10.
    Decimal,
    /// Base 16, written with `0x`.
    Hexadecimal,
    /// Base 8, written with `0o`.
    Octal,
    /// Base 2, written with `0b`.
    Binary,
}

impl Radix {
    /// Returns the numeric base.
    #[must_use]
    pub const fn base(self) -> u32 {
        match self {
            Self::Decimal => 10,
            Self::Hexadecimal => 16,
            Self::Octal => 8,
            Self::Binary => 2,
        }
    }

    /// Returns the canonical radix prefix used in diagnostics.
    #[must_use]
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Decimal => "",
            Self::Hexadecimal => "0x",
            Self::Octal => "0o",
            Self::Binary => "0b",
        }
    }
}

/// Integer literal suffix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IntSuffix {
    /// `i8`
    I8,
    /// `i16`
    I16,
    /// `i32`
    I32,
    /// `i64`
    I64,
    /// `i128`
    I128,
    /// `isize`
    Isize,
    /// `u8`
    U8,
    /// `u16`
    U16,
    /// `u32`
    U32,
    /// `u64`
    U64,
    /// `u128`
    U128,
    /// `usize`
    Usize,
}

impl IntSuffix {
    /// Returns the source spelling of the suffix.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::I8 => "i8",
            Self::I16 => "i16",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::I128 => "i128",
            Self::Isize => "isize",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::U128 => "u128",
            Self::Usize => "usize",
        }
    }
}

/// Floating-point literal suffix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FloatSuffix {
    /// `f16`
    F16,
    /// `bf16`
    Bf16,
    /// `f32`
    F32,
    /// `f64`
    F64,
}

impl FloatSuffix {
    /// Returns the source spelling of the suffix.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::F16 => "f16",
            Self::Bf16 => "bf16",
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }
}

/// Suffix attached to an imaginary literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ImaginarySuffix {
    /// Integer component suffix, as in `2u8j`.
    Integer(IntSuffix),
    /// Floating component suffix, as in `2.0f32j`.
    Float(FloatSuffix),
}

/// Literal category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LiteralKind {
    /// Integer literal.
    Int {
        /// Radix of the digits.
        radix: Radix,
        /// Optional type suffix.
        suffix: Option<IntSuffix>,
    },
    /// Floating-point literal.
    Float {
        /// Optional type suffix.
        suffix: Option<FloatSuffix>,
    },
    /// Imaginary literal such as `2j` or `2.0f32j`.
    Imaginary {
        /// Whether the literal body has a fractional part or exponent.
        is_float: bool,
        /// Optional component suffix.
        suffix: Option<ImaginarySuffix>,
    },
    /// Character literal.
    Char,
    /// Byte literal.
    Byte,
    /// String literal.
    String,
    /// Raw string literal.
    RawString,
    /// Byte string literal.
    ByteString,
}

/// Punctuation and delimiter token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Punct {
    /// `**=`
    StarStarEq,
    /// `..=`
    DotDotEq,
    /// `<<=`
    ShlEq,
    /// `>>=`
    ShrEq,
    /// `::`
    ColonColon,
    /// `->`
    Arrow,
    /// `=>`
    FatArrow,
    /// `<-`
    LArrow,
    /// `==`
    EqEq,
    /// `!=`
    Ne,
    /// `<=`
    Le,
    /// `>=`
    Ge,
    /// `&&`
    AndAnd,
    /// `||`
    OrOr,
    /// `<<`
    Shl,
    /// `>>`
    Shr,
    /// `+=`
    PlusEq,
    /// `-=`
    MinusEq,
    /// `*=`
    StarEq,
    /// `/=`
    SlashEq,
    /// `%=`
    PercentEq,
    /// `&=`
    AmpEq,
    /// `|=`
    PipeEq,
    /// `^=`
    CaretEq,
    /// `@=`
    AtEq,
    /// `..`
    DotDot,
    /// `**`
    StarStar,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `[`
    LBracket,
    /// `]`
    RBracket,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `,`
    Comma,
    /// `;`
    Semi,
    /// `:`
    Colon,
    /// `.`
    Dot,
    /// `+`
    Plus,
    /// `-`
    Minus,
    /// `*`
    Star,
    /// `/`
    Slash,
    /// `%`
    Percent,
    /// `&`
    Amp,
    /// `|`
    Pipe,
    /// `^`
    Caret,
    /// `!`
    Bang,
    /// `<`
    Lt,
    /// `>`
    Gt,
    /// `=`
    Eq,
    /// `#`
    Hash,
    /// `@`
    At,
    /// `?`
    Question,
    /// `$`
    Dollar,
}

impl Punct {
    /// Returns the source spelling of the punctuation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StarStarEq => "**=",
            Self::DotDotEq => "..=",
            Self::ShlEq => "<<=",
            Self::ShrEq => ">>=",
            Self::ColonColon => "::",
            Self::Arrow => "->",
            Self::FatArrow => "=>",
            Self::LArrow => "<-",
            Self::EqEq => "==",
            Self::Ne => "!=",
            Self::Le => "<=",
            Self::Ge => ">=",
            Self::AndAnd => "&&",
            Self::OrOr => "||",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::PlusEq => "+=",
            Self::MinusEq => "-=",
            Self::StarEq => "*=",
            Self::SlashEq => "/=",
            Self::PercentEq => "%=",
            Self::AmpEq => "&=",
            Self::PipeEq => "|=",
            Self::CaretEq => "^=",
            Self::AtEq => "@=",
            Self::DotDot => "..",
            Self::StarStar => "**",
            Self::LParen => "(",
            Self::RParen => ")",
            Self::LBracket => "[",
            Self::RBracket => "]",
            Self::LBrace => "{",
            Self::RBrace => "}",
            Self::Comma => ",",
            Self::Semi => ";",
            Self::Colon => ":",
            Self::Dot => ".",
            Self::Plus => "+",
            Self::Minus => "-",
            Self::Star => "*",
            Self::Slash => "/",
            Self::Percent => "%",
            Self::Amp => "&",
            Self::Pipe => "|",
            Self::Caret => "^",
            Self::Bang => "!",
            Self::Lt => "<",
            Self::Gt => ">",
            Self::Eq => "=",
            Self::Hash => "#",
            Self::At => "@",
            Self::Question => "?",
            Self::Dollar => "$",
        }
    }
}

/// Token category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TokenKind {
    /// Identifier.
    Ident,
    /// Single `_` wildcard token.
    Underscore,
    /// Lifetime or loop label prefix such as `'a` or `'static`.
    Lifetime,
    /// Doc comment marker with its body; `inner` distinguishes `//!` from `///`.
    DocComment {
        /// Whether the comment is an inner (`//!`) doc comment.
        inner: bool,
    },
    /// Strict keyword.
    Keyword(Keyword),
    /// Literal.
    Literal(LiteralKind),
    /// Punctuation or delimiter.
    Punct(Punct),
    /// End-of-file pseudo token.
    Eof,
}

/// One lexical token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    /// Token category.
    pub kind: TokenKind,
    /// Byte span in the normalized source file.
    pub span: Span,
}

impl Token {
    /// Creates a token.
    #[must_use]
    pub const fn new(kind: TokenKind, span: Span) -> Self {
        Self { kind, span }
    }

    /// Returns the token text in `file`.
    ///
    /// Returns an empty slice when the span does not belong to the file; all
    /// tokens produced by [`crate::lex`] satisfy this invariant.
    #[must_use]
    pub fn text<'a>(&self, file: &'a SourceFile) -> &'a str {
        file.span_text(self.span).unwrap_or_default()
    }

    /// Returns whether this is the end-of-file pseudo token.
    #[must_use]
    pub const fn is_eof(&self) -> bool {
        matches!(self.kind, TokenKind::Eof)
    }
}

/// Delimiter paired by the token-tree builder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Delimiter {
    /// Parentheses.
    Parenthesis,
    /// Square brackets.
    Bracket,
    /// Braces.
    Brace,
}

impl Delimiter {
    /// Returns the opening spelling.
    #[must_use]
    pub const fn open(self) -> &'static str {
        match self {
            Self::Parenthesis => "(",
            Self::Bracket => "[",
            Self::Brace => "{",
        }
    }

    /// Returns the closing spelling.
    #[must_use]
    pub const fn close(self) -> &'static str {
        match self {
            Self::Parenthesis => ")",
            Self::Bracket => "]",
            Self::Brace => "}",
        }
    }
}

/// Macro fragment kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FragmentKind {
    /// `expr`
    Expr,
    /// `ident`
    Ident,
    /// `ty`
    Ty,
    /// `pat`
    Pat,
    /// `stmt`
    Stmt,
    /// `tt`
    Tt,
}

impl FragmentKind {
    /// Returns the source spelling of the fragment kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Expr => "expr",
            Self::Ident => "ident",
            Self::Ty => "ty",
            Self::Pat => "pat",
            Self::Stmt => "stmt",
            Self::Tt => "tt",
        }
    }

    pub(crate) fn lookup(text: &str) -> Option<Self> {
        Some(match text {
            "expr" => Self::Expr,
            "ident" => Self::Ident,
            "ty" => Self::Ty,
            "pat" => Self::Pat,
            "stmt" => Self::Stmt,
            "tt" => Self::Tt,
            _ => return None,
        })
    }
}

/// Repetition operator inside a macro rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RepeatOp {
    /// Zero or more.
    Star,
    /// One or more.
    Plus,
    /// Zero or one.
    Question,
}

impl RepeatOp {
    /// Returns the source spelling of the operator.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Star => "*",
            Self::Plus => "+",
            Self::Question => "?",
        }
    }
}

/// Macro metavariable such as `$x:expr` or the special `$crate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MacroFragment {
    /// Special `$crate` fragment.
    Crate {
        /// Span covering `$crate`.
        span: Span,
    },
    /// Named metavariable with an optional fragment kind.
    MetaVariable {
        /// Span covering `$name[:kind]`.
        span: Span,
        /// Metavariable name.
        name: String,
        /// Optional fragment kind.
        kind: Option<FragmentKind>,
    },
}

/// Macro repetition such as `$( … ),*`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacroRepetition {
    /// Span covering the complete repetition.
    pub span: Span,
    /// Repeated token trees.
    pub children: Vec<TokenTree>,
    /// Optional single-token separator.
    pub separator: Option<Token>,
    /// Repetition operator.
    pub op: RepeatOp,
}

/// Balanced macro token tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenTree {
    /// Single token.
    Token(Token),
    /// Delimited group.
    Delimited {
        /// Delimiter kind.
        delimiter: Delimiter,
        /// Span of the opening delimiter.
        open: Span,
        /// Contents.
        children: Vec<TokenTree>,
        /// Span of the closing delimiter.
        close: Span,
    },
    /// Macro metavariable or `$crate`.
    Fragment(MacroFragment),
    /// Macro repetition.
    Repetition(MacroRepetition),
}

impl TokenTree {
    /// Returns the outermost span of the tree.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Self::Token(token) => token.span,
            Self::Delimited { open, close, .. } => open.join(*close).unwrap_or(*open),
            Self::Fragment(fragment) => match fragment {
                MacroFragment::Crate { span } => *span,
                MacroFragment::MetaVariable { span, .. } => *span,
            },
            Self::Repetition(repetition) => repetition.span,
        }
    }
}
