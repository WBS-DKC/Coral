//! Pattern parsing.

use coralc_ast::node::IdentKind;
use coralc_ast::path::{PathIdentKind, TypePath, TypePathKind, TypeSegmentKind};
use coralc_ast::patterns::{
    PathPatternKind, Pattern, PatternKind, RangeBound, RangeBoundKind, StructPatternFieldKind,
    StructPatternFieldValue,
};
use coralc_lexer::token::{Keyword, LiteralKind as LexicalLiteralKind, Punct, TokenKind};
use coralc_span::Span;

use super::Parser;

impl Parser<'_> {
    pub(super) fn parse_pattern(&mut self) -> Pattern {
        let start = self.current().span;
        let leading_pipe = self.eat_punct(Punct::Pipe);
        let mut patterns = vec![self.parse_single_pattern()];
        while self.eat_punct(Punct::Pipe) {
            patterns.push(self.parse_single_pattern());
        }
        if leading_pipe || patterns.len() > 1 {
            let end = patterns.last().map_or(start, |pattern| pattern.span);
            self.node(
                self.span_from(start, end),
                PatternKind::Or {
                    leading_pipe,
                    patterns,
                },
            )
        } else {
            patterns.pop().unwrap_or_else(|| self.dummy_pattern())
        }
    }

    pub(super) fn parse_single_pattern(&mut self) -> Pattern {
        if !self.enter_depth() {
            return self.dummy_pattern();
        }
        let pattern = self.parse_single_pattern_inner();
        self.leave_depth();
        pattern
    }

    fn parse_single_pattern_inner(&mut self) -> Pattern {
        let start = self.current().span;
        match self.current().kind {
            TokenKind::Underscore => {
                let token = self.bump();
                self.node(token.span, PatternKind::Wildcard)
            }
            TokenKind::Punct(Punct::DotDot) => {
                let token = self.bump();
                self.node(token.span, PatternKind::Rest)
            }
            TokenKind::Keyword(Keyword::Mut) => self.parse_binding_pattern(),
            TokenKind::Punct(Punct::LParen) => self.parse_paren_or_tuple_pattern(start),
            TokenKind::Punct(Punct::LBracket) => self.parse_slice_pattern(start),
            TokenKind::Punct(Punct::Minus)
            | TokenKind::Literal(_)
            | TokenKind::Keyword(Keyword::True | Keyword::False) => {
                self.parse_literal_or_range_pattern()
            }
            _ if self.at_path_start() && !self.at_punct(Punct::Lt) => {
                self.parse_path_like_pattern(start)
            }
            _ => {
                self.expected_pattern();
                self.dummy_pattern()
            }
        }
    }

    fn parse_binding_pattern(&mut self) -> Pattern {
        let start = self.bump().span;
        let name = self.parse_ident();
        let subpattern = if self.eat_punct(Punct::At) {
            Some(Box::new(self.parse_single_pattern()))
        } else {
            None
        };
        let span = subpattern
            .as_ref()
            .map_or(name.span, |pattern| pattern.span);
        self.node(
            self.span_from(start, span),
            PatternKind::Ident {
                mutable: true,
                name,
                subpattern,
            },
        )
    }

    fn parse_literal_or_range_pattern(&mut self) -> Pattern {
        let start = self.current().span;
        let negative = self.eat_punct(Punct::Minus);
        let Some(literal) = self.parse_literal() else {
            self.expected_pattern();
            return self.dummy_pattern();
        };
        let numeric = matches!(
            literal.kind.lexical,
            Some(LexicalLiteralKind::Int { .. } | LexicalLiteralKind::Float { .. })
        );
        if numeric && (self.at_punct(Punct::DotDot) || self.at_punct(Punct::DotDotEq)) {
            let inclusive = self.at_punct(Punct::DotDotEq);
            self.bump();
            let bound_start =
                self.node(literal.span, RangeBoundKind::Literal { negative, literal });
            let end_bound = self.parse_range_bound();
            let span = self.span_from(start, end_bound.span);
            return self.node(
                span,
                PatternKind::Range {
                    start: bound_start,
                    end: end_bound,
                    inclusive,
                },
            );
        }
        let span = literal.span;
        self.node(
            self.span_from(start, span),
            PatternKind::Literal { negative, literal },
        )
    }

    fn parse_range_bound(&mut self) -> RangeBound {
        let start = self.current().span;
        let negative = self.eat_punct(Punct::Minus);
        if let Some(literal) = self.parse_literal() {
            let span = literal.span;
            return self.node(
                self.span_from(start, span),
                RangeBoundKind::Literal { negative, literal },
            );
        }
        if !negative && self.at_path_start() {
            let path = self.parse_expr_path();
            let span = path.span;
            return self.node(span, RangeBoundKind::Path(path));
        }
        self.expected_pattern();
        let literal = self.node(
            start,
            coralc_ast::node::LiteralKind {
                lexical: None,
                text: String::new(),
            },
        );
        self.node(start, RangeBoundKind::Literal { negative, literal })
    }

    fn parse_path_like_pattern(&mut self, start: Span) -> Pattern {
        if self.pattern_path_is_range() {
            let path = self.parse_expr_path();
            let start_bound = self.node(path.span, RangeBoundKind::Path(path));
            let inclusive = self.at_punct(Punct::DotDotEq);
            self.bump();
            let end_bound = self.parse_range_bound();
            let span = self.span_from(start, end_bound.span);
            return self.node(
                span,
                PatternKind::Range {
                    start: start_bound,
                    end: end_bound,
                    inclusive,
                },
            );
        }
        if self.pattern_path_is_struct_or_tuple() {
            let path = self.parse_pattern_type_path();
            if self.at_punct(Punct::LBrace) {
                return self.parse_struct_pattern(start, path);
            }
            return self.parse_tuple_struct_pattern(start, path);
        }
        self.parse_bare_path_pattern(start)
    }

    /// Parses a pattern path such as `Shape::Line`. Unlike type paths this
    /// never consumes `(...)`: in pattern position a parenthesized list is a
    /// tuple-struct payload, not `Fn`-style type arguments.
    fn parse_pattern_type_path(&mut self) -> TypePath {
        let start = self.current().span;
        let leading_colon = self.eat_punct(Punct::ColonColon);
        let mut segments = Vec::new();
        loop {
            let ident = self.parse_path_ident();
            let args = if self.at_punct(Punct::Lt) {
                Some(self.parse_generic_args())
            } else {
                None
            };
            let end = args.as_ref().map_or(ident.span, |arguments| arguments.span);
            let span = self.span_from(ident.span, end);
            segments.push(self.node(
                span,
                TypeSegmentKind {
                    ident,
                    args,
                    parenthesized: None,
                },
            ));
            if self.at_punct(Punct::ColonColon) && self.path_ident_ahead(1) {
                self.bump();
            } else {
                break;
            }
        }
        let end = segments.last().map_or(start, |segment| segment.span);
        let span = self.span_from(start, end);
        self.node(
            span,
            TypePathKind::Plain {
                leading_colon,
                segments,
            },
        )
    }

    fn parse_bare_path_pattern(&mut self, start: Span) -> Pattern {
        let leading_colon = self.eat_punct(Punct::ColonColon);
        let mut segments = vec![self.parse_path_ident()];
        while self.at_punct(Punct::ColonColon) && self.path_ident_ahead(1) {
            self.bump();
            segments.push(self.parse_path_ident());
        }
        let mut generics = None;
        if self.at_punct(Punct::ColonColon) && self.peek_punct(1, Punct::Lt) {
            self.bump();
            generics = Some(self.parse_generic_args());
        }
        let end = generics.as_ref().map_or_else(
            || segments.last().map_or(start, |segment| segment.span),
            |args| args.span,
        );
        let span = self.span_from(start, end);
        if !leading_colon && segments.len() == 1 && generics.is_none() {
            let segment = segments
                .pop()
                .unwrap_or_else(|| self.node(start, PathIdentKind::Ident(String::new())));
            if let PathIdentKind::Ident(name) = segment.kind {
                let name = self.node(segment.span, IdentKind { name });
                let subpattern = if self.eat_punct(Punct::At) {
                    Some(Box::new(self.parse_single_pattern()))
                } else {
                    None
                };
                let end = subpattern
                    .as_ref()
                    .map_or(name.span, |pattern| pattern.span);
                return self.node(
                    self.span_from(start, end),
                    PatternKind::Ident {
                        mutable: false,
                        name,
                        subpattern,
                    },
                );
            }
            segments.push(segment);
        }
        let pattern = self.node(
            span,
            PathPatternKind {
                leading_colon,
                segments,
                generics,
            },
        );
        self.node(span, PatternKind::Path(pattern))
    }

    fn parse_struct_pattern(&mut self, start: Span, path: TypePath) -> Pattern {
        self.bump();
        let mut fields = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            let field_start = self.current().span;
            let attrs = self.parse_outer_attributes();
            let field_start = attrs
                .first()
                .map_or(field_start, |attribute| attribute.span);
            let (field, span) = if self.at_punct(Punct::DotDot) {
                self.bump();
                (StructPatternFieldValue::Rest, field_start)
            } else {
                let name = self.parse_ident();
                let pattern = if self.eat_punct(Punct::Colon) {
                    Some(self.parse_pattern())
                } else {
                    None
                };
                let end = pattern.as_ref().map_or(name.span, |pattern| pattern.span);
                (
                    StructPatternFieldValue::Named {
                        name,
                        pattern: pattern.map(Box::new),
                    },
                    self.span_from(field_start, end),
                )
            };
            fields.push(self.node(span, StructPatternFieldKind { attrs, field }));
            if !self.eat_punct(Punct::Comma) {
                break;
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        let span = self.span_from(start, close);
        self.node(span, PatternKind::Struct { path, fields })
    }

    fn parse_tuple_struct_pattern(&mut self, start: Span, path: TypePath) -> Pattern {
        self.bump();
        let (items, trailing_comma, close) = self.parse_pattern_list(Punct::RParen, "`)`");
        let span = self.span_from(start, close);
        self.node(
            span,
            PatternKind::TupleStruct {
                path,
                items,
                trailing_comma,
            },
        )
    }

    fn parse_paren_or_tuple_pattern(&mut self, start: Span) -> Pattern {
        self.bump();
        if self.at_punct(Punct::RParen) {
            let close = self.bump().span;
            return self.node(
                self.span_from(start, close),
                PatternKind::Tuple {
                    items: Vec::new(),
                    trailing_comma: false,
                },
            );
        }
        let first = self.parse_pattern();
        if !self.eat_punct(Punct::Comma) {
            let close = self.current().span;
            self.expect_punct(Punct::RParen, "`)`");
            return self.node(
                self.span_from(start, close),
                PatternKind::Paren(Box::new(first)),
            );
        }
        let mut items = vec![first];
        let mut trailing_comma = true;
        while !self.at_punct(Punct::RParen) && !self.at_eof() {
            items.push(self.parse_pattern());
            trailing_comma = self.eat_punct(Punct::Comma);
            if !trailing_comma {
                break;
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RParen, "`)`");
        self.node(
            self.span_from(start, close),
            PatternKind::Tuple {
                items,
                trailing_comma,
            },
        )
    }

    fn parse_slice_pattern(&mut self, start: Span) -> Pattern {
        self.bump();
        let (items, trailing_comma, close) = self.parse_pattern_list(Punct::RBracket, "`]`");
        self.node(
            self.span_from(start, close),
            PatternKind::Slice {
                items,
                trailing_comma,
            },
        )
    }

    fn parse_pattern_list(&mut self, close: Punct, expected: &str) -> (Vec<Pattern>, bool, Span) {
        let mut items = Vec::new();
        let mut trailing_comma = false;
        while !self.at_punct(close) && !self.at_eof() {
            items.push(self.parse_pattern());
            trailing_comma = self.eat_punct(Punct::Comma);
            if !trailing_comma {
                break;
            }
        }
        let close_span = self.current().span;
        self.expect_punct(close, expected);
        (items, trailing_comma, close_span)
    }

    fn pattern_path_is_range(&self) -> bool {
        let mut probe = self.fork();
        probe.parse_expr_path();
        probe.at_punct(Punct::DotDot) || probe.at_punct(Punct::DotDotEq)
    }

    fn pattern_path_is_struct_or_tuple(&self) -> bool {
        let mut probe = self.fork();
        probe.parse_pattern_type_path();
        probe.at_punct(Punct::LBrace) || probe.at_punct(Punct::LParen)
    }
}
