//! Shape of one device-side `asm!` invocation (draft §10.6).
//!
//! `asm!` is a built-in macro, so its arguments stay a token tree. This
//! module parses the v1 operand grammar shared by the type checker (placement
//! and shape diagnostics) and MIR construction (operand lowering):
//!
//! ```text
//! asm!( "<template>" [ , <kind> ( <class> ) <local> ]* )
//! <kind>  := "in" | "out"
//! <class> := "reg"
//! ```
//!
//! Operator kinds beyond this subset (`inout`, `const`) and further register
//! classes are rejected with a user-facing detail; the template text is
//! interpreted by the deployment family's backend.

use coralc_lexer::token::{Delimiter, Keyword, LiteralKind, Punct, TokenKind, TokenTree};
use coralc_span::{SourceFile, Span};

/// How one `asm!` operand flows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsmOperandKind {
    /// Read-only input (`in(reg) x`).
    In,
    /// Written output (`out(reg) y`).
    Out,
}

/// One parsed operand of an `asm!` invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsmOperand {
    /// Direction of the data flow.
    pub kind: AsmOperandKind,
    /// Register class as written; v1 accepts only `reg`.
    pub class: String,
    /// Body-local identifier the operand names.
    pub local: String,
    /// Span of the local identifier.
    pub span: Span,
}

/// One parsed `asm!` invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsmInvocation {
    /// Literal token text of the template, quotes included.
    pub template: String,
    /// Operands in source order; outputs and inputs alike.
    pub operands: Vec<AsmOperand>,
}

impl AsmInvocation {
    /// Inputs in source order.
    pub fn inputs(&self) -> impl Iterator<Item = &AsmOperand> {
        self.operands
            .iter()
            .filter(|operand| operand.kind == AsmOperandKind::In)
    }

    /// Outputs in source order.
    pub fn outputs(&self) -> impl Iterator<Item = &AsmOperand> {
        self.operands
            .iter()
            .filter(|operand| operand.kind == AsmOperandKind::Out)
    }
}

/// Parses the token tree of an `asm!( ... )` invocation.
///
/// The error carries a user-facing detail and the span of the offending
/// tokens, ready for an E-TY-022 diagnostic.
pub fn parse_invocation(
    tree: &TokenTree,
    source: &SourceFile,
) -> Result<AsmInvocation, (String, Span)> {
    let TokenTree::Delimited {
        delimiter: Delimiter::Parenthesis,
        children,
        ..
    } = tree
    else {
        return Err((
            "`asm!` expects a parenthesized argument list".to_owned(),
            tree.span(),
        ));
    };
    let mut segments: Vec<&[TokenTree]> = Vec::new();
    let mut start = 0;
    for (index, child) in children.iter().enumerate() {
        if let TokenTree::Token(token) = child
            && matches!(token.kind, TokenKind::Punct(Punct::Comma))
        {
            segments.push(&children[start..index]);
            start = index + 1;
        }
    }
    segments.push(&children[start..]);
    let Some((first, rest)) = segments.split_first() else {
        return Err(("`asm!` expects a template string".to_owned(), tree.span()));
    };
    let template = match first {
        [TokenTree::Token(token)]
            if matches!(
                token.kind,
                TokenKind::Literal(LiteralKind::String | LiteralKind::RawString)
            ) =>
        {
            token.text(source).to_owned()
        }
        _ => {
            return Err((
                "the first `asm!` argument must be one string literal template".to_owned(),
                first.first().map_or(tree.span(), TokenTree::span),
            ));
        }
    };
    let mut operands = Vec::with_capacity(rest.len());
    for segment in rest {
        operands.push(parse_operand(segment, source, tree.span())?);
    }
    Ok(AsmInvocation { template, operands })
}

fn parse_operand(
    segment: &[TokenTree],
    source: &SourceFile,
    fallback: Span,
) -> Result<AsmOperand, (String, Span)> {
    let span = segment.first().map_or(fallback, TokenTree::span);
    let [
        TokenTree::Token(kind_token),
        TokenTree::Delimited {
            delimiter: Delimiter::Parenthesis,
            children: class_children,
            ..
        },
        TokenTree::Token(local_token),
    ] = segment
    else {
        return Err((
            "an `asm!` operand is `in(reg) value` or `out(reg) value`".to_owned(),
            span,
        ));
    };
    // `in` is a strict keyword in Coral, so the kind token may arrive as a
    // keyword token; both forms dispatch on the written text.
    if !matches!(
        kind_token.kind,
        TokenKind::Ident | TokenKind::Keyword(Keyword::In)
    ) {
        return Err((
            "an `asm!` operand is `in(reg) value` or `out(reg) value`".to_owned(),
            kind_token.span,
        ));
    }
    let kind = match kind_token.text(source) {
        "in" => AsmOperandKind::In,
        "out" => AsmOperandKind::Out,
        "inout" => {
            return Err((
                "the `inout` operand kind is not supported yet; use separate `in` and `out` \
                 operands"
                    .to_owned(),
                kind_token.span,
            ));
        }
        "const" => {
            return Err((
                "the `const` operand kind is not supported yet".to_owned(),
                kind_token.span,
            ));
        }
        other => {
            return Err((
                format!("unknown `asm!` operand kind `{other}`; expected `in` or `out`"),
                kind_token.span,
            ));
        }
    };
    let class = match class_children.as_slice() {
        [TokenTree::Token(token)] if matches!(token.kind, TokenKind::Ident) => token.text(source),
        _ => {
            return Err((
                "an `asm!` operand names one register class between parentheses".to_owned(),
                kind_token.span,
            ));
        }
    };
    if class != "reg" {
        return Err((
            format!("register class `{class}` is not supported yet; expected `reg`"),
            kind_token.span,
        ));
    }
    if !matches!(local_token.kind, TokenKind::Ident) {
        return Err((
            "the `asm!` operand value must be a local binding".to_owned(),
            local_token.span,
        ));
    }
    Ok(AsmOperand {
        kind,
        class: class.to_owned(),
        local: local_token.text(source).to_owned(),
        span: local_token.span,
    })
}
