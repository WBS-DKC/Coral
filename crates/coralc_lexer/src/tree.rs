//! Delimiter balancing and macro token-tree construction.

use coralc_diag::{Diagnostic, DiagnosticBudget, messages};
use coralc_span::{SourceFile, Span};

use crate::emit::ErrorEmitter;
use crate::token::{
    Delimiter, FragmentKind, Keyword, MacroFragment, MacroRepetition, Punct, RepeatOp, Token,
    TokenKind, TokenTree,
};

/// Token trees plus delimiter or macro-fragment diagnostics.
#[derive(Clone, Debug)]
pub struct TreeOutput {
    /// Balanced token trees.
    pub trees: Vec<TokenTree>,
    /// Diagnostics produced while grouping.
    pub diagnostics: Vec<Diagnostic>,
}

/// Deepest delimiter nesting the front end represents as a tree.
///
/// Grouping recurses once per level, and `TokenTree` drops recursively, so an
/// uncapped source could overflow the stack before any parser limit applies.
/// Every stage that recurses over syntax shares this budget.
pub const SYNTAX_NESTING_LIMIT: u32 = 64;

/// Groups a flat token stream into balanced token trees.
///
/// The end-of-file pseudo token is not included in the trees. `$` fragments
/// and repetitions are recognized structurally; semantic macro matching is a
/// later stage.
#[must_use]
pub fn build_token_trees(file: &SourceFile, tokens: &[Token]) -> TreeOutput {
    TreeBuilder {
        file,
        tokens,
        position: 0,
        depth: 0,
        nesting_reported: false,
        trees: Vec::new(),
        diagnostics: DiagnosticBudget::new(),
    }
    .run()
}

struct TreeBuilder<'a> {
    file: &'a SourceFile,
    tokens: &'a [Token],
    position: usize,
    depth: u32,
    nesting_reported: bool,
    trees: Vec<TokenTree>,
    diagnostics: DiagnosticBudget,
}

impl ErrorEmitter for TreeBuilder<'_> {
    fn diagnostics_mut(&mut self) -> &mut DiagnosticBudget {
        &mut self.diagnostics
    }
}

impl<'a> TreeBuilder<'a> {
    fn run(mut self) -> TreeOutput {
        while let Some(token) = self.peek() {
            if token.is_eof() {
                break;
            }
            match token.kind {
                TokenKind::Punct(punct) => {
                    if let Some(delimiter) = closing_delimiter(punct) {
                        self.unexpected_closing(token, delimiter);
                        self.position += 1;
                    } else if let Some(delimiter) = opening_delimiter(punct) {
                        let tree = self.delimited(delimiter, token.span);
                        self.trees.push(tree);
                    } else if punct == Punct::Dollar {
                        let tree = self.dollar(token);
                        self.trees.push(tree);
                    } else {
                        self.trees.push(TokenTree::Token(token));
                        self.position += 1;
                    }
                }
                _ => {
                    self.trees.push(TokenTree::Token(token));
                    self.position += 1;
                }
            }
        }
        TreeOutput {
            trees: self.trees,
            diagnostics: self.diagnostics.finish(),
        }
    }

    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.position).copied()
    }

    fn text(&self, token: Token) -> &'a str {
        token.text(self.file)
    }

    /// Groups one delimiter, returning an empty children list past the cap.
    fn delimited(&mut self, delimiter: Delimiter, open: Span) -> TokenTree {
        self.position += 1;
        if self.depth >= SYNTAX_NESTING_LIMIT {
            if !self.nesting_reported {
                self.nesting_reported = true;
                self.error(messages::LEX_NESTING_LIMIT, open)
                    .with_arg("limit", i64::from(SYNTAX_NESTING_LIMIT));
            }
            let close = self.skip_nested(open);
            return TokenTree::Delimited {
                delimiter,
                open,
                children: Vec::new(),
                close,
            };
        }
        self.depth += 1;
        let tree = self.delimited_group(delimiter, open);
        self.depth -= 1;
        tree
    }

    /// Consumes tokens up to and including the delimiter closing `open`.
    fn skip_nested(&mut self, open: Span) -> Span {
        let mut pending = 1_usize;
        while let Some(token) = self.peek() {
            if token.is_eof() {
                break;
            }
            self.position += 1;
            let TokenKind::Punct(punct) = token.kind else {
                continue;
            };
            if opening_delimiter(punct).is_some() {
                pending += 1;
            } else if closing_delimiter(punct).is_some() {
                pending -= 1;
                if pending == 0 {
                    return token.span;
                }
            }
        }
        Span::empty(open.file, open.end)
    }

    /// Groups the children of one already-opened delimiter.
    fn delimited_group(&mut self, delimiter: Delimiter, open: Span) -> TokenTree {
        let mut children = Vec::new();
        loop {
            let Some(token) = self.peek() else {
                self.error(messages::LEX_UNCLOSED_DELIMITER, open)
                    .with_arg("delimiter", delimiter.open());
                return TokenTree::Delimited {
                    delimiter,
                    open,
                    children,
                    close: Span::empty(open.file, open.end),
                };
            };
            if token.is_eof() {
                self.error(messages::LEX_UNCLOSED_DELIMITER, open)
                    .with_arg("delimiter", delimiter.open());
                return TokenTree::Delimited {
                    delimiter,
                    open,
                    children,
                    close: Span::empty(token.span.file, token.span.start),
                };
            }
            match token.kind {
                TokenKind::Punct(punct) => {
                    if let Some(found_delimiter) = closing_delimiter(punct) {
                        self.position += 1;
                        if found_delimiter != delimiter {
                            let found = self.text(token);
                            self.error(messages::LEX_MISMATCHED_DELIMITER, token.span)
                                .with_arg("expected", delimiter.close())
                                .with_arg("found", found);
                        }
                        return TokenTree::Delimited {
                            delimiter,
                            open,
                            children,
                            close: token.span,
                        };
                    }
                    if let Some(inner) = opening_delimiter(punct) {
                        children.push(self.delimited(inner, token.span));
                    } else if punct == Punct::Dollar {
                        children.push(self.dollar(token));
                    } else {
                        children.push(TokenTree::Token(token));
                        self.position += 1;
                    }
                }
                _ => {
                    children.push(TokenTree::Token(token));
                    self.position += 1;
                }
            }
        }
    }

    fn dollar(&mut self, dollar: Token) -> TokenTree {
        let start = dollar.span;
        self.position += 1;
        let Some(next) = self.peek() else {
            self.error(messages::LEX_INVALID_MACRO_FRAGMENT, start)
                .with_arg("kind", "end of file");
            return TokenTree::Token(dollar);
        };
        if next.is_eof() {
            self.error(messages::LEX_INVALID_MACRO_FRAGMENT, start)
                .with_arg("kind", "end of file");
            return TokenTree::Token(dollar);
        }
        match next.kind {
            TokenKind::Punct(punct) if opening_delimiter(punct).is_some() => {
                let Some(delimiter) = opening_delimiter(punct) else {
                    return TokenTree::Token(dollar);
                };
                let group = self.delimited(delimiter, next.span);
                self.repetition(start, group)
            }
            TokenKind::Ident => {
                self.position += 1;
                let name = self.text(next).to_owned();
                let mut kind = None;
                let mut end = next.span;
                if let Some(colon) = self
                    .peek()
                    .filter(|token| token.kind == TokenKind::Punct(Punct::Colon))
                {
                    self.position += 1;
                    end = colon.span;
                    match self.peek() {
                        Some(kind_token) if kind_token.kind == TokenKind::Ident => {
                            self.position += 1;
                            end = kind_token.span;
                            let spelling = self.text(kind_token);
                            match FragmentKind::lookup(spelling) {
                                Some(fragment_kind) => kind = Some(fragment_kind),
                                None => {
                                    self.error(
                                        messages::LEX_INVALID_MACRO_FRAGMENT,
                                        kind_token.span,
                                    )
                                    .with_arg("kind", spelling);
                                }
                            }
                        }
                        Some(kind_token) if !kind_token.is_eof() => {
                            let spelling = self.text(kind_token);
                            self.error(messages::LEX_INVALID_MACRO_FRAGMENT, kind_token.span)
                                .with_arg("kind", spelling);
                        }
                        _ => {
                            self.error(messages::LEX_INVALID_MACRO_FRAGMENT, colon.span)
                                .with_arg("kind", "end of file");
                        }
                    }
                }
                TokenTree::Fragment(MacroFragment::MetaVariable {
                    span: start.join(end).unwrap_or(start),
                    name,
                    kind,
                })
            }
            TokenKind::Keyword(Keyword::Crate) => {
                self.position += 1;
                let mut end = next.span;
                if let Some(colon) = self
                    .peek()
                    .filter(|token| token.kind == TokenKind::Punct(Punct::Colon))
                {
                    self.position += 1;
                    end = colon.span;
                    self.error(messages::LEX_INVALID_MACRO_FRAGMENT, colon.span)
                        .with_arg("kind", "crate");
                }
                TokenTree::Fragment(MacroFragment::Crate {
                    span: start.join(end).unwrap_or(start),
                })
            }
            _ => {
                let spelling = self.text(next);
                self.error(messages::LEX_INVALID_MACRO_FRAGMENT, next.span)
                    .with_arg("kind", spelling);
                TokenTree::Token(dollar)
            }
        }
    }

    fn repetition(&mut self, start: Span, group: TokenTree) -> TokenTree {
        let mut separator = None;
        let mut op = None;
        if let Some(token) = self.peek() {
            if let Some(repeat_op) = repeat_operator(token) {
                self.position += 1;
                op = Some((repeat_op, token.span));
            } else if token.is_eof() {
                self.error(messages::LEX_INVALID_MACRO_FRAGMENT, start)
                    .with_arg("kind", "repetition");
                return group;
            } else if matches!(
                token.kind,
                TokenKind::Punct(punct)
                    if opening_delimiter(punct).is_some() || closing_delimiter(punct).is_some()
            ) {
                self.error(messages::LEX_INVALID_MACRO_FRAGMENT, token.span)
                    .with_arg("kind", "repetition separator");
                return group;
            } else {
                self.position += 1;
                separator = Some(token);
                match self
                    .peek()
                    .and_then(|token| repeat_operator(token).map(|op| (token, op)))
                {
                    Some((op_token, repeat_op)) => {
                        self.position += 1;
                        op = Some((repeat_op, op_token.span));
                    }
                    None => {
                        self.error(messages::LEX_INVALID_MACRO_FRAGMENT, start)
                            .with_arg("kind", "repetition");
                        return group;
                    }
                }
            }
        }
        let Some((op, op_span)) = op else {
            self.error(messages::LEX_INVALID_MACRO_FRAGMENT, start)
                .with_arg("kind", "repetition");
            return group;
        };
        let span = start.join(op_span).unwrap_or(start);
        let children = match group {
            TokenTree::Delimited { children, .. } => children,
            other => vec![other],
        };
        TokenTree::Repetition(MacroRepetition {
            span,
            children,
            separator,
            op,
        })
    }

    fn unexpected_closing(&mut self, token: Token, delimiter: Delimiter) {
        self.error(messages::LEX_UNEXPECTED_CLOSING_DELIMITER, token.span)
            .with_arg("delimiter", delimiter.close());
    }
}

fn opening_delimiter(punct: Punct) -> Option<Delimiter> {
    match punct {
        Punct::LParen => Some(Delimiter::Parenthesis),
        Punct::LBracket => Some(Delimiter::Bracket),
        Punct::LBrace => Some(Delimiter::Brace),
        _ => None,
    }
}

fn closing_delimiter(punct: Punct) -> Option<Delimiter> {
    match punct {
        Punct::RParen => Some(Delimiter::Parenthesis),
        Punct::RBracket => Some(Delimiter::Bracket),
        Punct::RBrace => Some(Delimiter::Brace),
        _ => None,
    }
}

fn repeat_operator(token: Token) -> Option<RepeatOp> {
    match token.kind {
        TokenKind::Punct(Punct::Star) => Some(RepeatOp::Star),
        TokenKind::Punct(Punct::Plus) => Some(RepeatOp::Plus),
        TokenKind::Punct(Punct::Question) => Some(RepeatOp::Question),
        _ => None,
    }
}
