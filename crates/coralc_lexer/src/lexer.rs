//! Handwritten Coral lexer.

use coralc_diag::{Diagnostic, messages};
use coralc_span::{SourceFile, Span};
use unicode_ident::{is_xid_continue, is_xid_start};

use crate::emit::PendingDiagnostic;
use crate::token::{
    FloatSuffix, ImaginarySuffix, IntSuffix, Keyword, LiteralKind, Punct, Radix, Token, TokenKind,
};

/// Result of lexing one source file.
#[derive(Clone, Debug)]
pub struct LexOutput {
    /// Tokens in source order, ending with an [`TokenKind::Eof`] token.
    pub tokens: Vec<Token>,
    /// Diagnostics produced while scanning.
    pub diagnostics: Vec<Diagnostic>,
}

impl LexOutput {
    /// Returns whether any diagnostic is an error.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == coralc_diag::Severity::Error)
    }
}

/// Lexes a normalized source file.
#[must_use]
pub fn lex(file: &SourceFile) -> LexOutput {
    Lexer::new(file).run()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EscapeContext {
    Char,
    Byte,
    String,
    ByteString,
}

struct Lexer<'a> {
    file: &'a SourceFile,
    text: &'a str,
    position: usize,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Lexer<'a> {
    fn new(file: &'a SourceFile) -> Self {
        Self {
            file,
            text: file.text(),
            position: 0,
            tokens: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn run(mut self) -> LexOutput {
        if self.text.starts_with("#!") && !self.text.starts_with("#![") {
            self.error(
                messages::LEX_SHEBANG_NOT_SUPPORTED,
                Span::new(self.file.id(), 0, 2),
            );
        }
        while let Some(character) = self.peek() {
            match character {
                ' ' | '\t' | '\n' | '\u{000c}' | '\u{000d}' | '\u{feff}' => {
                    self.bump();
                }
                '/' if self.starts_with("//") => self.line_comment(),
                '/' if self.starts_with("/*") => self.block_comment(),
                '"' => self.string(),
                '\'' => self.char_or_lifetime(),
                'r' | 'b' | 'c' => {
                    if !self.prefixed_literal_or_unsupported() {
                        self.identifier();
                    }
                }
                character if character.is_ascii_digit() => self.number(),
                character if is_xid_start(character) || character == '_' => self.identifier(),
                _ => self.punctuation(),
            }
        }
        let eof = self.position;
        self.tokens.push(Token::new(
            TokenKind::Eof,
            Span::empty(self.file.id(), self.offset(eof)),
        ));
        LexOutput {
            tokens: self.tokens,
            diagnostics: self.diagnostics,
        }
    }

    fn peek(&self) -> Option<char> {
        self.text[self.position..].chars().next()
    }

    fn peek_second(&self) -> Option<char> {
        let mut characters = self.text[self.position..].chars();
        characters.next()?;
        characters.next()
    }

    fn bump(&mut self) -> Option<char> {
        let character = self.peek()?;
        self.position += character.len_utf8();
        Some(character)
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.text[self.position..].starts_with(prefix)
    }

    fn offset(&self, byte: usize) -> u32 {
        u32::try_from(byte).unwrap_or(u32::MAX)
    }

    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.file.id(), self.offset(start), self.offset(end))
    }

    fn error(&mut self, message_id: &'static str, span: Span) -> PendingDiagnostic<'_> {
        PendingDiagnostic::new(
            &mut self.diagnostics,
            Diagnostic::error(messages::LEX_CODE, message_id, span),
        )
    }

    fn push(&mut self, kind: TokenKind, start: usize) {
        let span = self.span(start, self.position);
        self.tokens.push(Token::new(kind, span));
    }

    fn line_comment(&mut self) {
        let start = self.position;
        let doc = if self.starts_with("///") && !self.starts_with("////") {
            Some(false)
        } else if self.starts_with("//!") {
            Some(true)
        } else {
            None
        };
        while let Some(character) = self.peek() {
            if character == '\n' {
                break;
            }
            self.bump();
        }
        if let Some(inner) = doc {
            self.push(TokenKind::DocComment { inner }, start);
        }
    }

    fn block_comment(&mut self) {
        let start = self.position;
        self.position += 2;
        let mut depth = 1_usize;
        while self.position < self.text.len() {
            if self.starts_with("/*") {
                self.position += 2;
                depth += 1;
            } else if self.starts_with("*/") {
                self.position += 2;
                depth -= 1;
                if depth == 0 {
                    return;
                }
            } else {
                self.bump();
            }
        }
        self.error(
            messages::LEX_UNTERMINATED_BLOCK_COMMENT,
            self.span(start, self.text.len()),
        );
    }

    fn prefixed_literal_or_unsupported(&mut self) -> bool {
        let start = self.position;
        if self.starts_with("r\"") {
            self.position += 1;
            self.raw_string(start);
            return true;
        }
        if self.starts_with("r#") {
            let after = self.position + 2;
            let next = self.text[after..].chars().next();
            if matches!(next, Some('"' | '#')) {
                self.error(
                    messages::LEX_RAW_STRING_HASH_UNSUPPORTED,
                    self.span(start, start + 2),
                );
                self.position += 2;
                return true;
            }
            if next.is_some_and(|character| is_xid_start(character) || character == '_') {
                self.error(
                    messages::LEX_RAW_IDENTIFIER_UNSUPPORTED,
                    self.span(start, start + 2),
                );
                self.position += 2;
                return true;
            }
        }
        if self.starts_with("br\"") || self.starts_with("br#\"") || self.starts_with("br##") {
            self.error(
                messages::LEX_RAW_BYTE_STRING_UNSUPPORTED,
                self.span(start, start + 2),
            );
            self.position += 2;
            return true;
        }
        if self.starts_with("b\"") {
            self.position += 1;
            self.byte_string(start);
            return true;
        }
        if self.starts_with("b'") {
            self.position += 1;
            self.byte_literal(start);
            return true;
        }
        if self.starts_with("c\"") || self.starts_with("cr\"") || self.starts_with("cr#") {
            self.error(
                messages::LEX_C_STRING_UNSUPPORTED,
                self.span(start, start + 1),
            );
            self.position += 1;
            return true;
        }
        false
    }

    fn identifier(&mut self) {
        let start = self.position;
        let Some(first) = self.bump() else {
            return;
        };
        while self.peek().is_some_and(is_xid_continue) {
            self.bump();
        }
        if first == '_' && self.position == start + 1 {
            self.push(TokenKind::Underscore, start);
            return;
        }
        let text = &self.text[start..self.position];
        let kind = match Keyword::lookup(text) {
            Some(keyword) => TokenKind::Keyword(keyword),
            None => TokenKind::Ident,
        };
        self.push(kind, start);
    }

    fn number(&mut self) {
        if self.text[self.position..].len() >= 2
            && self.starts_with("0")
            && self
                .peek_second()
                .is_some_and(|character| matches!(character, 'x' | 'X' | 'o' | 'O' | 'b' | 'B'))
        {
            self.radix_number();
        } else {
            self.decimal_number();
        }
    }

    fn radix_number(&mut self) {
        let start = self.position;
        self.bump();
        let marker = self.bump().unwrap_or('x');
        let radix = match marker {
            'x' | 'X' => Radix::Hexadecimal,
            'o' | 'O' => Radix::Octal,
            'b' | 'B' => Radix::Binary,
            _ => Radix::Decimal,
        };
        let digits_start = self.position;
        while self
            .peek()
            .is_some_and(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            self.bump();
        }
        let mut run_end = self.position;
        let mut imaginary = false;
        if self.text[digits_start..run_end].ends_with('j') {
            imaginary = true;
            run_end -= 1;
        }
        let mut run = &self.text[digits_start..run_end];
        let mut suffix = None;
        for candidate in [
            IntSuffix::Isize,
            IntSuffix::Usize,
            IntSuffix::I128,
            IntSuffix::U128,
            IntSuffix::I64,
            IntSuffix::U64,
            IntSuffix::I32,
            IntSuffix::U32,
            IntSuffix::I16,
            IntSuffix::U16,
            IntSuffix::I8,
            IntSuffix::U8,
        ] {
            let spelling = candidate.as_str();
            if run.ends_with(spelling) && run.len() > spelling.len() {
                suffix = Some(candidate);
                run = &run[..run.len() - spelling.len()];
                break;
            }
        }
        if !run.chars().any(|character| character != '_') {
            self.error(
                messages::LEX_MISSING_DIGITS_AFTER_RADIX,
                self.span(start, digits_start),
            )
            .with_arg("prefix", radix.prefix());
        } else if let Some((offset, digit)) = run
            .char_indices()
            .find(|(_, character)| *character != '_' && character.to_digit(radix.base()).is_none())
        {
            self.error(
                messages::LEX_INVALID_DIGIT_FOR_BASE,
                self.span(
                    digits_start + offset,
                    digits_start + offset + digit.len_utf8(),
                ),
            )
            .with_arg("digit", digit.to_string())
            .with_arg("radix", radix.base().to_string());
        }
        self.position = run_end;
        if imaginary {
            self.bump();
            self.error(
                messages::LEX_IMAGINARY_REQUIRES_DECIMAL,
                self.span(run_end, run_end + 1),
            );
        }
        self.push(
            TokenKind::Literal(LiteralKind::Int { radix, suffix }),
            start,
        );
    }

    fn decimal_number(&mut self) {
        let start = self.position;
        self.digits();
        let mut is_float = false;
        if self.peek() == Some('.') {
            match self.peek_second() {
                Some(character) if character.is_ascii_digit() => {
                    self.bump();
                    self.digits();
                    is_float = true;
                }
                Some('.') => {}
                Some(character) if is_xid_start(character) || character == '_' => {}
                _ => {
                    self.bump();
                    self.error(
                        messages::LEX_FLOAT_REQUIRES_FRACTION,
                        self.span(start, self.position),
                    );
                }
            }
        }
        if self
            .peek()
            .is_some_and(|character| matches!(character, 'e' | 'E'))
        {
            let exponent_start = self.position;
            self.bump();
            if self
                .peek()
                .is_some_and(|character| matches!(character, '+' | '-'))
            {
                self.bump();
            }
            let digits_start = self.position;
            self.digits();
            if digits_start == self.position {
                self.error(
                    messages::LEX_INVALID_EXPONENT,
                    self.span(exponent_start, self.position),
                );
            }
            is_float = true;
        }
        if is_float {
            let suffix = self.float_suffix();
            let kind = if self.peek() == Some('j') {
                self.bump();
                LiteralKind::Imaginary {
                    is_float: true,
                    suffix: suffix.map(ImaginarySuffix::Float),
                }
            } else {
                LiteralKind::Float { suffix }
            };
            self.push(TokenKind::Literal(kind), start);
        } else {
            let suffix = self.int_suffix();
            let kind = if self.peek() == Some('j') {
                self.bump();
                LiteralKind::Imaginary {
                    is_float: false,
                    suffix: suffix.map(ImaginarySuffix::Integer),
                }
            } else {
                LiteralKind::Int {
                    radix: Radix::Decimal,
                    suffix,
                }
            };
            self.push(TokenKind::Literal(kind), start);
        }
    }

    fn digits(&mut self) {
        while self
            .peek()
            .is_some_and(|character| character.is_ascii_digit() || character == '_')
        {
            self.bump();
        }
    }

    fn int_suffix(&mut self) -> Option<IntSuffix> {
        for candidate in [
            IntSuffix::Isize,
            IntSuffix::Usize,
            IntSuffix::I128,
            IntSuffix::U128,
            IntSuffix::I16,
            IntSuffix::U16,
            IntSuffix::I32,
            IntSuffix::U32,
            IntSuffix::I64,
            IntSuffix::U64,
            IntSuffix::I8,
            IntSuffix::U8,
        ] {
            if self.starts_with(candidate.as_str()) {
                self.position += candidate.as_str().len();
                return Some(candidate);
            }
        }
        None
    }

    fn float_suffix(&mut self) -> Option<FloatSuffix> {
        for candidate in [
            FloatSuffix::Bf16,
            FloatSuffix::F16,
            FloatSuffix::F32,
            FloatSuffix::F64,
        ] {
            if self.starts_with(candidate.as_str()) {
                self.position += candidate.as_str().len();
                return Some(candidate);
            }
        }
        None
    }

    fn raw_string(&mut self, start: usize) {
        self.bump();
        loop {
            match self.peek() {
                Some('"') => {
                    self.bump();
                    self.push(TokenKind::Literal(LiteralKind::RawString), start);
                    return;
                }
                Some(_) => {
                    self.bump();
                }
                None => {
                    self.error(
                        messages::LEX_UNTERMINATED_RAW_STRING,
                        self.span(start, self.position),
                    );
                    self.push(TokenKind::Literal(LiteralKind::RawString), start);
                    return;
                }
            }
        }
    }

    fn string(&mut self) {
        let start = self.position;
        self.bump();
        loop {
            match self.peek() {
                Some('"') => {
                    self.bump();
                    self.push(TokenKind::Literal(LiteralKind::String), start);
                    return;
                }
                Some('\\') => {
                    self.escape(EscapeContext::String);
                }
                Some(_) => {
                    self.bump();
                }
                None => {
                    self.error(
                        messages::LEX_UNTERMINATED_STRING,
                        self.span(start, self.position),
                    );
                    self.push(TokenKind::Literal(LiteralKind::String), start);
                    return;
                }
            }
        }
    }

    fn byte_string(&mut self, start: usize) {
        self.bump();
        loop {
            match self.peek() {
                Some('"') => {
                    self.bump();
                    self.push(TokenKind::Literal(LiteralKind::ByteString), start);
                    return;
                }
                Some('\\') => {
                    self.escape(EscapeContext::ByteString);
                }
                Some(character) => {
                    if !character.is_ascii() {
                        self.error(
                            messages::LEX_NON_ASCII_BYTE_STRING,
                            self.span(self.position, self.position + character.len_utf8()),
                        )
                        .with_arg("character", character.to_string());
                    }
                    self.bump();
                }
                None => {
                    self.error(
                        messages::LEX_UNTERMINATED_BYTE_STRING,
                        self.span(start, self.position),
                    );
                    self.push(TokenKind::Literal(LiteralKind::ByteString), start);
                    return;
                }
            }
        }
    }

    fn byte_literal(&mut self, start: usize) {
        self.bump();
        match self.peek() {
            None | Some('\n') => {
                self.error(
                    messages::LEX_UNTERMINATED_CHAR,
                    self.span(start, self.position),
                );
            }
            Some('\'') => {
                self.bump();
                self.error(
                    messages::LEX_EMPTY_CHAR_LITERAL,
                    self.span(start, self.position),
                );
                self.push(TokenKind::Literal(LiteralKind::Byte), start);
            }
            Some('\\') => {
                self.escape(EscapeContext::Byte);
                if self.peek() == Some('\'') {
                    self.bump();
                    self.push(TokenKind::Literal(LiteralKind::Byte), start);
                } else {
                    self.error(
                        messages::LEX_UNTERMINATED_CHAR,
                        self.span(start, self.position),
                    );
                }
            }
            Some(character) => {
                if !character.is_ascii() {
                    self.error(
                        messages::LEX_NON_ASCII_BYTE_LITERAL,
                        self.span(self.position, self.position + character.len_utf8()),
                    );
                }
                self.bump();
                if self.peek() == Some('\'') {
                    self.bump();
                    self.push(TokenKind::Literal(LiteralKind::Byte), start);
                } else {
                    self.error(
                        messages::LEX_INVALID_CHAR_LITERAL,
                        self.span(start, self.position),
                    );
                }
            }
        }
    }

    fn char_or_lifetime(&mut self) {
        let start = self.position;
        self.bump();
        match self.peek() {
            None | Some('\n') => {
                self.error(
                    messages::LEX_UNTERMINATED_CHAR,
                    self.span(start, self.position),
                );
            }
            Some('\'') => {
                self.bump();
                self.error(
                    messages::LEX_EMPTY_CHAR_LITERAL,
                    self.span(start, self.position),
                );
                self.push(TokenKind::Literal(LiteralKind::Char), start);
            }
            Some('\\') => {
                self.escape(EscapeContext::Char);
                if self.peek() == Some('\'') {
                    self.bump();
                    self.push(TokenKind::Literal(LiteralKind::Char), start);
                } else {
                    self.error(
                        messages::LEX_UNTERMINATED_CHAR,
                        self.span(start, self.position),
                    );
                }
            }
            Some(character) => {
                self.bump();
                if self.peek() == Some('\'') {
                    self.bump();
                    self.push(TokenKind::Literal(LiteralKind::Char), start);
                    return;
                }
                if is_xid_start(character) || character == '_' {
                    while self.peek().is_some_and(is_xid_continue) {
                        self.bump();
                    }
                    self.lifetime(start);
                } else {
                    while self.peek().is_some_and(is_xid_continue) {
                        self.bump();
                    }
                    let name = &self.text[start + 1..self.position];
                    self.error(
                        messages::LEX_INVALID_LIFETIME_NAME,
                        self.span(start, self.position),
                    )
                    .with_arg("name", name);
                }
            }
        }
    }

    fn lifetime(&mut self, start: usize) {
        let name = &self.text[start + 1..self.position];
        if name != "static" && name != "_" && Keyword::lookup(name).is_some() {
            self.error(
                messages::LEX_INVALID_LIFETIME_NAME,
                self.span(start, self.position),
            )
            .with_arg("name", name);
            return;
        }
        self.push(TokenKind::Lifetime, start);
    }

    fn escape(&mut self, context: EscapeContext) {
        let start = self.position;
        self.bump();
        let Some(character) = self.peek() else {
            self.error(
                messages::LEX_INVALID_ESCAPE,
                self.span(start, self.position),
            )
            .with_arg("escape", "\\");
            return;
        };
        match character {
            '\n' if context == EscapeContext::String => {
                self.bump();
                while self
                    .peek()
                    .is_some_and(|inner| matches!(inner, ' ' | '\t' | '\n'))
                {
                    self.bump();
                }
            }
            'n' | 'r' | 't' | '\\' | '0' | '\'' | '"' => {
                self.bump();
            }
            'x' => self.hex_escape(start, context),
            'u' => self.unicode_escape(start, context),
            other => {
                self.bump();
                self.error(
                    messages::LEX_INVALID_ESCAPE,
                    self.span(start, self.position),
                )
                .with_arg("escape", format!("\\{other}"));
            }
        }
    }

    fn hex_escape(&mut self, start: usize, context: EscapeContext) {
        self.bump();
        let digits_start = self.position;
        let mut digits = String::new();
        for _ in 0..2 {
            match self.peek() {
                Some(character) if character.is_ascii_hexdigit() => {
                    digits.push(character);
                    self.bump();
                }
                Some(character) if !character.is_ascii() => {
                    self.error(
                        messages::LEX_NON_ASCII_HEX_ESCAPE,
                        self.span(self.position, self.position + character.len_utf8()),
                    );
                    self.bump();
                    return;
                }
                _ => break,
            }
        }
        if digits.len() != 2 {
            let text = &self.text[start..self.position.max(digits_start)];
            self.error(
                messages::LEX_INVALID_HEX_ESCAPE,
                self.span(start, self.position),
            )
            .with_arg("escape", text);
            return;
        }
        let value = u32::from_str_radix(&digits, 16).unwrap_or(0);
        if matches!(context, EscapeContext::Char | EscapeContext::String) && value > 0x7f {
            self.error(
                messages::LEX_NON_ASCII_HEX_ESCAPE,
                self.span(start, self.position),
            );
        }
    }

    fn unicode_escape(&mut self, start: usize, context: EscapeContext) {
        self.bump();
        if self.peek() != Some('{') {
            let text = &self.text[start..self.position];
            self.error(
                messages::LEX_INVALID_UNICODE_ESCAPE,
                self.span(start, self.position),
            )
            .with_arg("escape", text);
            return;
        }
        self.bump();
        let mut digits = String::new();
        while self
            .peek()
            .is_some_and(|character| character.is_ascii_hexdigit())
        {
            digits.push(self.bump().unwrap_or('0'));
        }
        if self.peek() != Some('}') || digits.is_empty() {
            while self
                .peek()
                .is_some_and(|character| character.is_ascii_hexdigit())
            {
                self.bump();
            }
            if self.peek() == Some('}') {
                self.bump();
            }
            let text = &self.text[start..self.position];
            self.error(
                messages::LEX_INVALID_UNICODE_ESCAPE,
                self.span(start, self.position),
            )
            .with_arg("escape", text);
            return;
        }
        self.bump();
        let value = u32::from_str_radix(&digits, 16).ok();
        let scalar = value.and_then(char::from_u32);
        let Some(scalar) = scalar else {
            let text = &self.text[start..self.position];
            self.error(
                messages::LEX_INVALID_UNICODE_ESCAPE,
                self.span(start, self.position),
            )
            .with_arg("escape", text);
            return;
        };
        let code = u32::from(scalar);
        match context {
            EscapeContext::Char | EscapeContext::String => {}
            EscapeContext::Byte => {
                if code > 0xff {
                    let text = &self.text[start..self.position];
                    self.error(
                        messages::LEX_BYTE_ESCAPE_OUT_OF_RANGE,
                        self.span(start, self.position),
                    )
                    .with_arg("escape", text);
                } else if code > 0x7f {
                    self.error(
                        messages::LEX_NON_ASCII_BYTE_LITERAL,
                        self.span(start, self.position),
                    );
                }
            }
            EscapeContext::ByteString => {
                if code > 0xff {
                    let text = &self.text[start..self.position];
                    self.error(
                        messages::LEX_BYTE_ESCAPE_OUT_OF_RANGE,
                        self.span(start, self.position),
                    )
                    .with_arg("escape", text);
                } else if code > 0x7f {
                    self.error(
                        messages::LEX_NON_ASCII_BYTE_STRING,
                        self.span(start, self.position),
                    )
                    .with_arg("character", scalar.to_string());
                }
            }
        }
    }

    fn punctuation(&mut self) {
        let start = self.position;
        let Some(character) = self.peek() else {
            return;
        };
        if character == '\\' {
            self.bump();
            self.error(
                messages::LEX_UNEXPECTED_CHARACTER,
                self.span(start, self.position),
            )
            .with_arg("character", character.to_string());
            return;
        }
        let rest = &self.text[self.position..];
        let punct = [
            ("**=", Punct::StarStarEq),
            ("..=", Punct::DotDotEq),
            ("<<=", Punct::ShlEq),
            (">>=", Punct::ShrEq),
            ("::", Punct::ColonColon),
            ("->", Punct::Arrow),
            ("=>", Punct::FatArrow),
            ("<-", Punct::LArrow),
            ("==", Punct::EqEq),
            ("!=", Punct::Ne),
            ("<=", Punct::Le),
            (">=", Punct::Ge),
            ("&&", Punct::AndAnd),
            ("||", Punct::OrOr),
            ("<<", Punct::Shl),
            (">>", Punct::Shr),
            ("+=", Punct::PlusEq),
            ("-=", Punct::MinusEq),
            ("*=", Punct::StarEq),
            ("/=", Punct::SlashEq),
            ("%=", Punct::PercentEq),
            ("&=", Punct::AmpEq),
            ("|=", Punct::PipeEq),
            ("^=", Punct::CaretEq),
            ("@=", Punct::AtEq),
            ("..", Punct::DotDot),
            ("**", Punct::StarStar),
            ("(", Punct::LParen),
            (")", Punct::RParen),
            ("[", Punct::LBracket),
            ("]", Punct::RBracket),
            ("{", Punct::LBrace),
            ("}", Punct::RBrace),
            (",", Punct::Comma),
            (";", Punct::Semi),
            (":", Punct::Colon),
            (".", Punct::Dot),
            ("+", Punct::Plus),
            ("-", Punct::Minus),
            ("*", Punct::Star),
            ("/", Punct::Slash),
            ("%", Punct::Percent),
            ("&", Punct::Amp),
            ("|", Punct::Pipe),
            ("^", Punct::Caret),
            ("!", Punct::Bang),
            ("<", Punct::Lt),
            (">", Punct::Gt),
            ("=", Punct::Eq),
            ("#", Punct::Hash),
            ("@", Punct::At),
            ("?", Punct::Question),
            ("$", Punct::Dollar),
        ]
        .into_iter()
        .find(|(spelling, _)| rest.starts_with(*spelling));
        if let Some((spelling, punct)) = punct {
            self.position += spelling.len();
            self.push(TokenKind::Punct(punct), start);
        } else {
            self.bump();
            self.error(
                messages::LEX_UNEXPECTED_CHARACTER,
                self.span(start, self.position),
            )
            .with_arg("character", character.to_string());
        }
    }
}

/// Whether `name` is spellable as a single module identifier: a non-empty
/// spelling that starts with a letter or `_` and continues with letters,
/// digits or `_`.
pub fn is_module_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_')
        && chars.all(|rest| rest.is_alphanumeric() || rest == '_')
}
