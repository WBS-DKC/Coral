//! Expressions with the precedence levels of grammar section 6.

use coralc_ast::expressions::{
    AssignOpKind, BinaryOpKind, ClosureBody, ClosureParamKind, ElseBranchKind, Expr, ExprKind,
    MacroName, MatchArmKind, StructExprFieldKind, StructExprFieldValue, UnaryOpKind,
};
use coralc_ast::path::ExprPath;
use coralc_diag::messages;
use coralc_lexer::token::{Keyword, LiteralKind as LexicalLiteralKind, Punct, TokenKind};
use coralc_span::Span;

use super::Parser;

impl Parser<'_> {
    pub(super) fn parse_expr(&mut self) -> Expr {
        if !self.enter_depth() {
            return self.dummy_expr();
        }
        let expr = self.parse_assignment();
        self.leave_depth();
        expr
    }

    fn parse_assignment(&mut self) -> Expr {
        if !self.enter_depth() {
            return self.dummy_expr();
        }
        let left = self.parse_range();
        let expr = if let Some((op_kind, op_span)) = self.at_assign_op() {
            self.bump();
            if op_kind == AssignOpKind::Assign && self.at_punct(Punct::LArrow) {
                let span = self.current().span;
                self.emit_error(messages::PARSE_ASSIGNMENT_MOVE_PREFIX, span);
                self.bump();
            }
            let right = self.parse_assignment();
            let end = right.span;
            let op = self.node(op_span, op_kind);
            self.node(
                self.span_from(left.span, end),
                ExprKind::Assign {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
            )
        } else {
            left
        };
        self.leave_depth();
        expr
    }

    fn at_assign_op(&self) -> Option<(AssignOpKind, Span)> {
        let token = self.current();
        let kind = match token.kind {
            TokenKind::Punct(Punct::Eq) => AssignOpKind::Assign,
            TokenKind::Punct(Punct::LArrow) => AssignOpKind::Move,
            TokenKind::Punct(Punct::PlusEq) => AssignOpKind::Add,
            TokenKind::Punct(Punct::MinusEq) => AssignOpKind::Sub,
            TokenKind::Punct(Punct::StarEq) => AssignOpKind::Mul,
            TokenKind::Punct(Punct::SlashEq) => AssignOpKind::Div,
            TokenKind::Punct(Punct::PercentEq) => AssignOpKind::Rem,
            TokenKind::Punct(Punct::StarStarEq) => AssignOpKind::Pow,
            TokenKind::Punct(Punct::AtEq) => AssignOpKind::MatMul,
            TokenKind::Punct(Punct::AmpEq) => AssignOpKind::BitAnd,
            TokenKind::Punct(Punct::PipeEq) => AssignOpKind::BitOr,
            TokenKind::Punct(Punct::CaretEq) => AssignOpKind::BitXor,
            TokenKind::Punct(Punct::ShlEq) => AssignOpKind::Shl,
            TokenKind::Punct(Punct::ShrEq) => AssignOpKind::Shr,
            _ => return None,
        };
        Some((kind, token.span))
    }

    fn parse_range(&mut self) -> Expr {
        if self.at_punct(Punct::DotDot) || self.at_punct(Punct::DotDotEq) {
            return self.parse_leading_range();
        }
        let start = self.parse_or();
        if !(self.at_punct(Punct::DotDot) || self.at_punct(Punct::DotDotEq)) {
            return start;
        }
        self.parse_trailing_range(start)
    }

    fn parse_leading_range(&mut self) -> Expr {
        let start_span = self.current().span;
        let inclusive = self.at_punct(Punct::DotDotEq);
        self.bump();
        let mut end = None;
        if inclusive {
            self.emit_error(messages::PARSE_RANGE_MISSING_START, start_span);
            let value = if self.at_expr_start() {
                self.parse_or()
            } else {
                self.expected_expression();
                self.dummy_expr()
            };
            end = Some(Box::new(value));
        } else if self.at_expr_start() {
            end = Some(Box::new(self.parse_or()));
        }
        let end_span = end.as_ref().map_or(start_span, |value| value.span);
        let mut range = self.node(
            self.span_from(start_span, end_span),
            ExprKind::Range {
                start: None,
                end,
                inclusive,
            },
        );
        let mut links: u32 = 0;
        while self.at_punct(Punct::DotDot) || self.at_punct(Punct::DotDotEq) {
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            range = self.parse_chained_range(range);
        }
        self.release_chain(links);
        range
    }

    fn parse_trailing_range(&mut self, start: Expr) -> Expr {
        let inclusive = self.at_punct(Punct::DotDotEq);
        self.bump();
        let mut end = None;
        if self.at_expr_start() {
            end = Some(Box::new(self.parse_or()));
        } else if inclusive {
            self.expected_expression();
        }
        let end_span = end.as_ref().map_or(start.span, |value| value.span);
        let mut range = self.node(
            self.span_from(start.span, end_span),
            ExprKind::Range {
                start: Some(Box::new(start)),
                end,
                inclusive,
            },
        );
        let mut links: u32 = 0;
        while self.at_punct(Punct::DotDot) || self.at_punct(Punct::DotDotEq) {
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            range = self.parse_chained_range(range);
        }
        self.release_chain(links);
        range
    }

    fn parse_chained_range(&mut self, start: Expr) -> Expr {
        let op_span = self.current().span;
        self.emit_error(messages::PARSE_CHAINED_RANGE, op_span);
        let inclusive = self.at_punct(Punct::DotDotEq);
        self.bump();
        let end = if self.at_expr_start() {
            Some(Box::new(self.parse_or()))
        } else {
            None
        };
        let end_span = end.as_ref().map_or(op_span, |value| value.span);
        self.node(
            self.span_from(start.span, end_span),
            ExprKind::Range {
                start: Some(Box::new(start)),
                end,
                inclusive,
            },
        )
    }

    fn parse_or(&mut self) -> Expr {
        let mut left = self.parse_and();
        let mut links: u32 = 0;
        while let TokenKind::Punct(Punct::OrOr) = self.current().kind {
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            let op_span = self.bump().span;
            let right = self.parse_and();
            left = self.make_binary(BinaryOpKind::Or, op_span, left, right);
        }
        self.release_chain(links);
        left
    }

    fn parse_and(&mut self) -> Expr {
        let mut left = self.parse_compare();
        let mut links: u32 = 0;
        while let TokenKind::Punct(Punct::AndAnd) = self.current().kind {
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            let op_span = self.bump().span;
            let right = self.parse_compare();
            left = self.make_binary(BinaryOpKind::And, op_span, left, right);
        }
        self.release_chain(links);
        left
    }

    fn parse_compare(&mut self) -> Expr {
        let left = self.parse_bitor();
        let Some(kind) = self.compare_op() else {
            return left;
        };
        let op_span = self.bump().span;
        let right = self.parse_bitor();
        let mut expr = self.make_binary(kind, op_span, left, right);
        let mut links: u32 = 1;
        while let Some(kind) = self.compare_op() {
            let op_span = self.current().span;
            if !self.chain_link(&mut links, op_span) {
                break;
            }
            self.emit_error(messages::PARSE_CHAINED_COMPARISON, op_span);
            self.bump();
            let right = self.parse_bitor();
            expr = self.make_binary(kind, op_span, expr, right);
        }
        self.release_chain(links);
        expr
    }

    fn compare_op(&self) -> Option<BinaryOpKind> {
        match self.current().kind {
            TokenKind::Punct(Punct::EqEq) => Some(BinaryOpKind::Eq),
            TokenKind::Punct(Punct::Ne) => Some(BinaryOpKind::Ne),
            TokenKind::Punct(Punct::Lt) => Some(BinaryOpKind::Lt),
            TokenKind::Punct(Punct::Le) => Some(BinaryOpKind::Le),
            TokenKind::Punct(Punct::Gt) => Some(BinaryOpKind::Gt),
            TokenKind::Punct(Punct::Ge) => Some(BinaryOpKind::Ge),
            _ => None,
        }
    }

    fn parse_bitor(&mut self) -> Expr {
        let mut left = self.parse_bitxor();
        let mut links: u32 = 0;
        while let TokenKind::Punct(Punct::Pipe) = self.current().kind {
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            let op_span = self.bump().span;
            let right = self.parse_bitxor();
            left = self.make_binary(BinaryOpKind::BitOr, op_span, left, right);
        }
        self.release_chain(links);
        left
    }

    fn parse_bitxor(&mut self) -> Expr {
        let mut left = self.parse_bitand();
        let mut links: u32 = 0;
        while let TokenKind::Punct(Punct::Caret) = self.current().kind {
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            let op_span = self.bump().span;
            let right = self.parse_bitand();
            left = self.make_binary(BinaryOpKind::BitXor, op_span, left, right);
        }
        self.release_chain(links);
        left
    }

    fn parse_bitand(&mut self) -> Expr {
        let mut left = self.parse_shift();
        let mut links: u32 = 0;
        while let TokenKind::Punct(Punct::Amp) = self.current().kind {
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            let op_span = self.bump().span;
            let right = self.parse_shift();
            left = self.make_binary(BinaryOpKind::BitAnd, op_span, left, right);
        }
        self.release_chain(links);
        left
    }

    fn parse_shift(&mut self) -> Expr {
        let mut left = self.parse_add();
        let mut links: u32 = 0;
        loop {
            let kind = match self.current().kind {
                TokenKind::Punct(Punct::Shl) => BinaryOpKind::Shl,
                TokenKind::Punct(Punct::Shr) => BinaryOpKind::Shr,
                _ => break,
            };
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            let op_span = self.bump().span;
            let right = self.parse_add();
            left = self.make_binary(kind, op_span, left, right);
        }
        self.release_chain(links);
        left
    }

    fn parse_add(&mut self) -> Expr {
        let mut left = self.parse_mul();
        let mut links: u32 = 0;
        loop {
            let kind = match self.current().kind {
                TokenKind::Punct(Punct::Plus) => BinaryOpKind::Add,
                TokenKind::Punct(Punct::Minus) => BinaryOpKind::Sub,
                _ => break,
            };
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            let op_span = self.bump().span;
            let right = self.parse_mul();
            left = self.make_binary(kind, op_span, left, right);
        }
        self.release_chain(links);
        left
    }

    fn parse_mul(&mut self) -> Expr {
        let mut left = self.parse_cast();
        let mut links: u32 = 0;
        loop {
            let kind = match self.current().kind {
                TokenKind::Punct(Punct::Star) => BinaryOpKind::Mul,
                TokenKind::Punct(Punct::Slash) => BinaryOpKind::Div,
                TokenKind::Punct(Punct::Percent) => BinaryOpKind::Rem,
                TokenKind::Punct(Punct::At) => BinaryOpKind::MatMul,
                _ => break,
            };
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            let op_span = self.bump().span;
            let right = self.parse_cast();
            left = self.make_binary(kind, op_span, left, right);
        }
        self.release_chain(links);
        left
    }

    fn parse_cast(&mut self) -> Expr {
        let mut expr = self.parse_unary();
        let mut links: u32 = 0;
        while let TokenKind::Keyword(Keyword::As) = self.current().kind {
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            self.bump();
            let ty = self.parse_type();
            let span = self.span_from(expr.span, ty.span);
            expr = self.node(
                span,
                ExprKind::Cast {
                    expr: Box::new(expr),
                    ty,
                },
            );
        }
        self.release_chain(links);
        expr
    }

    fn parse_unary(&mut self) -> Expr {
        if !self.enter_depth() {
            return self.dummy_expr();
        }
        let start = self.current().span;
        let expr = match self.current().kind {
            TokenKind::Punct(Punct::Minus) => {
                self.bump();
                let operand = self.parse_unary();
                self.unary(start, UnaryOpKind::Neg, operand)
            }
            TokenKind::Punct(Punct::Bang) => {
                self.bump();
                let operand = self.parse_unary();
                self.unary(start, UnaryOpKind::Not, operand)
            }
            TokenKind::Punct(Punct::Star) => {
                self.bump();
                let operand = self.parse_unary();
                self.unary(start, UnaryOpKind::Deref, operand)
            }
            TokenKind::Punct(Punct::Amp) => {
                self.bump();
                let mutable = self.eat_keyword(Keyword::Mut);
                let operand = self.parse_unary();
                self.unary(start, UnaryOpKind::Ref { mutable }, operand)
            }
            TokenKind::Punct(Punct::LArrow) => {
                self.bump();
                let operand = self.parse_unary();
                self.unary(start, UnaryOpKind::Move, operand)
            }
            _ => self.parse_power(),
        };
        self.leave_depth();
        expr
    }

    fn unary(&mut self, start: Span, kind: UnaryOpKind, operand: Expr) -> Expr {
        let op = self.node(start, kind);
        let span = self.span_from(start, operand.span);
        self.node(
            span,
            ExprKind::Unary {
                op,
                operand: Box::new(operand),
            },
        )
    }

    fn parse_power(&mut self) -> Expr {
        let base = self.parse_postfix();
        if !self.at_punct(Punct::StarStar) {
            return base;
        }
        let op_span = self.bump().span;
        let exponent = self.parse_unary();
        self.make_binary(BinaryOpKind::Pow, op_span, base, exponent)
    }

    fn make_binary(&mut self, kind: BinaryOpKind, op_span: Span, left: Expr, right: Expr) -> Expr {
        let op = self.node(op_span, kind);
        let span = self.span_from(left.span, right.span);
        self.node(
            span,
            ExprKind::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            },
        )
    }

    fn parse_postfix(&mut self) -> Expr {
        let mut expr = self.parse_primary();
        let mut links: u32 = 0;
        loop {
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            match self.current().kind {
                TokenKind::Punct(Punct::Dot) => {
                    self.bump();
                    expr = self.parse_dot_suffix(expr);
                }
                TokenKind::Punct(Punct::LParen) => {
                    let args = self.parse_arguments();
                    let end = self.previous_span();
                    let span = self.span_from(expr.span, end);
                    expr = self.node(
                        span,
                        ExprKind::Call {
                            callee: Box::new(expr),
                            args,
                        },
                    );
                }
                TokenKind::Punct(Punct::LBracket) => {
                    self.bump();
                    let index = self.parse_expr();
                    let close = self.current().span;
                    self.expect_punct(Punct::RBracket, "`]`");
                    let span = self.span_from(expr.span, close);
                    expr = self.node(
                        span,
                        ExprKind::Index {
                            base: Box::new(expr),
                            index: Box::new(index),
                        },
                    );
                }
                TokenKind::Punct(Punct::Question) => {
                    let question = self.bump().span;
                    let span = self.span_from(expr.span, question);
                    expr = self.node(
                        span,
                        ExprKind::Propagate {
                            base: Box::new(expr),
                        },
                    );
                }
                TokenKind::Punct(Punct::Hash) => {
                    self.bump();
                    let tag = self.parse_tag_not();
                    let span = self.span_from(expr.span, tag.span);
                    expr = self.node(
                        span,
                        ExprKind::TagCheck {
                            expr: Box::new(expr),
                            tag,
                        },
                    );
                }
                _ => break,
            }
        }
        self.release_chain(links);
        expr
    }

    fn parse_dot_suffix(&mut self, base: Expr) -> Expr {
        if self.at_keyword(Keyword::Await) {
            let await_span = self.bump().span;
            let span = self.span_from(base.span, await_span);
            return self.node(
                span,
                ExprKind::Await {
                    base: Box::new(base),
                },
            );
        }
        if matches!(
            self.current().kind,
            TokenKind::Literal(LexicalLiteralKind::Int { .. })
        ) && let Some(index) = self.parse_literal()
        {
            let span = self.span_from(base.span, index.span);
            return self.node(
                span,
                ExprKind::TupleField {
                    base: Box::new(base),
                    index,
                },
            );
        }
        let method = self.parse_ident();
        let mut generics = None;
        if self.at_punct(Punct::ColonColon) && self.peek_punct(1, Punct::Lt) {
            self.bump();
            generics = Some(self.parse_generic_args());
        }
        if generics.is_some() && !self.at_punct(Punct::LParen) {
            self.expected_token("`(`");
            let span = self.span_from(base.span, method.span);
            return self.node(
                span,
                ExprKind::MethodCall {
                    receiver: Box::new(base),
                    method,
                    generics,
                    args: Vec::new(),
                },
            );
        }
        if self.at_punct(Punct::LParen) {
            let args = self.parse_arguments();
            let end = self.previous_span();
            let span = self.span_from(base.span, end);
            return self.node(
                span,
                ExprKind::MethodCall {
                    receiver: Box::new(base),
                    method,
                    generics,
                    args,
                },
            );
        }
        let span = self.span_from(base.span, method.span);
        self.node(
            span,
            ExprKind::Field {
                base: Box::new(base),
                field: method,
            },
        )
    }

    pub(super) fn previous_span(&self) -> Span {
        if let Some(pending) = self.pending {
            return pending.span;
        }
        let index = self.position.saturating_sub(1);
        self.raw_token(index).span
    }

    fn parse_arguments(&mut self) -> Vec<Expr> {
        let mut args = Vec::new();
        self.bump();
        while !self.at_punct(Punct::RParen) && !self.at_eof() {
            args.push(self.parse_expr());
            if self.eat_punct(Punct::Comma) {
                continue;
            }
            break;
        }
        self.expect_punct(Punct::RParen, "`)`");
        args
    }

    fn parse_primary(&mut self) -> Expr {
        let start = self.current().span;
        match self.current().kind {
            TokenKind::Literal(_) | TokenKind::Keyword(Keyword::True | Keyword::False) => {
                if let Some(literal) = self.parse_literal() {
                    let span = literal.span;
                    self.node(span, ExprKind::Literal(literal))
                } else {
                    self.dummy_expr()
                }
            }
            TokenKind::Punct(Punct::LParen) => self.parse_paren_or_tuple(start),
            TokenKind::Punct(Punct::LBracket) => self.parse_array(start),
            TokenKind::Punct(Punct::LBrace) => {
                let block = self.parse_block();
                let span = block.span;
                self.node(span, ExprKind::Block(block))
            }
            TokenKind::Punct(Punct::Pipe) | TokenKind::Punct(Punct::OrOr) => {
                self.parse_closure(start, false)
            }
            TokenKind::Keyword(Keyword::Move) => {
                self.bump();
                self.parse_closure(start, true)
            }
            TokenKind::Keyword(Keyword::If) => self.parse_if(),
            TokenKind::Keyword(Keyword::Match) => self.parse_match(),
            TokenKind::Keyword(Keyword::Loop) => self.parse_loop(None, start),
            TokenKind::Keyword(Keyword::While) => self.parse_while(None, start),
            TokenKind::Keyword(Keyword::For) => self.parse_for(None, start),
            TokenKind::Keyword(Keyword::Unsafe) => {
                self.bump();
                let block = self.parse_block();
                let span = block.span;
                self.node(self.span_from(start, span), ExprKind::Unsafe(block))
            }
            TokenKind::Keyword(Keyword::Return) => {
                self.bump();
                let value = if self.at_expr_start() {
                    Some(Box::new(self.parse_expr()))
                } else {
                    None
                };
                let end = value.as_ref().map_or(start, |value| value.span);
                self.node(self.span_from(start, end), ExprKind::Return(value))
            }
            TokenKind::Keyword(Keyword::Break) => {
                self.bump();
                let label = self.parse_optional_lifetime();
                let value = if self.at_expr_start() {
                    Some(Box::new(self.parse_expr()))
                } else {
                    None
                };
                let end = value.as_ref().map_or_else(
                    || label.as_ref().map_or(start, |label| label.span),
                    |value| value.span,
                );
                self.node(self.span_from(start, end), ExprKind::Break { label, value })
            }
            TokenKind::Keyword(Keyword::Continue) => {
                self.bump();
                let label = self.parse_optional_lifetime();
                let end = label.as_ref().map_or(start, |label| label.span);
                self.node(self.span_from(start, end), ExprKind::Continue { label })
            }
            TokenKind::Keyword(Keyword::Launch) => self.parse_launch(start),
            TokenKind::Keyword(Keyword::Assert) => self.parse_assert_macro(start),
            TokenKind::Lifetime => self.parse_labeled_loop(start),
            _ if self.at_contextual("try") && self.peek_punct(1, Punct::LBrace) => {
                self.bump();
                let block = self.parse_block();
                let span = block.span;
                self.node(self.span_from(start, span), ExprKind::TryBlock(block))
            }
            _ if self.at_path_start() => self.parse_path_expression(start),
            _ => {
                self.expected_expression();
                self.dummy_expr()
            }
        }
    }

    fn parse_path_expression(&mut self, start: Span) -> Expr {
        let path = self.parse_expr_path();
        if self.at_punct(Punct::Bang) && self.peek_is_open_delimiter(1) {
            self.bump();
            if let Some(tree) = self.parse_delimited_tree() {
                let end = tree.span();
                let span = self.span_from(start, end);
                return self.node(
                    span,
                    ExprKind::MacroCall {
                        name: MacroName::Path(path),
                        tree,
                    },
                );
            }
        }
        if self.allow_struct && self.at_punct(Punct::LBrace) {
            return self.parse_struct_expression(start, path);
        }
        let span = path.span;
        self.node(span, ExprKind::Path(path))
    }

    fn parse_assert_macro(&mut self, start: Span) -> Expr {
        let assert_token = self.current();
        let bang = self.peek(1);
        if bang.kind == TokenKind::Punct(Punct::Bang)
            && assert_token.span.end == bang.span.start
            && self.peek_is_open_delimiter(2)
        {
            self.bump();
            self.bump();
            if let Some(tree) = self.parse_delimited_tree() {
                let end = tree.span();
                let span = self.span_from(start, end);
                return self.node(
                    span,
                    ExprKind::MacroCall {
                        name: MacroName::Assert,
                        tree,
                    },
                );
            }
        }
        self.expected_expression();
        self.dummy_expr()
    }

    fn parse_struct_expression(&mut self, start: Span, path: ExprPath) -> Expr {
        self.bump();
        let mut fields = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            let field_start = self.current().span;
            let attrs = self.parse_outer_attributes();
            let field_start = attrs
                .first()
                .map_or(field_start, |attribute| attribute.span);
            if self.at_punct(Punct::DotDot) {
                let span = self.bump().span;
                self.emit_error(messages::PARSE_STRUCT_UPDATE_UNSUPPORTED, span);
                let _ = self.parse_expr();
            } else {
                let name = self.parse_ident();
                let (field, span) = if self.eat_punct(Punct::Colon) {
                    let value = self.parse_expr();
                    let end = value.span;
                    (
                        StructExprFieldValue::Explicit {
                            name,
                            value: Box::new(value),
                        },
                        self.span_from(field_start, end),
                    )
                } else {
                    let span = name.span;
                    (StructExprFieldValue::Shorthand(name), span)
                };
                fields.push(self.node(span, StructExprFieldKind { attrs, field }));
            }
            if !self.eat_punct(Punct::Comma) {
                break;
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        let span = self.span_from(start, close);
        self.node(span, ExprKind::Struct { path, fields })
    }

    fn parse_paren_or_tuple(&mut self, start: Span) -> Expr {
        self.bump();
        if self.at_punct(Punct::RParen) {
            let close = self.bump().span;
            return self.node(
                self.span_from(start, close),
                ExprKind::Tuple {
                    items: Vec::new(),
                    trailing_comma: false,
                },
            );
        }
        let first = self.parse_expr();
        if !self.eat_punct(Punct::Comma) {
            let close = self.current().span;
            self.expect_punct(Punct::RParen, "`)`");
            return self.node(
                self.span_from(start, close),
                ExprKind::Paren(Box::new(first)),
            );
        }
        let mut items = vec![first];
        let trailing_comma = self.parse_expr_list_rest(&mut items, Punct::RParen);
        let close = self.current().span;
        self.expect_punct(Punct::RParen, "`)`");
        self.node(
            self.span_from(start, close),
            ExprKind::Tuple {
                items,
                trailing_comma,
            },
        )
    }

    /// Parses the rest of a comma-separated expression list; returns the trailing-comma flag.
    fn parse_expr_list_rest(&mut self, items: &mut Vec<Expr>, close: Punct) -> bool {
        let mut trailing_comma = true;
        while !self.at_punct(close) && !self.at_eof() {
            items.push(self.parse_expr());
            trailing_comma = self.eat_punct(Punct::Comma);
            if !trailing_comma {
                break;
            }
        }
        trailing_comma
    }

    fn parse_array(&mut self, start: Span) -> Expr {
        self.bump();
        if self.at_punct(Punct::RBracket) {
            let close = self.bump().span;
            return self.node(
                self.span_from(start, close),
                ExprKind::Array {
                    items: Vec::new(),
                    trailing_comma: false,
                },
            );
        }
        let first = self.parse_expr();
        if self.eat_punct(Punct::Semi) {
            let count = self.parse_expr();
            let close = self.current().span;
            self.expect_punct(Punct::RBracket, "`]`");
            return self.node(
                self.span_from(start, close),
                ExprKind::Repeat {
                    value: Box::new(first),
                    count: Box::new(count),
                },
            );
        }
        let mut items = vec![first];
        let mut trailing_comma = false;
        if self.eat_punct(Punct::Comma) {
            trailing_comma = self.parse_expr_list_rest(&mut items, Punct::RBracket);
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBracket, "`]`");
        self.node(
            self.span_from(start, close),
            ExprKind::Array {
                items,
                trailing_comma,
            },
        )
    }

    fn parse_if(&mut self) -> Expr {
        let open = self.current().span;
        if !self.reserve_depth(open) {
            return self.dummy_expr();
        }
        let expr = self.parse_if_inner();
        self.leave_depth();
        expr
    }

    fn parse_if_inner(&mut self) -> Expr {
        let start = self.bump().span;
        let condition = self.parse_head_expression();
        let then_branch = self.parse_block();
        let mut end = then_branch.span;
        let else_branch = if self.eat_keyword(Keyword::Else) {
            let else_span = self.previous_span();
            let (kind, branch_end) = if self.at_keyword(Keyword::If) {
                let nested = self.parse_if();
                let span = nested.span;
                (ElseBranchKind::If(Box::new(nested)), span)
            } else {
                let block = self.parse_block();
                let span = block.span;
                (ElseBranchKind::Block(block), span)
            };
            end = branch_end;
            Some(self.node(self.span_from(else_span, branch_end), kind))
        } else {
            None
        };
        self.node(
            self.span_from(start, end),
            ExprKind::If {
                condition: Box::new(condition),
                then_branch,
                else_branch,
            },
        )
    }

    fn parse_head_expression(&mut self) -> Expr {
        let saved = self.allow_struct;
        self.allow_struct = false;
        let expr = self.parse_expr();
        self.allow_struct = saved;
        expr
    }

    fn parse_match(&mut self) -> Expr {
        let start = self.bump().span;
        let scrutinee = self.parse_head_expression();
        self.expect_punct(Punct::LBrace, "`{`");
        let mut arms = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            let before = (self.position, self.pending.is_some());
            let arm_start = self.current().span;
            let attrs = self.parse_outer_attributes();
            let arm_start = attrs.first().map_or(arm_start, |attribute| attribute.span);
            let pattern = self.parse_pattern();
            let guard = if self.eat_keyword(Keyword::If) {
                Some(self.parse_expr())
            } else {
                None
            };
            self.expect_punct(Punct::FatArrow, "`=>`");
            let body = self.parse_expr();
            let body_block_like = body.kind.is_block_like();
            let comma = self.eat_punct(Punct::Comma);
            if !comma && !body_block_like && !self.at_punct(Punct::RBrace) {
                self.expected_token("`,`");
            }
            let end = if comma {
                self.previous_span()
            } else {
                body.span
            };
            arms.push(self.node(
                self.span_from(arm_start, end),
                MatchArmKind {
                    attrs,
                    pattern,
                    guard,
                    body,
                    comma,
                },
            ));
            if self.recover_stall(before) {
                break;
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        self.node(
            self.span_from(start, close),
            ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
        )
    }

    fn parse_loop(&mut self, label: Option<coralc_ast::node::Lifetime>, start: Span) -> Expr {
        self.bump();
        let body = self.parse_block();
        let end = body.span;
        self.node(self.span_from(start, end), ExprKind::Loop { label, body })
    }

    fn parse_while(&mut self, label: Option<coralc_ast::node::Lifetime>, start: Span) -> Expr {
        self.bump();
        let condition = self.parse_head_expression();
        let body = self.parse_block();
        let end = body.span;
        self.node(
            self.span_from(start, end),
            ExprKind::While {
                label,
                condition: Box::new(condition),
                body,
            },
        )
    }

    fn parse_for(&mut self, label: Option<coralc_ast::node::Lifetime>, start: Span) -> Expr {
        self.bump();
        let pattern = self.parse_pattern();
        self.expect_keyword(Keyword::In, "`in`");
        let iterator = self.parse_head_expression();
        let body = self.parse_block();
        let end = body.span;
        self.node(
            self.span_from(start, end),
            ExprKind::For {
                label,
                pattern,
                iterator: Box::new(iterator),
                body,
            },
        )
    }

    fn parse_labeled_loop(&mut self, start: Span) -> Expr {
        let label = self.parse_lifetime();
        self.expect_punct(Punct::Colon, "`:`");
        match self.current().kind {
            TokenKind::Keyword(Keyword::Loop) => self.parse_loop(Some(label), start),
            TokenKind::Keyword(Keyword::While) => self.parse_while(Some(label), start),
            TokenKind::Keyword(Keyword::For) => self.parse_for(Some(label), start),
            _ => {
                self.expected_token("`loop`, `while` or `for`");
                self.dummy_expr()
            }
        }
    }

    fn parse_closure(&mut self, start: Span, is_move: bool) -> Expr {
        let mut params = Vec::new();
        if self.at_punct(Punct::OrOr) {
            self.bump();
        } else {
            self.expect_punct(Punct::Pipe, "`|`");
            while !self.at_punct(Punct::Pipe) && !self.at_eof() {
                let param_start = self.current().span;
                let pattern = self.parse_single_pattern();
                let ty = if self.eat_punct(Punct::Colon) {
                    Some(self.parse_type())
                } else {
                    None
                };
                let end = ty.as_ref().map_or(pattern.span, |ty| ty.span);
                params.push(self.node(
                    self.span_from(param_start, end),
                    ClosureParamKind { pattern, ty },
                ));
                if self.eat_punct(Punct::Comma) {
                    continue;
                }
                break;
            }
            self.expect_punct(Punct::Pipe, "`|`");
        }
        let body = if self.eat_punct(Punct::Arrow) {
            let ret = self.parse_type();
            let block = self.parse_block();
            ClosureBody::Block { ret, block }
        } else {
            ClosureBody::Expr(Box::new(self.parse_expr()))
        };
        let end = match &body {
            ClosureBody::Expr(expr) => expr.span,
            ClosureBody::Block { block, .. } => block.span,
        };
        self.node(
            self.span_from(start, end),
            ExprKind::Closure {
                is_move,
                params,
                body,
            },
        )
    }

    fn parse_launch(&mut self, start: Span) -> Expr {
        self.bump();
        let kernel = self.parse_expr_path();
        self.expect_punct(Punct::LBracket, "`[`");
        self.parse_launch_label("grid");
        let grid = self.parse_expr();
        self.expect_punct(Punct::Comma, "`,`");
        self.parse_launch_label("block");
        let block = self.parse_expr();
        self.expect_punct(Punct::RBracket, "`]`");
        let args = if self.at_punct(Punct::LParen) {
            self.parse_arguments()
        } else {
            self.expected_token("`(`");
            Vec::new()
        };
        let end = self.previous_span();
        self.node(
            self.span_from(start, end),
            ExprKind::Launch {
                kernel,
                grid: Box::new(grid),
                block: Box::new(block),
                args,
            },
        )
    }

    fn parse_launch_label(&mut self, name: &str) {
        if self.at_contextual(name) {
            self.bump();
        } else {
            self.expected_token(name);
        }
        self.expect_punct(Punct::Colon, "`:`");
    }

    pub(super) fn peek_is_open_delimiter(&self, distance: usize) -> bool {
        matches!(
            self.peek(distance).kind,
            TokenKind::Punct(Punct::LParen | Punct::LBracket | Punct::LBrace)
        )
    }

    pub(super) fn at_expr_start(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::Ident
                | TokenKind::Literal(_)
                | TokenKind::Lifetime
                | TokenKind::Punct(
                    Punct::LParen
                        | Punct::LBracket
                        | Punct::LBrace
                        | Punct::Minus
                        | Punct::Bang
                        | Punct::Star
                        | Punct::Amp
                        | Punct::LArrow
                        | Punct::Lt
                        | Punct::Pipe
                        | Punct::OrOr,
                )
                | TokenKind::Keyword(
                    Keyword::If
                        | Keyword::Match
                        | Keyword::Loop
                        | Keyword::While
                        | Keyword::For
                        | Keyword::Unsafe
                        | Keyword::Return
                        | Keyword::Break
                        | Keyword::Continue
                        | Keyword::Move
                        | Keyword::SelfValue
                        | Keyword::SelfType
                        | Keyword::Super
                        | Keyword::Crate
                        | Keyword::True
                        | Keyword::False
                        | Keyword::Launch
                        | Keyword::Assert,
                )
        )
    }
}
