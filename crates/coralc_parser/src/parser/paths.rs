//! Paths, path segments and generic arguments.

use coralc_ast::node::{Lifetime, LifetimeKind, Node};
use coralc_ast::path::{
    ConstArg, ConstArgKind, ExprPath, ExprPathKind, ExprSegmentKind, GenericArg, GenericArgKind,
    GenericArgs, GenericArgsKind, ParenthesizedArgs, SimplePath, SimplePathKind, TypePath,
    TypePathKind, TypeSegmentKind,
};
use coralc_lexer::token::{LiteralKind as LexicalLiteralKind, Punct, Token, TokenKind};
use coralc_span::Span;

use super::Parser;

impl Parser<'_> {
    pub(super) fn parse_lifetime(&mut self) -> Lifetime {
        let token = self.current();
        if matches!(token.kind, TokenKind::Lifetime) {
            self.bump();
            let text = self.text(token);
            let name = text.strip_prefix('\'').unwrap_or(text).to_owned();
            self.node(token.span, LifetimeKind { name })
        } else {
            self.expected_token("lifetime");
            self.node(
                token.span,
                LifetimeKind {
                    name: String::new(),
                },
            )
        }
    }

    pub(super) fn parse_optional_lifetime(&mut self) -> Option<Lifetime> {
        if matches!(self.current().kind, TokenKind::Lifetime) {
            Some(self.parse_lifetime())
        } else {
            None
        }
    }

    pub(super) fn parse_simple_path(&mut self) -> SimplePath {
        let start = self.current().span;
        let leading_colon = self.eat_punct(Punct::ColonColon);
        let mut segments = Vec::new();
        segments.push(self.parse_path_ident());
        while self.at_punct(Punct::ColonColon) && self.path_ident_ahead(1) {
            self.bump();
            segments.push(self.parse_path_ident());
        }
        let end = segments.last().map_or(start, |segment| segment.span);
        let span = self.span_from(start, end);
        self.node(
            span,
            SimplePathKind {
                leading_colon,
                segments,
            },
        )
    }

    pub(super) fn path_ident_ahead(&self, distance: usize) -> bool {
        matches!(
            self.peek(distance).kind,
            TokenKind::Ident
                | TokenKind::Keyword(coralc_lexer::token::Keyword::SelfValue)
                | TokenKind::Keyword(coralc_lexer::token::Keyword::SelfType)
                | TokenKind::Keyword(coralc_lexer::token::Keyword::Super)
                | TokenKind::Keyword(coralc_lexer::token::Keyword::Crate)
        )
    }

    pub(super) fn parse_type_path(&mut self) -> TypePath {
        let start = self.current().span;
        if self.at_punct(Punct::Lt) {
            return self.parse_qualified_type_path();
        }
        let leading_colon = self.eat_punct(Punct::ColonColon);
        let mut segments = Vec::new();
        segments.push(self.parse_type_segment());
        while self.at_punct(Punct::ColonColon) && self.path_ident_ahead(1) {
            self.bump();
            segments.push(self.parse_type_segment());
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

    fn parse_qualified_type_path(&mut self) -> TypePath {
        let start = self.bump().span;
        let ty = self.parse_type();
        let trait_path = if self.eat_keyword(coralc_lexer::token::Keyword::As) {
            Some(Box::new(self.parse_type_path()))
        } else {
            None
        };
        self.eat_gt();
        self.expect_punct(Punct::ColonColon, "`::`");
        let mut segments = Vec::new();
        segments.push(self.parse_type_segment());
        while self.at_punct(Punct::ColonColon) && self.path_ident_ahead(1) {
            self.bump();
            segments.push(self.parse_type_segment());
        }
        let end = segments.last().map_or(start, |segment| segment.span);
        let span = self.span_from(start, end);
        self.node(
            span,
            TypePathKind::Qualified {
                ty: Box::new(ty),
                trait_path,
                segments,
            },
        )
    }

    fn parse_type_segment(&mut self) -> Node<TypeSegmentKind> {
        let ident = self.parse_path_ident();
        let args = if self.at_punct(Punct::Lt) {
            Some(self.parse_generic_args())
        } else {
            None
        };
        let parenthesized = if args.is_none() && self.at_punct(Punct::LParen) {
            Some(self.parse_parenthesized_args())
        } else {
            None
        };
        let end = if let Some(arguments) = &args {
            arguments.span
        } else if let Some(arguments) = &parenthesized {
            arguments.2
        } else {
            ident.span
        };
        let span = self.span_from(ident.span, end);
        self.node(
            span,
            TypeSegmentKind {
                ident,
                args,
                parenthesized: parenthesized
                    .map(|(params, ret, _)| ParenthesizedArgs { params, ret }),
            },
        )
    }

    fn parse_parenthesized_args(
        &mut self,
    ) -> (
        Vec<coralc_ast::types::Type>,
        Option<coralc_ast::types::Type>,
        Span,
    ) {
        self.expect_punct(Punct::LParen, "`(`");
        let mut params = Vec::new();
        while !self.at_punct(Punct::RParen) && !self.at_eof() {
            params.push(self.parse_type());
            if !self.eat_punct(Punct::Comma) {
                break;
            }
        }
        let mut end = self.current().span;
        self.expect_punct(Punct::RParen, "`)`");
        let ret = if self.eat_punct(Punct::Arrow) {
            let ty = self.parse_type();
            end = ty.span;
            Some(ty)
        } else {
            None
        };
        (params, ret, end)
    }

    pub(super) fn parse_expr_path(&mut self) -> ExprPath {
        let start = self.current().span;
        if self.at_punct(Punct::Lt) {
            return self.parse_qualified_expr_path();
        }
        let leading_colon = self.eat_punct(Punct::ColonColon);
        let mut segments = Vec::new();
        segments.push(self.parse_expr_segment());
        while self.at_punct(Punct::ColonColon) && self.path_ident_ahead(1) {
            self.bump();
            segments.push(self.parse_expr_segment());
        }
        let end = segments.last().map_or(start, |segment| segment.span);
        let span = self.span_from(start, end);
        self.node(
            span,
            ExprPathKind::Plain {
                leading_colon,
                segments,
            },
        )
    }

    fn parse_qualified_expr_path(&mut self) -> ExprPath {
        let start = self.bump().span;
        let ty = self.parse_type();
        let trait_path = if self.eat_keyword(coralc_lexer::token::Keyword::As) {
            Some(Box::new(self.parse_type_path()))
        } else {
            None
        };
        self.eat_gt();
        self.expect_punct(Punct::ColonColon, "`::`");
        let mut segments = Vec::new();
        segments.push(self.parse_expr_segment());
        while self.at_punct(Punct::ColonColon) && self.path_ident_ahead(1) {
            self.bump();
            segments.push(self.parse_expr_segment());
        }
        let end = segments.last().map_or(start, |segment| segment.span);
        let span = self.span_from(start, end);
        self.node(
            span,
            ExprPathKind::Qualified {
                ty: Box::new(ty),
                trait_path,
                segments,
            },
        )
    }

    fn parse_expr_segment(&mut self) -> Node<ExprSegmentKind> {
        let ident = self.parse_path_ident();
        let generics = if self.at_punct(Punct::ColonColon) && self.peek_punct(1, Punct::Lt) {
            self.bump();
            Some(self.parse_generic_args())
        } else {
            None
        };
        let end = generics
            .as_ref()
            .map_or(ident.span, |arguments| arguments.span);
        let span = self.span_from(ident.span, end);
        self.node(span, ExprSegmentKind { ident, generics })
    }

    pub(super) fn parse_generic_args(&mut self) -> GenericArgs {
        let start = self.current().span;
        if !self.eat_punct(Punct::Lt) {
            self.expected_token("`<`");
        }
        let mut args = Vec::new();
        let mut end = start;
        while !self.at_generic_close() && !self.at_eof() {
            let arg = self.parse_generic_arg();
            end = arg.span;
            args.push(arg);
            if self.at_punct(Punct::Comma) {
                end = self.bump().span;
                continue;
            }
            break;
        }
        if args.is_empty() && self.at_generic_close() {
            self.expected_type();
        }
        if let Some(close) = self.eat_gt() {
            end = close;
        } else {
            self.expected_token("`>`");
        }
        let span = self.span_from(start, end);
        self.node(span, GenericArgsKind { args })
    }

    pub(super) fn at_generic_close(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::Punct(Punct::Gt | Punct::Shr | Punct::Ge | Punct::ShrEq)
        )
    }

    pub(super) fn eat_gt(&mut self) -> Option<Span> {
        let token = self.current();
        let start = token.span.start;
        let first_span = Span::new(
            self.file.id(),
            start,
            start.saturating_add(1).min(token.span.end),
        );
        let remainder = match token.kind {
            TokenKind::Punct(Punct::Gt) => {
                self.bump();
                return Some(token.span);
            }
            TokenKind::Punct(Punct::Shr) => Punct::Gt,
            TokenKind::Punct(Punct::Ge) => Punct::Eq,
            TokenKind::Punct(Punct::ShrEq) => Punct::Ge,
            _ => return None,
        };
        let remainder_span = Span::new(self.file.id(), start.saturating_add(1), token.span.end);
        let remainder_token = Token::new(TokenKind::Punct(remainder), remainder_span);
        if self.pending.is_some() {
            self.pending = Some(remainder_token);
        } else {
            self.pending = Some(remainder_token);
            self.position = self.position.saturating_add(1);
        }
        Some(first_span)
    }

    fn parse_generic_arg(&mut self) -> GenericArg {
        let start = self.current().span;
        if matches!(self.current().kind, TokenKind::Lifetime) {
            let lifetime = self.parse_lifetime();
            let span = lifetime.span;
            return self.node(span, GenericArgKind::Lifetime(lifetime));
        }
        if self.at_ident() && self.peek_punct(1, Punct::Eq) {
            let name = self.parse_ident();
            self.bump();
            let ty = self.parse_type();
            let span = self.span_from(start, ty.span);
            return self.node(span, GenericArgKind::Assoc { name, ty });
        }
        if self.at_punct(Punct::LBrace) {
            let open = self.bump().span;
            let expr = self.parse_expr();
            let end = self.current().span;
            self.expect_punct(Punct::RBrace, "`}`");
            let span = self.span_from(open, end);
            let value = self.node(span, ConstArgKind::Block(Box::new(expr)));
            let arg = self.node(span, GenericArgKind::Const(value));
            return arg;
        }
        if let Some(literal) = self.parse_literal() {
            let span = literal.span;
            let value = self.node(span, ConstArgKind::Literal(literal));
            return self.node(span, GenericArgKind::Const(value));
        }
        if self.at_punct(Punct::LBracket) && self.bracket_is_shape() {
            let shape = self.parse_shape_literal();
            let span = shape.span;
            return self.node(span, GenericArgKind::Const(shape));
        }
        let ty = self.parse_type();
        let span = ty.span;
        self.node(span, GenericArgKind::Type(ty))
    }

    /// Decides whether a bracket generic argument is a shape literal.
    ///
    /// The grammar is ambiguous for single-element brackets such as `[N]`
    /// (shape constant or slice type). Following the ordered grammar, a
    /// bracket that can be a type is parsed as a type; only brackets that
    /// cannot be types become shape literals.
    fn bracket_is_shape(&self) -> bool {
        let open_index = self.position;
        let mut depth = 0_u32;
        let mut angle = 0_i32;
        let mut index = open_index;
        let mut empty = true;
        while index < self.tokens.len() {
            let token = self.raw_token(index);
            if token.is_eof() {
                break;
            }
            if index > open_index {
                if depth == 0 && angle == 0 && matches!(token.kind, TokenKind::Punct(Punct::LBrace))
                {
                    return true;
                }
                match token.kind {
                    TokenKind::Punct(Punct::LBracket | Punct::LParen | Punct::LBrace) => {
                        depth = depth.saturating_add(1);
                    }
                    TokenKind::Punct(Punct::RBracket | Punct::RParen | Punct::RBrace) => {
                        if depth == 0 {
                            break;
                        }
                        depth = depth.saturating_sub(1);
                    }
                    TokenKind::Punct(Punct::Lt) => angle = angle.saturating_add(1),
                    TokenKind::Punct(Punct::Gt) => {
                        angle = angle.saturating_sub(1).max(0);
                    }
                    TokenKind::Punct(Punct::Shr) => {
                        angle = (angle - 2).max(0);
                    }
                    TokenKind::Punct(Punct::Ge) => {
                        angle = (angle - 1).max(0);
                    }
                    TokenKind::Punct(Punct::ShrEq) => {
                        angle = (angle - 2).max(0);
                    }
                    _ => {}
                }
                if depth == 0 && angle == 0 {
                    if matches!(token.kind, TokenKind::Punct(Punct::Semi | Punct::Comma)) {
                        return matches!(token.kind, TokenKind::Punct(Punct::Comma));
                    }
                    empty = false;
                    if matches!(
                        token.kind,
                        TokenKind::Literal(_)
                            | TokenKind::Keyword(
                                coralc_lexer::token::Keyword::True
                                    | coralc_lexer::token::Keyword::False
                            )
                            | TokenKind::Punct(Punct::LBrace)
                    ) {
                        return true;
                    }
                }
            }
            index = index.saturating_add(1);
        }
        empty
    }

    fn parse_shape_literal(&mut self) -> ConstArg {
        let start = self.current().span;
        self.expect_punct(Punct::LBracket, "`[`");
        let mut items = Vec::new();
        while !self.at_punct(Punct::RBracket) && !self.at_eof() {
            items.push(self.parse_const_arg());
            if self.eat_punct(Punct::Comma) {
                continue;
            }
            break;
        }
        let end = self.current().span;
        self.expect_punct(Punct::RBracket, "`]`");
        let span = self.span_from(start, end);
        self.node(span, ConstArgKind::Shape(items))
    }

    fn parse_const_arg(&mut self) -> ConstArg {
        let start = self.current().span;
        if self.at_punct(Punct::LBracket) {
            return self.parse_shape_literal();
        }
        if self.at_punct(Punct::LBrace) {
            let open = self.bump().span;
            let expr = self.parse_expr();
            let end = self.current().span;
            self.expect_punct(Punct::RBrace, "`}`");
            let span = self.span_from(open, end);
            return self.node(span, ConstArgKind::Block(Box::new(expr)));
        }
        if let Some(literal) = self.parse_literal() {
            let span = literal.span;
            return self.node(span, ConstArgKind::Literal(literal));
        }
        if self.at_path_start() {
            let path = self.parse_expr_path();
            let span = path.span;
            return self.node(span, ConstArgKind::Path(path));
        }
        self.expected_token("constant argument");
        let span = self.current().span;
        let literal = self.node(
            start,
            coralc_ast::node::LiteralKind {
                lexical: None,
                text: String::new(),
            },
        );
        self.node(span, ConstArgKind::Literal(literal))
    }

    pub(super) fn parse_literal(&mut self) -> Option<Node<coralc_ast::node::LiteralKind>> {
        let token = self.current();
        let lexical = match token.kind {
            TokenKind::Literal(kind) => Some((kind, self.text(token).to_owned())),
            TokenKind::Keyword(coralc_lexer::token::Keyword::True) => {
                Some((LexicalLiteralKind::String, "true".to_owned()))
            }
            TokenKind::Keyword(coralc_lexer::token::Keyword::False) => {
                Some((LexicalLiteralKind::String, "false".to_owned()))
            }
            _ => None,
        };
        let (kind, text) = lexical?;
        self.bump();
        let lexical = if matches!(
            token.kind,
            TokenKind::Keyword(coralc_lexer::token::Keyword::True)
                | TokenKind::Keyword(coralc_lexer::token::Keyword::False)
        ) {
            None
        } else {
            Some(kind)
        };
        Some(self.node(token.span, coralc_ast::node::LiteralKind { lexical, text }))
    }
}
