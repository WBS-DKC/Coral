//! Type, generic-parameter, bound and where-clause parsing.

use coralc_ast::generics::{
    Bound, Bounds, BoundsKind, GenericParam, GenericParamKind, Generics, GenericsKind, WhereClause,
    WhereClauseKind, WherePredicate, WherePredicateKind,
};
use coralc_ast::types::{BaseType, Type, TypeKind};
use coralc_lexer::token::{Keyword, Punct, TokenKind};
use coralc_span::Span;

use super::Parser;

impl Parser<'_> {
    pub(super) fn parse_type(&mut self) -> Type {
        let ty = self.parse_base_type();
        let clause = if self.at_contextual("with") || self.at_contextual("without") {
            self.parse_tag_clause()
        } else {
            None
        };
        match clause {
            Some(clause) => {
                let span = self.span_from(ty.span, clause.tag.span);
                self.node(
                    span,
                    TypeKind {
                        base: ty.kind.base,
                        tag_clause: Some(clause),
                    },
                )
            }
            None => ty,
        }
    }

    pub(super) fn parse_base_type(&mut self) -> Type {
        if !self.enter_depth() {
            return self.dummy_type();
        }
        let ty = self.parse_base_type_inner();
        self.leave_depth();
        ty
    }

    fn parse_base_type_inner(&mut self) -> Type {
        let start = self.current().span;
        match self.current().kind {
            TokenKind::Punct(Punct::Amp) => {
                self.bump();
                let lifetime = self.parse_optional_lifetime();
                let mutable = self.eat_keyword(Keyword::Mut);
                let inner = self.parse_base_type();
                let span = self.span_from(start, inner.span);
                self.node(
                    span,
                    TypeKind {
                        base: BaseType::Reference {
                            lifetime,
                            mutable,
                            inner: Box::new(inner),
                        },
                        tag_clause: None,
                    },
                )
            }
            TokenKind::Punct(Punct::Star) => {
                self.bump();
                let mutable = if self.eat_keyword(Keyword::Mut) {
                    true
                } else {
                    self.expect_keyword(Keyword::Const, "`const` or `mut`");
                    false
                };
                let inner = self.parse_base_type();
                let span = self.span_from(start, inner.span);
                self.node(
                    span,
                    TypeKind {
                        base: BaseType::Pointer {
                            mutable,
                            inner: Box::new(inner),
                        },
                        tag_clause: None,
                    },
                )
            }
            TokenKind::Punct(Punct::LBracket) => {
                self.bump();
                let element = self.parse_type();
                if self.eat_punct(Punct::Semi) {
                    let length = self.parse_expr();
                    let end = length.span;
                    self.expect_punct(Punct::RBracket, "`]`");
                    let span = self.span_from(start, end);
                    self.node(
                        span,
                        TypeKind {
                            base: BaseType::Array {
                                element: Box::new(element),
                                length: Box::new(length),
                            },
                            tag_clause: None,
                        },
                    )
                } else {
                    self.expect_punct(Punct::RBracket, "`]`");
                    let span = self.span_from(start, element.span);
                    self.node(
                        span,
                        TypeKind {
                            base: BaseType::Slice(Box::new(element)),
                            tag_clause: None,
                        },
                    )
                }
            }
            TokenKind::Punct(Punct::LParen) => self.parse_tuple_type(start),
            TokenKind::Keyword(Keyword::Fn) => {
                self.bump();
                let (params, close) = self.parse_function_type_params();
                let ret = if self.eat_punct(Punct::Arrow) {
                    Some(Box::new(self.parse_type()))
                } else {
                    None
                };
                let end = ret.as_ref().map_or(close, |ret| ret.span);
                let span = self.span_from(start, end);
                self.node(
                    span,
                    TypeKind {
                        base: BaseType::Function { params, ret },
                        tag_clause: None,
                    },
                )
            }
            TokenKind::Keyword(Keyword::Dyn) => {
                self.bump();
                let bounds = self.parse_bounds();
                let span = self.span_from(start, bounds.span);
                self.node(
                    span,
                    TypeKind {
                        base: BaseType::Dyn(bounds.kind.bounds),
                        tag_clause: None,
                    },
                )
            }
            TokenKind::Keyword(Keyword::Impl) => {
                self.bump();
                let bounds = self.parse_bounds();
                let span = self.span_from(start, bounds.span);
                self.node(
                    span,
                    TypeKind {
                        base: BaseType::ImplTrait(bounds.kind.bounds),
                        tag_clause: None,
                    },
                )
            }
            TokenKind::Punct(Punct::Bang) => {
                let token = self.bump();
                self.node(
                    token.span,
                    TypeKind {
                        base: BaseType::Never,
                        tag_clause: None,
                    },
                )
            }
            TokenKind::Underscore => {
                let token = self.bump();
                self.node(
                    token.span,
                    TypeKind {
                        base: BaseType::Infer,
                        tag_clause: None,
                    },
                )
            }
            _ if self.at_path_start() => {
                let path = self.parse_type_path();
                let span = path.span;
                self.node(
                    span,
                    TypeKind {
                        base: BaseType::Path(path),
                        tag_clause: None,
                    },
                )
            }
            _ => {
                self.expected_type();
                self.dummy_type()
            }
        }
    }

    fn parse_tuple_type(&mut self, start: Span) -> Type {
        self.bump();
        if self.at_punct(Punct::RParen) {
            let close = self.bump().span;
            return self.node(
                self.span_from(start, close),
                TypeKind {
                    base: BaseType::Tuple(Vec::new()),
                    tag_clause: None,
                },
            );
        }
        let first = self.parse_type();
        if !self.eat_punct(Punct::Comma) {
            let close = self.current().span;
            self.expect_punct(Punct::RParen, "`)`");
            return self.node(
                self.span_from(start, close),
                TypeKind {
                    base: BaseType::Paren(Box::new(first)),
                    tag_clause: None,
                },
            );
        }
        let mut items = vec![first];
        let mut end = self.current().span;
        while !self.at_punct(Punct::RParen) && !self.at_eof() {
            let item = self.parse_type();
            end = item.span;
            items.push(item);
            if !self.eat_punct(Punct::Comma) {
                break;
            }
        }
        if self.at_punct(Punct::RParen) {
            end = self.bump().span;
        } else {
            self.expected_token("`)`");
        }
        self.node(
            self.span_from(start, end),
            TypeKind {
                base: BaseType::Tuple(items),
                tag_clause: None,
            },
        )
    }

    /// Parses comma-separated types up to a closing `)`.
    pub(super) fn parse_type_list(&mut self) -> Vec<Type> {
        let mut params = Vec::new();
        while !self.at_punct(Punct::RParen) && !self.at_eof() {
            params.push(self.parse_type());
            if !self.eat_punct(Punct::Comma) {
                break;
            }
        }
        params
    }

    fn parse_function_type_params(&mut self) -> (Vec<Type>, Span) {
        if !self.expect_punct(Punct::LParen, "`(`") {
            return (Vec::new(), self.current().span);
        }
        let params = self.parse_type_list();
        let close = self.current().span;
        self.expect_punct(Punct::RParen, "`)`");
        (params, close)
    }

    /// Parses `Bounds` without a leading `:`.
    pub(super) fn parse_bounds(&mut self) -> Bounds {
        let start = self.current().span;
        let (bound, mut end) = self.parse_bound();
        let mut bounds = vec![bound];
        while self.eat_punct(Punct::Plus) {
            let (bound, bound_span) = self.parse_bound();
            end = bound_span;
            bounds.push(bound);
        }
        let span = self.span_from(start, end);
        self.node(span, BoundsKind { bounds })
    }

    fn parse_bound(&mut self) -> (Bound, Span) {
        if matches!(self.current().kind, TokenKind::Lifetime) {
            let lifetime = self.parse_lifetime();
            let span = lifetime.span;
            return (Bound::Lifetime(lifetime), span);
        }
        let questioned = self.eat_punct(Punct::Question);
        let path = self.parse_type_path();
        let span = path.span;
        (Bound::Trait { questioned, path }, span)
    }

    pub(super) fn parse_lifetime_bounds(&mut self) -> Vec<coralc_ast::node::Lifetime> {
        // Used by generic lifetime parameters, which allow an empty bound list.
        let mut bounds = Vec::new();
        if !self.eat_punct(Punct::Colon) {
            return bounds;
        }
        if !matches!(self.current().kind, TokenKind::Lifetime) {
            self.expected_token("lifetime");
            return bounds;
        }
        bounds.push(self.parse_lifetime());
        while self.eat_punct(Punct::Plus) {
            bounds.push(self.parse_lifetime());
        }
        bounds
    }

    fn parse_lifetime_bound_list(&mut self) -> Vec<coralc_ast::node::Lifetime> {
        let mut bounds = Vec::new();
        if !matches!(self.current().kind, TokenKind::Lifetime) {
            self.expected_token("lifetime");
            return bounds;
        }
        bounds.push(self.parse_lifetime());
        while self.eat_punct(Punct::Plus) {
            bounds.push(self.parse_lifetime());
        }
        bounds
    }

    pub(super) fn parse_generics(&mut self) -> Option<Generics> {
        if !self.at_punct(Punct::Lt) {
            return None;
        }
        let start = self.bump().span;
        let mut params = Vec::new();
        let mut end = start;
        while !self.at_generic_close() && !self.at_eof() {
            let param = self.parse_generic_param();
            end = param.span;
            params.push(param);
            if self.at_punct(Punct::Comma) {
                end = self.bump().span;
                continue;
            }
            break;
        }
        if params.is_empty() && self.at_generic_close() {
            self.expected_ident();
        }
        if let Some(close) = self.eat_gt() {
            end = close;
        } else {
            self.expected_token("`>`");
        }
        let span = self.span_from(start, end);
        Some(self.node(span, GenericsKind { params }))
    }

    fn parse_generic_param(&mut self) -> GenericParam {
        let start = self.current().span;
        let attrs = self.parse_outer_attributes();
        let start = attrs.first().map_or(start, |attribute| attribute.span);
        let (name_span, kind) = if matches!(self.current().kind, TokenKind::Lifetime) {
            let name = self.parse_lifetime();
            let span = name.span;
            let bounds = self.parse_lifetime_bounds();
            (
                span,
                GenericParamKind::Lifetime {
                    attrs,
                    name,
                    bounds,
                },
            )
        } else if self.at_keyword(Keyword::Const) {
            self.bump();
            let name = self.parse_ident();
            let span = name.span;
            self.expect_punct(Punct::Colon, "`:`");
            let ty = self.parse_type();
            (span, GenericParamKind::Const { attrs, name, ty })
        } else {
            let name = self.parse_ident();
            let span = name.span;
            let bounds = if self.eat_punct(Punct::Colon) {
                Some(self.parse_bounds())
            } else {
                None
            };
            (
                span,
                GenericParamKind::Type {
                    attrs,
                    name,
                    bounds,
                },
            )
        };
        let span = self.span_from(start, name_span);
        self.node(span, kind)
    }

    pub(super) fn parse_where_clause(&mut self) -> Option<WhereClause> {
        if !self.at_keyword(Keyword::Where) {
            return None;
        }
        let start = self.bump().span;
        let mut predicates = Vec::new();
        let mut end = start;
        while !self.at_where_terminator() && !self.at_eof() {
            let predicate = self.parse_where_predicate();
            end = predicate.span;
            predicates.push(predicate);
            if self.at_punct(Punct::Comma) {
                end = self.bump().span;
                continue;
            }
            break;
        }
        let span = self.span_from(start, end);
        Some(self.node(span, WhereClauseKind { predicates }))
    }

    pub(super) fn at_where_terminator(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::Punct(Punct::LBrace | Punct::Semi | Punct::Eq | Punct::RBrace)
        )
    }

    fn parse_where_predicate(&mut self) -> WherePredicate {
        let start = self.current().span;
        if matches!(self.current().kind, TokenKind::Lifetime) {
            let lifetime = self.parse_lifetime();
            self.expect_punct(Punct::Colon, "`:`");
            let bounds = self.parse_lifetime_bound_list();
            let end = bounds.last().map_or(lifetime.span, |bound| bound.span);
            let span = self.span_from(start, end);
            return self.node(span, WherePredicateKind::Lifetime { lifetime, bounds });
        }
        let ty = self.parse_type();
        self.expect_punct(Punct::Colon, "`:`");
        let bounds = self.parse_bounds();
        let span = self.span_from(start, bounds.span);
        self.node(span, WherePredicateKind::Type { ty, bounds })
    }
}
