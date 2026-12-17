//! Blocks, statements and places.

use coralc_ast::attr::Attribute;
use coralc_ast::expressions::Expr;
use coralc_ast::node::Node;
use coralc_ast::statements::{
    Block, BlockKind, LetInitializer, LetOp, Place, PlaceKind, Stmt, StmtKind,
};
use coralc_diag::messages;
use coralc_lexer::token::{Punct, TokenKind};
use coralc_span::Span;

use super::{MAX_DEPTH, Parser};

impl Parser<'_> {
    pub(super) fn parse_block(&mut self) -> Block {
        if !self.enter_depth() {
            let span = self.current().span;
            return self.node(
                span,
                BlockKind {
                    statements: Vec::new(),
                    tail: None,
                },
            );
        }
        let block = self.parse_block_inner();
        self.leave_depth();
        block
    }

    fn parse_block_inner(&mut self) -> Block {
        let start = self.current().span;
        self.expect_punct(Punct::LBrace, "`{`");
        let mut statements = Vec::new();
        let mut tail = None;
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            if self.at_inner_attribute_start() {
                let attribute = self.parse_attribute(true);
                let span = attribute.span;
                statements.push(self.node(span, StmtKind::InnerAttribute(attribute)));
                continue;
            }
            if let Some(item) = self.parse_block_item() {
                statements.push(item);
                continue;
            }
            if self.at_punct(Punct::Semi) {
                let span = self.bump().span;
                statements.push(self.node(span, StmtKind::Empty));
                continue;
            }
            if self.at_do_while_statement_start() {
                let statement = self.parse_do_while_statement();
                statements.push(statement);
                continue;
            }
            if self.at_keyword(coralc_lexer::token::Keyword::Let) {
                let statement = self.parse_let_statement();
                statements.push(statement);
                continue;
            }
            if self.at_keyword(coralc_lexer::token::Keyword::Trust) {
                let statement = self.parse_trust_statement();
                statements.push(statement);
                continue;
            }
            if self.at_compile_assert_statement() {
                let statement = self.parse_compile_assert_statement();
                statements.push(statement);
                continue;
            }
            let before = (self.position, self.pending.is_some());
            match self.parse_expression_statement() {
                ExpressionStatement::Tail(expr) => {
                    tail = Some(expr);
                    break;
                }
                ExpressionStatement::Stmt(statement) => {
                    statements.push(*statement);
                }
            }
            if self.recover_stall(before) {
                break;
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        self.node(self.span_from(start, close), BlockKind { statements, tail })
    }

    fn parse_block_item(&mut self) -> Option<Stmt> {
        if self.at_outer_attribute_start() {
            let mut probe = self.fork();
            probe.parse_outer_attributes();
            if probe.at_item_start() || probe.at_inner_attribute_start() {
                let item = self.parse_item()?;
                let span = item.span;
                return Some(self.node(span, StmtKind::Item(item)));
            }
            return None;
        }
        if self.at_item_start() {
            let item = self.parse_item()?;
            let span = item.span;
            return Some(self.node(span, StmtKind::Item(item)));
        }
        None
    }

    pub(super) fn parse_fragment_statement(&mut self) -> Option<Stmt> {
        if (self.at_outer_attribute_start() || self.at_item_start())
            && let Some(statement) = self.parse_block_item()
        {
            return Some(statement);
        }
        if self.at_do_while_statement_start() {
            return Some(self.parse_do_while_statement());
        }
        if self.at_keyword(coralc_lexer::token::Keyword::Let) {
            return Some(self.parse_let_statement());
        }
        if self.at_keyword(coralc_lexer::token::Keyword::Trust) {
            return Some(self.parse_trust_statement());
        }
        if self.at_compile_assert_statement() {
            return Some(self.parse_compile_assert_statement());
        }
        if self.at_punct(Punct::Semi) {
            let span = self.bump().span;
            return Some(self.node(span, StmtKind::Empty));
        }
        match self.parse_expression_statement() {
            ExpressionStatement::Tail(expr) => {
                let span = expr.span;
                Some(self.node(
                    span,
                    StmtKind::Expr {
                        attrs: Vec::new(),
                        expr: *expr,
                        semi: false,
                    },
                ))
            }
            ExpressionStatement::Stmt(statement) => Some(*statement),
        }
    }

    fn at_do_while_statement_start(&self) -> bool {
        if self.at_keyword(coralc_lexer::token::Keyword::Do) {
            return true;
        }
        matches!(self.current().kind, TokenKind::Lifetime)
            && self.peek_punct(1, Punct::Colon)
            && self.peek_keyword(2, coralc_lexer::token::Keyword::Do)
    }

    fn parse_do_while_statement(&mut self) -> Stmt {
        let start = self.current().span;
        let label = if matches!(self.current().kind, TokenKind::Lifetime) {
            let label = self.parse_lifetime();
            self.expect_punct(Punct::Colon, "`:`");
            Some(label)
        } else {
            None
        };
        self.expect_keyword(coralc_lexer::token::Keyword::Do, "`do`");
        let body = self.parse_block();
        self.expect_keyword(coralc_lexer::token::Keyword::While, "`while`");
        let condition = self.parse_expr();
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        self.node(
            self.span_from(start, end),
            StmtKind::DoWhile {
                label,
                body,
                condition,
            },
        )
    }

    fn parse_let_statement(&mut self) -> Stmt {
        let start = self.bump().span;
        let pattern = self.parse_pattern();
        let ty = if self.eat_punct(Punct::Colon) {
            Some(self.parse_type())
        } else {
            None
        };
        let op = if self.at_punct(Punct::Eq) {
            self.bump();
            if self.at_punct(Punct::LArrow) {
                let span = self.current().span;
                self.emit_error(messages::PARSE_ASSIGNMENT_MOVE_PREFIX, span);
                self.bump();
            }
            LetOp::Copy
        } else if self.at_punct(Punct::LArrow) {
            self.bump();
            LetOp::Move
        } else {
            self.expected_token("`=` or `<-`");
            LetOp::Copy
        };
        let value = if self.at_expr_start() {
            self.parse_expr()
        } else {
            self.expected_expression();
            self.dummy_expr()
        };
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        let init = LetInitializer { op, value };
        self.node(
            self.span_from(start, end),
            StmtKind::Let { pattern, ty, init },
        )
    }

    fn parse_compile_assert_statement(&mut self) -> Stmt {
        let start = self.bump().span;
        let condition = self.parse_expr();
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        self.node(
            self.span_from(start, end),
            StmtKind::CompileAssert(condition),
        )
    }

    fn at_compile_assert_statement(&self) -> bool {
        if !self.at_keyword(coralc_lexer::token::Keyword::Assert) {
            return false;
        }
        let assert_token = self.current();
        let bang = self.peek(1);
        !(bang.kind == TokenKind::Punct(Punct::Bang)
            && assert_token.span.end == bang.span.start
            && matches!(
                self.peek(2).kind,
                TokenKind::Punct(Punct::LParen | Punct::LBracket | Punct::LBrace)
            ))
    }

    fn parse_trust_statement(&mut self) -> Stmt {
        let start = self.bump().span;
        let place = self.parse_place();
        self.expect_punct(Punct::Colon, "`:`");
        let tag = self.parse_tag_expr();
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        self.node(self.span_from(start, end), StmtKind::Trust { place, tag })
    }

    pub(super) fn parse_place(&mut self) -> Place {
        let mut starts: Vec<Span> = Vec::new();
        let mut limited = false;
        while self.at_punct(Punct::Star) {
            if starts.len() as u32 >= MAX_DEPTH {
                if !limited {
                    limited = true;
                    self.report_depth_limit(self.current().span, MAX_DEPTH);
                }
            } else {
                starts.push(self.current().span);
            }
            self.bump();
        }
        let path = self.parse_expr_path();
        let mut place: Place = self.node(path.span, PlaceKind::Path(path));
        for start in starts.iter().rev() {
            let span = self.span_from(*start, place.span);
            place = self.node(span, PlaceKind::Deref(Box::new(place)));
        }
        let mut links: u32 = 0;
        loop {
            if !self.chain_link(&mut links, self.current().span) {
                break;
            }
            if self.at_punct(Punct::Dot) {
                self.bump();
                let field = self.parse_ident();
                let span = self.span_from(place.span, field.span);
                place = self.node(
                    span,
                    PlaceKind::Field {
                        base: Box::new(place),
                        field,
                    },
                );
                continue;
            }
            if self.at_punct(Punct::LBracket) {
                self.bump();
                let index = self.parse_expr();
                let close = self.current().span;
                self.expect_punct(Punct::RBracket, "`]`");
                let span = self.span_from(place.span, close);
                place = self.node(
                    span,
                    PlaceKind::Index {
                        base: Box::new(place),
                        index: Box::new(index),
                    },
                );
                continue;
            }
            break;
        }
        self.release_chain(links);
        place
    }

    fn parse_expression_statement(&mut self) -> ExpressionStatement {
        let statement_start = self.current().span;
        let attrs: Vec<Attribute> = if self.at_outer_attribute_start() {
            self.parse_outer_attributes()
        } else {
            Vec::new()
        };
        let expr = self.parse_expr();
        let semi = self.eat_punct(Punct::Semi);
        if !semi && attrs.is_empty() && self.at_punct(Punct::RBrace) {
            return ExpressionStatement::Tail(Box::new(expr));
        }
        if !semi && !expr.kind.is_block_like() {
            self.expected_token("`;`");
        }
        let end = if semi {
            self.previous_span()
        } else {
            expr.span
        };
        let span = self.span_from(statement_start, end);
        ExpressionStatement::Stmt(Box::new(
            self.node(span, StmtKind::Expr { attrs, expr, semi }),
        ))
    }
}

enum ExpressionStatement {
    Tail(Box<Expr>),
    Stmt(Box<Node<StmtKind>>),
}
