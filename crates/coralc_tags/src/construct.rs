//! Constructor inference from macro invocations.
//!
//! `vec!` and `format!` expand into MIR instructions that *read* their
//! arguments, so the value they build cannot be recognized from the MIR rvalue
//! alone. This module scans the HIR once and records, per macro invocation
//! span, what kind of constructor it is (`Coral_标签系统规格.md` §6.1). MIR
//! temporaries created for a macro invocation carry the macro span, which is
//! how the dataflow finds the seed state.

use std::collections::BTreeMap;

use coralc_ast::expressions::MacroName;
use coralc_ast::path::{ExprPath, ExprPathKind, PathIdentKind};
use coralc_hir::hir::{
    HirBlock, HirClosureBody, HirCrate, HirElseBranch, HirElseBranchKind, HirExpr, HirExprKind,
    HirImplItemKind, HirItem, HirItemKind, HirMatchArmKind, HirModuleBody, HirStmtKind,
    HirStructExprFieldValue, HirTraitItemKind,
};
use coralc_lexer::token::{LiteralKind, Punct, TokenKind, TokenTree};
use coralc_span::{Sources, Span};

use crate::state::Truth;

/// Kind of value a constructor macro builds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Constructor {
    /// Empty sequence such as `vec![]`; both direction guarantees hold.
    Empty,
    /// Repeated element such as `vec![x; n]`; both direction guarantees hold.
    Repeated,
    /// Integer literal elements with known values.
    Literals(Vec<i128>),
    /// Anything else; guarantees start unknown and taints join the reads.
    Opaque,
    /// `format!` without interpolation; the result starts clean.
    CleanString,
    /// `format!` with interpolation; taints join the reads.
    InterpolatedString,
}

/// Parses the integer value of a literal spelling such as `0x1F` or `16usize`.
#[must_use]
pub fn parse_int_constant(text: &str) -> Option<i128> {
    let text = text.trim();
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    const SUFFIXES: &[&str] = &[
        "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
    ];
    let text = SUFFIXES
        .iter()
        .find_map(|suffix| text.strip_suffix(suffix))
        .unwrap_or(text);
    let (radix, text) = if let Some(rest) = text.strip_prefix("0x") {
        (16, rest)
    } else if let Some(rest) = text.strip_prefix("0o") {
        (8, rest)
    } else if let Some(rest) = text.strip_prefix("0b") {
        (2, rest)
    } else {
        (10, text)
    };
    let digits: String = text.chars().filter(|ch| *ch != '_').collect();
    if digits.is_empty() {
        return None;
    }
    let value = i128::from_str_radix(&digits, radix).ok()?;
    Some(if negative {
        value.checked_neg()?
    } else {
        value
    })
}

/// Infers the direction guarantees of a literal sequence.
///
/// Empty and single-element sequences satisfy both directions.
#[must_use]
pub fn direction(values: &[i128]) -> (Truth, Truth) {
    let ascending = values.windows(2).all(|pair| pair[0] <= pair[1]);
    let descending = values.windows(2).all(|pair| pair[0] >= pair[1]);
    (
        if ascending { Truth::Yes } else { Truth::No },
        if descending { Truth::Yes } else { Truth::No },
    )
}

/// Collects constructor kinds for every macro invocation in the crate.
#[must_use]
pub fn build<'a>(krate: &HirCrate, sources: impl Into<Sources<'a>>) -> BTreeMap<u32, Constructor> {
    let mut walker = Walker {
        sources: sources.into(),
        constructors: BTreeMap::new(),
    };
    walker.items(&krate.items);
    walker.constructors
}

struct Walker<'a> {
    sources: Sources<'a>,
    constructors: BTreeMap<u32, Constructor>,
}

impl Walker<'_> {
    fn items(&mut self, items: &[HirItem]) {
        for item in items {
            match &item.kind {
                HirItemKind::Function(function) => {
                    if let Some(body) = &function.body {
                        self.block(body);
                    }
                }
                HirItemKind::Proc(proc) => self.block(&proc.body),
                HirItemKind::Trait(trait_item) => {
                    for member in &trait_item.items {
                        if let HirTraitItemKind::Method(method) = &member.kind {
                            self.block(&method.body);
                        }
                    }
                }
                HirItemKind::Impl(impl_item) => {
                    for member in &impl_item.items {
                        if let HirImplItemKind::Method(method) = &member.kind {
                            self.block(&method.body);
                        }
                    }
                }
                HirItemKind::Const(constant) => self.expr(&constant.value),
                HirItemKind::Static(stat) => self.expr(&stat.value),
                HirItemKind::Module(module_item) => {
                    if let HirModuleBody::Inline(items) = &module_item.body {
                        self.items(items);
                    }
                }
                // Remaining kinds carry no constructor-bearing expression.
                HirItemKind::Struct(_)
                | HirItemKind::Enum(_)
                | HirItemKind::Union(_)
                | HirItemKind::TypeAlias(_)
                | HirItemKind::Tag(_)
                | HirItemKind::Use(_)
                | HirItemKind::ExternBlock(_)
                | HirItemKind::MacroDef(_)
                | HirItemKind::InnerAttribute(_) => {}
            }
        }
    }

    fn block(&mut self, block: &HirBlock) {
        for statement in &block.kind.statements {
            match &statement.kind {
                HirStmtKind::Let { init, .. } => self.expr(&init.value),
                HirStmtKind::CompileAssert(expr) => self.expr(expr),
                HirStmtKind::Item(item) => self.items(std::slice::from_ref(item)),
                HirStmtKind::Expr { expr, .. } => self.expr(expr),
                HirStmtKind::Empty | HirStmtKind::Trust { .. } | HirStmtKind::InnerAttribute(_) => {
                }
            }
        }
        if let Some(tail) = &block.kind.tail {
            self.expr(tail);
        }
    }

    fn expr(&mut self, expr: &HirExpr) {
        match &expr.kind {
            HirExprKind::Literal(_) | HirExprKind::Path(_) => {}
            HirExprKind::MacroCall { name, tree } => self.macro_call(expr.span, name, tree),
            HirExprKind::Struct { fields, .. } => {
                for field in fields {
                    if let HirStructExprFieldValue::Explicit { value, .. } = &field.kind.field {
                        self.expr(value);
                    }
                }
            }
            HirExprKind::Paren(inner) => self.expr(inner),
            HirExprKind::Tuple { items, .. } | HirExprKind::Array { items, .. } => {
                for item in items {
                    self.expr(item);
                }
            }
            HirExprKind::Repeat { value, count } => {
                self.expr(value);
                self.expr(count);
            }
            HirExprKind::Block(block)
            | HirExprKind::Unsafe(block)
            | HirExprKind::TryBlock(block) => {
                self.block(block);
            }
            HirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.expr(condition);
                self.block(then_branch);
                self.walk_else(else_branch);
            }
            HirExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    self.match_arm(arm);
                }
            }
            HirExprKind::Loop { body, .. } => self.block(body),
            HirExprKind::While {
                condition, body, ..
            } => {
                self.expr(condition);
                self.block(body);
            }
            HirExprKind::For { iterator, body, .. } => {
                self.expr(iterator);
                self.block(body);
            }
            HirExprKind::Closure { body, .. } => match body {
                HirClosureBody::Expr(expr) => self.expr(expr),
                HirClosureBody::Block { block, .. } => self.block(block),
            },
            HirExprKind::Launch {
                grid, block, args, ..
            } => {
                self.expr(grid);
                self.expr(block);
                for arg in args {
                    self.expr(arg);
                }
            }
            HirExprKind::Return(value) => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            HirExprKind::Break { value, .. } => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            HirExprKind::Continue { .. } => {}
            HirExprKind::Unary { operand, .. } => self.expr(operand),
            HirExprKind::Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            HirExprKind::Cast { expr, .. } => self.expr(expr),
            HirExprKind::Assign { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            HirExprKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.expr(start);
                }
                if let Some(end) = end {
                    self.expr(end);
                }
            }
            HirExprKind::Field { base, .. } | HirExprKind::TupleField { base, .. } => {
                self.expr(base);
            }
            HirExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            HirExprKind::Call { callee, args } => {
                self.expr(callee);
                for arg in args {
                    self.expr(arg);
                }
            }
            HirExprKind::MethodCall { receiver, args, .. } => {
                self.expr(receiver);
                for arg in args {
                    self.expr(arg);
                }
            }
            HirExprKind::Await { base } | HirExprKind::Propagate { base } => self.expr(base),
            HirExprKind::TagCheck { expr, .. } => self.expr(expr),
        }
    }

    fn match_arm(&mut self, arm: &coralc_hir::hir::HirMatchArm) {
        let HirMatchArmKind { guard, body, .. } = &arm.kind;
        if let Some(guard) = guard {
            self.expr(guard);
        }
        self.expr(body);
    }

    fn macro_call(&mut self, span: Span, name: &MacroName, tree: &TokenTree) {
        let MacroName::Path(path) = name else {
            return;
        };
        match path_last_name(path) {
            Some("vec") => {
                self.constructors
                    .insert(span.start, vec_constructor(tree, self.sources));
            }
            Some("format") => {
                self.constructors
                    .insert(span.start, format_constructor(tree, self.sources));
            }
            _ => {}
        }
    }
}

/// Shared HIR child walk for the crate's expression visitors.
pub(crate) trait HirWalk {
    /// Walks one expression.
    fn walk_expr(&mut self, expr: &HirExpr);
    /// Walks one block.
    fn walk_block(&mut self, block: &HirBlock);

    /// Walks an `if`'s `else` branch when present.
    fn walk_else(&mut self, else_branch: &Option<HirElseBranch>) {
        match else_branch.as_ref().map(|branch| &branch.kind) {
            Some(HirElseBranchKind::If(inner)) => self.walk_expr(inner),
            Some(HirElseBranchKind::Block(block)) => self.walk_block(block),
            None => {}
        }
    }
}

impl HirWalk for Walker<'_> {
    fn walk_expr(&mut self, expr: &HirExpr) {
        self.expr(expr);
    }

    fn walk_block(&mut self, block: &HirBlock) {
        self.block(block);
    }
}

fn path_last_name(path: &ExprPath) -> Option<&str> {
    let segments = match &path.kind {
        ExprPathKind::Plain { segments, .. } | ExprPathKind::Qualified { segments, .. } => segments,
    };
    match &segments.last()?.kind.ident.kind {
        PathIdentKind::Ident(name) => Some(name.as_str()),
        _ => None,
    }
}

fn vec_constructor(tree: &TokenTree, sources: Sources<'_>) -> Constructor {
    let TokenTree::Delimited { children, .. } = tree else {
        return Constructor::Opaque;
    };
    if children.is_empty() {
        return Constructor::Empty;
    }
    let mut values = Vec::new();
    let mut expect_value = true;
    let mut index = 0;
    while index < children.len() {
        let child = &children[index];
        if expect_value {
            if is_punct(child, Punct::Semi) {
                return Constructor::Repeated;
            }
            match int_element(children, &mut index, sources) {
                Some(value) => values.push(value),
                None => return Constructor::Opaque,
            }
            expect_value = false;
            continue;
        }
        if is_punct(child, Punct::Comma) {
            index += 1;
            expect_value = true;
            continue;
        }
        if is_punct(child, Punct::Semi) {
            return Constructor::Repeated;
        }
        return Constructor::Opaque;
    }
    if expect_value {
        // Trailing comma.
        return Constructor::Opaque;
    }
    Constructor::Literals(values)
}

/// Parses one integer element, advancing `index` past it.
fn int_element(children: &[TokenTree], index: &mut usize, sources: Sources<'_>) -> Option<i128> {
    let child = children.get(*index)?;
    if let TokenTree::Token(token) = child
        && let TokenKind::Literal(kind @ LiteralKind::Int { .. }) = &token.kind
    {
        *index += 1;
        return int_value(kind, token.span, sources);
    }
    if is_punct(child, Punct::Minus)
        && let Some(TokenTree::Token(token)) = children.get(*index + 1)
        && let TokenKind::Literal(kind @ LiteralKind::Int { .. }) = &token.kind
    {
        *index += 2;
        return int_value(kind, token.span, sources).and_then(i128::checked_neg);
    }
    None
}

fn int_value(kind: &LiteralKind, span: Span, sources: Sources<'_>) -> Option<i128> {
    let LiteralKind::Int { .. } = kind else {
        return None;
    };
    let text = sources.span_text(span)?;
    parse_int_constant(text)
}

fn is_punct(tree: &TokenTree, punct: Punct) -> bool {
    matches!(tree, TokenTree::Token(token) if token.kind == TokenKind::Punct(punct))
}

fn format_constructor(tree: &TokenTree, sources: Sources<'_>) -> Constructor {
    let TokenTree::Delimited { children, .. } = tree else {
        return Constructor::InterpolatedString;
    };
    for child in children {
        if let TokenTree::Token(token) = child
            && let TokenKind::Literal(LiteralKind::String | LiteralKind::RawString) = &token.kind
        {
            let text = sources.span_text(token.span);
            if text.is_some_and(|text| text.contains('{')) {
                return Constructor::InterpolatedString;
            }
        }
    }
    Constructor::CleanString
}

#[cfg(test)]
mod tests {
    use coralc_span::SourceMap;

    use super::*;
    use crate::test_support::parse_crate;

    fn constructors_of(source_text: &str) -> BTreeMap<u32, Constructor> {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", source_text);
        let source = map.file(id).expect("registered file");
        let krate = parse_crate(source);
        build(&krate, source)
    }

    fn at(source_text: &str, needle: &str) -> Constructor {
        let constructors = constructors_of(source_text);
        let offset =
            u32::try_from(source_text.find(needle).expect("needle present")).expect("fits in u32");
        constructors
            .get(&offset)
            .cloned()
            .unwrap_or_else(|| panic!("constructor at {needle}: {constructors:?}"))
    }

    #[test]
    fn infers_vec_literals() {
        let source = "fn main() { let v = vec![1, 2, 3]; let e = vec![]; let r = vec![0; 4]; }";
        assert_eq!(
            at(source, "vec![1, 2, 3]"),
            Constructor::Literals(vec![1, 2, 3])
        );
        assert_eq!(at(source, "vec![]"), Constructor::Empty);
        assert_eq!(at(source, "vec![0; 4]"), Constructor::Repeated);
    }

    #[test]
    fn opaque_elements_stay_opaque() {
        let source = "fn main(x: i32) { let v = vec![x, 1]; let w = vec![-2usize, 0x1F]; }";
        assert_eq!(at(source, "vec![x, 1]"), Constructor::Opaque);
        assert_eq!(
            at(source, "vec![-2usize, 0x1F]"),
            Constructor::Literals(vec![-2, 31])
        );
    }

    #[test]
    fn detects_format_interpolation() {
        let source = "fn main(name: &str) { let a = format!(); let b = format!(\"hi\"); let c = format!(\"hi {}\", name); }";
        assert_eq!(at(source, "format!()"), Constructor::CleanString);
        assert_eq!(at(source, "format!(\"hi\")"), Constructor::CleanString);
        assert_eq!(
            at(source, "format!(\"hi {}\""),
            Constructor::InterpolatedString
        );
    }

    #[test]
    fn finds_constructors_in_nested_items_and_closures() {
        let source =
            "fn main() { let f = || vec![1, 2]; } mod m { fn helper() { let v = vec![3; 2]; } }";
        assert_eq!(at(source, "vec![1, 2]"), Constructor::Literals(vec![1, 2]));
        assert_eq!(at(source, "vec![3; 2]"), Constructor::Repeated);
    }

    #[test]
    fn finds_constructors_in_item_initializers() {
        let source = "const V: Vec<i32> = vec![1, 2, 3]; static W: Vec<i32> = vec![0; 4];";
        assert_eq!(
            at(source, "vec![1, 2, 3]"),
            Constructor::Literals(vec![1, 2, 3])
        );
        assert_eq!(at(source, "vec![0; 4]"), Constructor::Repeated);
    }

    #[test]
    fn direction_requires_every_pair() {
        assert_eq!(direction(&[]), (Truth::Yes, Truth::Yes));
        assert_eq!(direction(&[5]), (Truth::Yes, Truth::Yes));
        assert_eq!(direction(&[1, 2, 3]), (Truth::Yes, Truth::No));
        assert_eq!(direction(&[3, 2, 1]), (Truth::No, Truth::Yes));
        assert_eq!(direction(&[2, 2]), (Truth::Yes, Truth::Yes));
        assert_eq!(direction(&[1, 3, 2]), (Truth::No, Truth::No));
    }
}
