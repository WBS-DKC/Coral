//! Balanced token-tree capture for attributes and macros.

use coralc_lexer::build_token_trees;
use coralc_lexer::token::{Delimiter, Punct, TokenKind, TokenTree};
use coralc_span::Span;

use super::Parser;

fn opening(punct: Punct) -> Option<Delimiter> {
    match punct {
        Punct::LParen => Some(Delimiter::Parenthesis),
        Punct::LBracket => Some(Delimiter::Bracket),
        Punct::LBrace => Some(Delimiter::Brace),
        _ => None,
    }
}

fn closing(punct: Punct) -> Option<Delimiter> {
    match punct {
        Punct::RParen => Some(Delimiter::Parenthesis),
        Punct::RBracket => Some(Delimiter::Bracket),
        Punct::RBrace => Some(Delimiter::Brace),
        _ => None,
    }
}

impl Parser<'_> {
    pub(super) fn at_open_delimiter(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::Punct(Punct::LParen | Punct::LBracket | Punct::LBrace)
        )
    }

    /// Parses a complete delimited token tree, including its delimiters.
    pub(super) fn parse_delimited_tree(&mut self) -> Option<TokenTree> {
        if !self.at_open_delimiter() {
            let span = self.current().span;
            let diagnostic = self.error(coralc_diag::messages::PARSE_EXPECTED_DELIMITER, span);
            self.push(diagnostic);
            return None;
        }
        let (tree, _close) = self.capture_tree();
        match tree {
            TokenTree::Delimited { .. } => Some(tree),
            _ => None,
        }
    }

    /// Parses an attribute input group and returns the inner token trees.
    pub(super) fn collect_delimited_contents(&mut self) -> (Vec<TokenTree>, Span) {
        let (tree, close) = self.capture_tree();
        match tree {
            TokenTree::Delimited { children, .. } => (children, close),
            _ => (Vec::new(), close),
        }
    }

    fn capture_tree(&mut self) -> (TokenTree, Span) {
        let open_index = self.position;
        let open_token = self.raw_token(open_index);
        let open_span = open_token.span;
        let delimiter = match open_token.kind {
            TokenKind::Punct(punct) => opening(punct),
            _ => None,
        };
        let Some(delimiter) = delimiter else {
            return (
                TokenTree::Delimited {
                    delimiter: Delimiter::Parenthesis,
                    open: open_span,
                    children: Vec::new(),
                    close: Span::empty(open_span.file, open_span.end),
                },
                open_span,
            );
        };

        let close_index = self.matching_close(open_index, delimiter);
        let end_index = close_index.unwrap_or_else(|| self.last_content_index());
        let slice_end = end_index.saturating_add(1).min(self.tokens.len());
        let slice = self.tokens.get(open_index..slice_end).unwrap_or_default();
        let output = build_token_trees(self.file, slice);
        for diagnostic in output.diagnostics {
            self.push(diagnostic);
        }
        let tree = output
            .trees
            .into_iter()
            .next()
            .unwrap_or_else(|| TokenTree::Delimited {
                delimiter,
                open: open_span,
                children: Vec::new(),
                close: Span::empty(open_span.file, open_span.end),
            });
        let close = tree.span();
        if let Some(close_index) = close_index {
            self.position = close_index.saturating_add(1);
        } else {
            self.position = self.eof_index();
        }
        self.pending = None;
        (tree, close)
    }

    fn matching_close(&self, open_index: usize, open: Delimiter) -> Option<usize> {
        let mut stack = vec![open];
        let mut index = open_index.saturating_add(1);
        while index < self.tokens.len() {
            let token = self.raw_token(index);
            if token.is_eof() {
                return None;
            }
            if let TokenKind::Punct(punct) = token.kind {
                if let Some(delimiter) = opening(punct) {
                    stack.push(delimiter);
                } else if let Some(delimiter) = closing(punct)
                    && stack.last() == Some(&delimiter)
                {
                    stack.pop();
                    if stack.is_empty() {
                        return Some(index);
                    }
                }
            }
            index = index.saturating_add(1);
        }
        None
    }

    fn last_content_index(&self) -> usize {
        let mut index = self.tokens.len();
        while index > 0 {
            index -= 1;
            if !self.raw_token(index).is_eof() {
                return index;
            }
        }
        0
    }

    fn eof_index(&self) -> usize {
        self.tokens
            .iter()
            .position(coralc_lexer::token::Token::is_eof)
            .unwrap_or_else(|| self.tokens.len().saturating_sub(1))
    }
}
