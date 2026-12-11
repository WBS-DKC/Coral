//! Compile-time tag expressions.

use coralc_ast::tags::{TagClause, TagExpr, TagExprKind};
use coralc_lexer::token::Punct;

use super::Parser;

impl Parser<'_> {
    pub(super) fn parse_tag_expr(&mut self) -> TagExpr {
        self.parse_tag_or()
    }

    fn parse_tag_or(&mut self) -> TagExpr {
        let mut expr = self.parse_tag_and();
        while self.eat_punct(Punct::Pipe) {
            let right = self.parse_tag_and();
            let span = self.span_from(expr.span, right.span);
            expr = self.node(span, TagExprKind::Or(Box::new(expr), Box::new(right)));
        }
        expr
    }

    fn parse_tag_and(&mut self) -> TagExpr {
        let mut expr = self.parse_tag_diff();
        while self.eat_punct(Punct::Amp) {
            let right = self.parse_tag_diff();
            let span = self.span_from(expr.span, right.span);
            expr = self.node(span, TagExprKind::And(Box::new(expr), Box::new(right)));
        }
        expr
    }

    fn parse_tag_diff(&mut self) -> TagExpr {
        let mut expr = self.parse_tag_not();
        while self.eat_punct(Punct::Minus) {
            let right = self.parse_tag_not();
            let span = self.span_from(expr.span, right.span);
            expr = self.node(span, TagExprKind::Diff(Box::new(expr), Box::new(right)));
        }
        expr
    }

    pub(super) fn parse_tag_not(&mut self) -> TagExpr {
        if self.at_punct(Punct::Bang) {
            let start = self.bump().span;
            let inner = self.parse_tag_not();
            let span = self.span_from(start, inner.span);
            return self.node(span, TagExprKind::Not(Box::new(inner)));
        }
        self.parse_tag_atom()
    }

    fn parse_tag_atom(&mut self) -> TagExpr {
        if self.at_punct(Punct::LParen) {
            let start = self.bump().span;
            let inner = self.parse_tag_expr();
            let end = self.current().span;
            self.expect_punct(Punct::RParen, "`)`");
            let span = self.span_from(start, end);
            return self.node(span, TagExprKind::Paren(Box::new(inner)));
        }
        if self.at_ident() {
            let ident = self.parse_ident();
            let span = ident.span;
            return self.node(span, TagExprKind::Atom(ident));
        }
        self.expected_tag();
        let span = self.current().span;
        let ident = self.node(
            span,
            coralc_ast::node::IdentKind {
                name: String::new(),
            },
        );
        self.node(span, TagExprKind::Atom(ident))
    }

    pub(super) fn parse_tag_clause(&mut self) -> Option<TagClause> {
        let positive = if self.at_contextual("with") {
            self.bump();
            true
        } else if self.at_contextual("without") {
            self.bump();
            false
        } else {
            return None;
        };
        let tag = self.parse_tag_expr();
        Some(TagClause { positive, tag })
    }
}
