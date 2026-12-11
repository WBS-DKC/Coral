//! Parser state, token cursor and top-level driver.

mod attrs;
mod expr;
mod item;
mod paths;
mod pattern;
mod stmt;
mod tag;
mod tree;
mod types;

use coralc_ast::expressions::Expr;
use coralc_ast::items::{File, FileKind, Item, ItemKind};
use coralc_ast::node::{Ident, IdentKind, Node, NodeId};
use coralc_ast::path::{PathIdent, PathIdentKind};
use coralc_ast::patterns::Pattern;
use coralc_ast::statements::Stmt;
use coralc_ast::types::Type;
use coralc_diag::{Diagnostic, Severity, messages, sort_diagnostics};
use coralc_lexer::token::{Keyword, Punct, Token, TokenKind};
use coralc_span::{SourceFile, Span};

/// Result of parsing one source file.
#[derive(Clone, Debug)]
pub struct ParseOutput {
    /// Recovered syntax tree.
    pub file: File,
    /// Diagnostics in stable source order.
    pub diagnostics: Vec<Diagnostic>,
}

impl ParseOutput {
    /// Returns whether any diagnostic is an error.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error)
    }
}

/// Parses a token stream that ends with [`TokenKind::Eof`].
///
/// The returned tree is always present; on errors it contains recovery nodes.
#[must_use]
pub fn parse(file: &SourceFile, tokens: &[Token]) -> ParseOutput {
    let mut parser = Parser::new(file, tokens);
    let tree = parser.parse_file();
    sort_diagnostics(&mut parser.diagnostics);
    ParseOutput {
        file: tree,
        diagnostics: parser.diagnostics,
    }
}

const MAX_DEPTH: u32 = 64;

/// Result of parsing one macro fragment from a token prefix.
#[derive(Clone, Debug)]
pub struct FragmentOutput<T> {
    /// Parsed node, always present (possibly a recovery node).
    pub node: T,
    /// Number of input tokens consumed, excluding the trailing end-of-file.
    pub consumed: usize,
    /// Diagnostics emitted while parsing.
    pub diagnostics: Vec<Diagnostic>,
}

fn parse_fragment_with<T>(
    file: &SourceFile,
    tokens: &[Token],
    parse: impl FnOnce(&mut Parser<'_>) -> T,
) -> FragmentOutput<T> {
    let mut parser = Parser::new(file, tokens);
    let node = parse(&mut parser);
    FragmentOutput {
        node,
        consumed: parser.position,
        diagnostics: parser.diagnostics,
    }
}

/// Parses an expression from the start of `tokens`.
///
/// The caller appends an end-of-file token; parsing stops at the first token
/// that cannot continue the expression, so `consumed` may be a strict prefix.
#[must_use]
pub fn parse_expression_fragment(file: &SourceFile, tokens: &[Token]) -> FragmentOutput<Expr> {
    parse_fragment_with(file, tokens, |parser| parser.parse_expr())
}

/// Parses a type from the start of `tokens`.
#[must_use]
pub fn parse_type_fragment(file: &SourceFile, tokens: &[Token]) -> FragmentOutput<Type> {
    parse_fragment_with(file, tokens, |parser| parser.parse_type())
}

/// Parses a pattern from the start of `tokens`.
#[must_use]
pub fn parse_pattern_fragment(file: &SourceFile, tokens: &[Token]) -> FragmentOutput<Pattern> {
    parse_fragment_with(file, tokens, |parser| parser.parse_pattern())
}

/// Parses a statement from the start of `tokens`.
#[must_use]
pub fn parse_statement_fragment(
    file: &SourceFile,
    tokens: &[Token],
) -> FragmentOutput<Option<Stmt>> {
    parse_fragment_with(file, tokens, |parser| parser.parse_fragment_statement())
}

pub(super) struct Parser<'a> {
    file: &'a SourceFile,
    tokens: &'a [Token],
    position: usize,
    /// Remaining half of a `>`, `>=`, `>>` or `>>=` token split while
    /// closing generic arguments.
    pending: Option<Token>,
    diagnostics: Vec<Diagnostic>,
    next_id: u32,
    depth: u32,
    allow_struct: bool,
}

impl<'a> Parser<'a> {
    fn new(file: &'a SourceFile, tokens: &'a [Token]) -> Self {
        Self {
            file,
            tokens,
            position: 0,
            pending: None,
            diagnostics: Vec::new(),
            next_id: 0,
            depth: 0,
            allow_struct: true,
        }
    }

    fn fork(&self) -> Self {
        Self {
            file: self.file,
            tokens: self.tokens,
            position: self.position,
            pending: self.pending,
            diagnostics: Vec::new(),
            next_id: 0,
            depth: 0,
            allow_struct: self.allow_struct,
        }
    }

    fn eof_token(&self) -> Token {
        let offset = u32::try_from(self.file.len()).unwrap_or(u32::MAX);
        Token::new(TokenKind::Eof, Span::empty(self.file.id(), offset))
    }

    fn raw_token(&self, index: usize) -> Token {
        self.tokens
            .get(index)
            .copied()
            .unwrap_or_else(|| self.eof_token())
    }

    fn current(&self) -> Token {
        self.pending
            .unwrap_or_else(|| self.raw_token(self.position))
    }

    fn peek(&self, distance: usize) -> Token {
        if distance == 0 {
            return self.current();
        }
        if self.pending.is_some() {
            self.raw_token(self.position.saturating_add(distance - 1))
        } else {
            self.raw_token(self.position.saturating_add(distance))
        }
    }

    fn bump(&mut self) -> Token {
        if let Some(token) = self.pending.take() {
            return token;
        }
        let token = self.raw_token(self.position);
        if !token.is_eof() {
            self.position = self.position.saturating_add(1);
        }
        token
    }

    fn at_eof(&self) -> bool {
        self.current().is_eof()
    }

    fn at_punct(&self, punct: Punct) -> bool {
        matches!(self.current().kind, TokenKind::Punct(current) if current == punct)
    }

    fn peek_punct(&self, distance: usize, punct: Punct) -> bool {
        matches!(self.peek(distance).kind, TokenKind::Punct(current) if current == punct)
    }

    fn at_keyword(&self, keyword: Keyword) -> bool {
        matches!(self.current().kind, TokenKind::Keyword(current) if current == keyword)
    }

    fn peek_keyword(&self, distance: usize, keyword: Keyword) -> bool {
        matches!(self.peek(distance).kind, TokenKind::Keyword(current) if current == keyword)
    }

    fn at_ident(&self) -> bool {
        matches!(self.current().kind, TokenKind::Ident)
    }

    fn at_contextual(&self, name: &str) -> bool {
        self.at_ident() && self.text(self.current()) == name
    }

    fn eat_punct(&mut self, punct: Punct) -> bool {
        if self.at_punct(punct) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_keyword(&mut self, keyword: Keyword) -> bool {
        if self.at_keyword(keyword) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn text(&self, token: Token) -> &'a str {
        token.text(self.file)
    }

    fn span_from(&self, start: Span, end: Span) -> Span {
        Span::new(
            self.file.id(),
            start.start.min(end.start),
            start.end.max(end.end),
        )
    }

    fn node<K>(&mut self, span: Span, kind: K) -> Node<K> {
        let id = NodeId::new(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        Node::new(id, span, kind)
    }

    fn push(&mut self, diagnostic: Diagnostic) {
        self.diagnostics.push(diagnostic);
    }

    fn error(&mut self, message_id: &'static str, span: Span) -> Diagnostic {
        Diagnostic::error(messages::PARSE_CODE, message_id, span)
    }

    fn emit_error(&mut self, message_id: &'static str, span: Span) {
        let diagnostic = self.error(message_id, span);
        self.push(diagnostic);
    }

    fn found_arg(&self) -> String {
        let token = self.current();
        let text = self.text(token);
        if text.is_empty() {
            format!("{token:?}")
        } else {
            text.to_owned()
        }
    }

    fn expected_token(&mut self, expected: &str) {
        let token = self.current();
        let diagnostic = if token.is_eof() {
            self.error(messages::PARSE_EXPECTED_TOKEN_EOF, token.span)
                .with_arg("expected", expected)
        } else {
            self.error(messages::PARSE_EXPECTED_TOKEN, token.span)
                .with_arg("expected", expected)
                .with_arg("found", self.found_arg())
        };
        self.push(diagnostic);
    }

    fn expected_ident(&mut self) {
        let token = self.current();
        let diagnostic = if token.is_eof() {
            self.error(messages::PARSE_EXPECTED_IDENTIFIER_EOF, token.span)
        } else {
            self.error(messages::PARSE_EXPECTED_IDENTIFIER, token.span)
                .with_arg("found", self.found_arg())
        };
        self.push(diagnostic);
    }

    fn expected_type(&mut self) {
        let token = self.current();
        let diagnostic = if token.is_eof() {
            self.error(messages::PARSE_EXPECTED_TYPE_EOF, token.span)
        } else {
            self.error(messages::PARSE_EXPECTED_TYPE, token.span)
                .with_arg("found", self.found_arg())
        };
        self.push(diagnostic);
    }

    fn expected_expression(&mut self) {
        let token = self.current();
        let diagnostic = if token.is_eof() {
            self.error(messages::PARSE_EXPECTED_EXPRESSION_EOF, token.span)
        } else {
            self.error(messages::PARSE_EXPECTED_EXPRESSION, token.span)
                .with_arg("found", self.found_arg())
        };
        self.push(diagnostic);
    }

    fn expected_pattern(&mut self) {
        let token = self.current();
        let diagnostic = if token.is_eof() {
            self.error(messages::PARSE_EXPECTED_PATTERN_EOF, token.span)
        } else {
            self.error(messages::PARSE_EXPECTED_PATTERN, token.span)
                .with_arg("found", self.found_arg())
        };
        self.push(diagnostic);
    }

    fn expected_item(&mut self) {
        let token = self.current();
        let diagnostic = if token.is_eof() {
            self.error(messages::PARSE_EXPECTED_ITEM_EOF, token.span)
        } else {
            self.error(messages::PARSE_EXPECTED_ITEM, token.span)
                .with_arg("found", self.found_arg())
        };
        self.push(diagnostic);
    }

    fn expected_tag(&mut self) {
        let token = self.current();
        let diagnostic = if token.is_eof() {
            self.error(messages::PARSE_EXPECTED_TAG_EOF, token.span)
        } else {
            self.error(messages::PARSE_EXPECTED_TAG, token.span)
                .with_arg("found", self.found_arg())
        };
        self.push(diagnostic);
    }

    fn expect_punct(&mut self, punct: Punct, expected: &str) -> bool {
        if self.eat_punct(punct) {
            true
        } else {
            self.expected_token(expected);
            false
        }
    }

    fn expect_keyword(&mut self, keyword: Keyword, expected: &str) -> bool {
        if self.eat_keyword(keyword) {
            true
        } else {
            self.expected_token(expected);
            false
        }
    }

    fn parse_ident(&mut self) -> Ident {
        let token = self.current();
        if matches!(token.kind, TokenKind::Ident) {
            self.bump();
            let name = self.text(token).to_owned();
            self.node(token.span, IdentKind { name })
        } else {
            self.expected_ident();
            self.node(
                token.span,
                IdentKind {
                    name: String::new(),
                },
            )
        }
    }

    fn parse_path_ident(&mut self) -> PathIdent {
        let token = self.current();
        let kind = match token.kind {
            TokenKind::Ident => Some(PathIdentKind::Ident(self.text(token).to_owned())),
            TokenKind::Keyword(Keyword::SelfValue) => Some(PathIdentKind::SelfValue),
            TokenKind::Keyword(Keyword::SelfType) => Some(PathIdentKind::SelfType),
            TokenKind::Keyword(Keyword::Super) => Some(PathIdentKind::Super),
            TokenKind::Keyword(Keyword::Crate) => Some(PathIdentKind::Crate),
            _ => None,
        };
        if let Some(kind) = kind {
            self.bump();
            self.node(token.span, kind)
        } else {
            self.expected_ident();
            self.node(token.span, PathIdentKind::Ident(String::new()))
        }
    }

    fn at_path_start(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::Ident
                | TokenKind::Keyword(Keyword::SelfValue)
                | TokenKind::Keyword(Keyword::SelfType)
                | TokenKind::Keyword(Keyword::Super)
                | TokenKind::Keyword(Keyword::Crate)
                | TokenKind::Punct(Punct::ColonColon)
                | TokenKind::Punct(Punct::Lt)
        )
    }

    fn enter_depth(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            let span = self.current().span;
            let limit = i64::from(MAX_DEPTH);
            let diagnostic = self
                .error(messages::PARSE_RECURSION_LIMIT, span)
                .with_arg("limit", limit);
            self.push(diagnostic);
            if !self.current().is_eof() {
                self.bump();
            }
            return false;
        }
        self.depth = self.depth.saturating_add(1);
        true
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn dummy_expr(&mut self) -> Expr {
        let span = self.current().span;
        let literal = self.node(
            span,
            coralc_ast::node::LiteralKind {
                lexical: None,
                text: String::new(),
            },
        );
        self.node(span, coralc_ast::expressions::ExprKind::Literal(literal))
    }

    fn dummy_type(&mut self) -> Type {
        let span = self.current().span;
        self.node(
            span,
            coralc_ast::types::TypeKind {
                base: coralc_ast::types::BaseType::Infer,
                tag_clause: None,
            },
        )
    }

    fn dummy_pattern(&mut self) -> Pattern {
        let span = self.current().span;
        self.node(span, coralc_ast::patterns::PatternKind::Wildcard)
    }

    fn parse_file(&mut self) -> File {
        let file_span = Span::new(
            self.file.id(),
            0,
            u32::try_from(self.file.len()).unwrap_or(u32::MAX),
        );
        let mut items = Vec::new();
        while !self.at_eof() {
            if self.at_inner_attribute_start() {
                let attribute = self.parse_attribute(true);
                let span = attribute.span;
                items.push(self.node(span, ItemKind::InnerAttribute(attribute)));
                continue;
            }
            let before = (self.position, self.pending.is_some());
            if let Some(item) = self.parse_item() {
                items.push(item);
            }
            if (self.position, self.pending.is_some()) == before {
                if self.at_eof() {
                    break;
                }
                self.bump();
            }
        }
        self.node(file_span, FileKind { items })
    }

    fn parse_module_items(&mut self) -> Vec<Item> {
        let mut items = Vec::new();
        while !self.at_eof() && !self.at_punct(Punct::RBrace) {
            if self.at_inner_attribute_start() {
                let attribute = self.parse_attribute(true);
                let span = attribute.span;
                items.push(self.node(span, ItemKind::InnerAttribute(attribute)));
                continue;
            }
            let before = (self.position, self.pending.is_some());
            if let Some(item) = self.parse_item() {
                items.push(item);
            }
            if (self.position, self.pending.is_some()) == before {
                if self.at_eof() || self.at_punct(Punct::RBrace) {
                    break;
                }
                self.bump();
            }
        }
        items
    }
}
