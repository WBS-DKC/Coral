//! Attributes, doc comments and visibility.

use coralc_ast::attr::{
    Attribute, AttributeInput, AttributeKind, Restriction, Visibility, VisibilityKind,
};
use coralc_ast::node::LiteralKind;
use coralc_ast::path::{PathIdentKind, SimplePathKind};
use coralc_diag::messages;
use coralc_lexer::token::{Keyword, LiteralKind as LexicalLiteralKind, Punct, TokenKind};

use super::Parser;

impl Parser<'_> {
    pub(super) fn at_outer_attribute_start(&self) -> bool {
        match self.current().kind {
            TokenKind::DocComment { inner } => !inner,
            TokenKind::Punct(Punct::Hash) => self.peek_punct(1, Punct::LBracket),
            _ => false,
        }
    }

    pub(super) fn at_inner_attribute_start(&self) -> bool {
        match self.current().kind {
            TokenKind::DocComment { inner } => inner,
            TokenKind::Punct(Punct::Hash) => {
                self.peek_punct(1, Punct::Bang) && self.peek_punct(2, Punct::LBracket)
            }
            _ => false,
        }
    }

    pub(super) fn parse_outer_attributes(&mut self) -> Vec<Attribute> {
        let mut attributes = Vec::new();
        while self.at_outer_attribute_start() {
            attributes.push(self.parse_attribute(false));
        }
        attributes
    }

    /// Parses one attribute or doc comment at the current position.
    pub(super) fn parse_attribute(&mut self, allow_inner: bool) -> Attribute {
        let start = self.current().span;
        if let TokenKind::DocComment { inner } = self.current().kind {
            let token = self.bump();
            let attribute = self.doc_attribute(token, inner);
            if inner && !allow_inner {
                let span = attribute.span;
                self.emit_error(messages::PARSE_INNER_ATTRIBUTE_MISPLACED, span);
            }
            return attribute;
        }

        self.eat_punct(Punct::Hash);
        let mut inner = false;
        if self.at_punct(Punct::Bang) {
            let bang = self.bump();
            inner = true;
            if !allow_inner {
                self.emit_error(messages::PARSE_INNER_ATTRIBUTE_MISPLACED, bang.span);
            }
        }
        self.expect_punct(Punct::LBracket, "`[`");
        let path = self.parse_simple_path();
        let input = if self.at_punct(Punct::LParen) {
            let (trees, _) = self.collect_delimited_contents();
            Some(AttributeInput::Paren(trees))
        } else if self.eat_punct(Punct::Eq) {
            self.parse_literal().map(AttributeInput::Eq)
        } else if self.at_punct(Punct::LBrace) {
            let (trees, _) = self.collect_delimited_contents();
            Some(AttributeInput::Brace(trees))
        } else {
            None
        };
        let end = self.current().span;
        self.expect_punct(Punct::RBracket, "`]`");
        let span = self.span_from(start, end);
        self.node(span, AttributeKind { inner, path, input })
    }

    fn doc_attribute(&mut self, token: coralc_lexer::token::Token, inner: bool) -> Attribute {
        let text = self.text(token);
        let body = text.get(3..).unwrap_or("");
        let literal_text = format!("\"{}\"", body.escape_debug());
        let span = token.span;
        let path_ident = self.node(span, PathIdentKind::Ident("doc".to_owned()));
        let path = self.node(
            span,
            SimplePathKind {
                leading_colon: false,
                segments: vec![path_ident],
            },
        );
        let literal = self.node(
            span,
            LiteralKind {
                lexical: Some(LexicalLiteralKind::String),
                text: literal_text,
            },
        );
        self.node(
            span,
            AttributeKind {
                inner,
                path,
                input: Some(AttributeInput::Eq(literal)),
            },
        )
    }

    pub(super) fn parse_visibility(&mut self) -> Option<Visibility> {
        if !self.at_keyword(Keyword::Pub) {
            return None;
        }
        let start = self.bump().span;
        let mut restriction = None;
        let mut end = start;
        if self.eat_punct(Punct::LParen) {
            let mut found = false;
            let token = self.current();
            let candidate = match token.kind {
                TokenKind::Keyword(Keyword::Crate) => Some(Restriction::Crate),
                TokenKind::Keyword(Keyword::Super) => Some(Restriction::Super),
                TokenKind::Keyword(Keyword::SelfValue) => Some(Restriction::SelfValue),
                _ => None,
            };
            if let Some(restriction_kind) = candidate {
                self.bump();
                restriction = Some(restriction_kind);
                found = true;
            } else {
                let span = token.span;
                self.emit_error(messages::PARSE_INVALID_VISIBILITY_RESTRICTION, span);
                if !token.is_eof() && !self.at_punct(Punct::RParen) {
                    self.bump();
                }
            }
            let _ = found;
            end = self.current().span;
            self.expect_punct(Punct::RParen, "`)`");
        }
        let span = self.span_from(start, end);
        Some(self.node(span, VisibilityKind { restriction }))
    }
}
