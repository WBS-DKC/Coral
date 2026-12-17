//! Evaluation of compile-time `assert` statements.
//!
//! `assert` requests a compile-time check (`Coral_标签系统规格.md` §4.6). The
//! expression must be evaluable to a constant; integer overflow and division
//! by zero reuse `E-TY-011`, and a false or non-constant assertion reports
//! `E-TAG-014`. Assertions never reach the MIR, so this pass walks the HIR
//! bodies directly, including nested items, blocks and closures.

use std::collections::BTreeMap;

use coralc_ast::expressions::{BinaryOpKind, UnaryOpKind};
use coralc_ast::node::Literal;
use coralc_ast::path::{ExprPath, ExprPathKind, PathIdentKind};
use coralc_diag::{Diagnostic, messages};
use coralc_hir::hir::{
    HirBlock, HirClosureBody, HirCrate, HirExpr, HirExprKind, HirImplItemKind, HirItem,
    HirItemKind, HirMatchArm, HirModuleBody, HirStmtKind, HirStructExprFieldValue,
    HirTraitItemKind,
};
use coralc_lexer::token::LiteralKind as LexicalLiteralKind;

use crate::construct::{HirWalk, parse_int_constant};
use crate::index::TagIndex;

/// Evaluated constant value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Value {
    Int(i128),
    Bool(bool),
}

/// Result of evaluating one assertion expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Value(Value),
    NotConst,
    Overflow,
    DivisionByZero,
}

/// Checks every compile-time assertion in the crate.
#[must_use]
pub fn check(krate: &HirCrate, _index: &TagIndex) -> Vec<Diagnostic> {
    let mut checker = Checker {
        consts: BTreeMap::new(),
        diagnostics: Vec::new(),
        visiting: Vec::new(),
    };
    collect_consts(&krate.items, &mut checker.consts);
    checker.items(&krate.items);
    checker.diagnostics
}

struct Checker {
    consts: BTreeMap<String, HirExpr>,
    diagnostics: Vec<Diagnostic>,
    visiting: Vec<String>,
}

impl Checker {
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
                HirItemKind::Module(module_item) => {
                    if let HirModuleBody::Inline(items) = &module_item.body {
                        self.items(items);
                    }
                }
                HirItemKind::Const(constant) => self.expr(&constant.value),
                HirItemKind::Static(stat) => self.expr(&stat.value),
                // Remaining kinds carry no statement-bearing expression.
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
                HirStmtKind::CompileAssert(expr) => self.assertion(expr, statement.span),
                HirStmtKind::Let { init, .. } => self.expr(&init.value),
                HirStmtKind::Expr { expr, .. } => self.expr(expr),
                HirStmtKind::Item(item) => self.items(std::slice::from_ref(item)),
                HirStmtKind::Empty | HirStmtKind::Trust { .. } | HirStmtKind::InnerAttribute(_) => {
                }
            }
        }
        if let Some(tail) = &block.kind.tail {
            self.expr(tail);
        }
    }

    /// Walks expressions only to find nested blocks, closures and items that
    /// may contain assertions.
    fn expr(&mut self, expr: &HirExpr) {
        match &expr.kind {
            HirExprKind::Literal(_) | HirExprKind::Path(_) | HirExprKind::MacroCall { .. } => {}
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

    fn match_arm(&mut self, arm: &HirMatchArm) {
        if let Some(guard) = &arm.kind.guard {
            self.expr(guard);
        }
        self.expr(&arm.kind.body);
    }

    fn assertion(&mut self, expr: &HirExpr, span: coralc_span::Span) {
        match self.eval(expr) {
            Outcome::Value(Value::Bool(true)) => {}
            Outcome::Value(_) | Outcome::NotConst => self.diagnostics.push(Diagnostic::error(
                messages::TAG_ASSERT_CODE,
                messages::TAG_ASSERT_NOT_CONST,
                span,
            )),
            Outcome::Overflow => self.diagnostics.push(Diagnostic::error(
                messages::TY_CONST_CODE,
                messages::TY_CONST_OVERFLOW,
                span,
            )),
            Outcome::DivisionByZero => self.diagnostics.push(Diagnostic::error(
                messages::TY_CONST_CODE,
                messages::TY_CONST_DIVISION_BY_ZERO,
                span,
            )),
        }
    }

    fn eval(&mut self, expr: &HirExpr) -> Outcome {
        match &expr.kind {
            HirExprKind::Literal(literal) => literal_value(literal),
            HirExprKind::Path(path) => self.const_path(path),
            HirExprKind::Paren(inner) => self.eval(inner),
            HirExprKind::Unary { op, operand } => self.eval_unary(*op, operand),
            HirExprKind::Binary { op, left, right } => self.eval_binary(*op, left, right),
            _ => Outcome::NotConst,
        }
    }

    fn const_path(&mut self, path: &ExprPath) -> Outcome {
        let ExprPathKind::Plain { segments, .. } = &path.kind else {
            return Outcome::NotConst;
        };
        if segments.len() != 1 {
            return Outcome::NotConst;
        }
        let PathIdentKind::Ident(name) = &segments[0].kind.ident.kind else {
            return Outcome::NotConst;
        };
        if self.visiting.iter().any(|visited| visited == name) {
            return Outcome::NotConst;
        }
        let Some(value) = self.consts.get(name).cloned() else {
            return Outcome::NotConst;
        };
        self.visiting.push(name.clone());
        let outcome = self.eval(&value);
        self.visiting.pop();
        outcome
    }

    fn eval_unary(&mut self, op: UnaryOpKind, operand: &HirExpr) -> Outcome {
        let value = self.eval(operand);
        let Outcome::Value(value) = value else {
            return value;
        };
        match (op, value) {
            (UnaryOpKind::Neg, Value::Int(number)) => match number.checked_neg() {
                Some(number) => Outcome::Value(Value::Int(number)),
                None => Outcome::Overflow,
            },
            (UnaryOpKind::Not, Value::Int(number)) => Outcome::Value(Value::Int(!number)),
            (UnaryOpKind::Not, Value::Bool(flag)) => Outcome::Value(Value::Bool(!flag)),
            _ => Outcome::NotConst,
        }
    }

    fn eval_binary(&mut self, op: BinaryOpKind, left: &HirExpr, right: &HirExpr) -> Outcome {
        // Logical operators short-circuit and may keep one side opaque.
        if matches!(op, BinaryOpKind::And | BinaryOpKind::Or) {
            let left = self.eval(left);
            let Outcome::Value(Value::Bool(left)) = left else {
                return left;
            };
            match (op, left) {
                (BinaryOpKind::And, false) => return Outcome::Value(Value::Bool(false)),
                (BinaryOpKind::Or, true) => return Outcome::Value(Value::Bool(true)),
                _ => {}
            }
            let right = self.eval(right);
            return match right {
                Outcome::Value(Value::Bool(right)) => Outcome::Value(Value::Bool(right)),
                other => other,
            };
        }
        let left = match self.eval(left) {
            Outcome::Value(value) => value,
            other => return other,
        };
        let right = match self.eval(right) {
            Outcome::Value(value) => value,
            other => return other,
        };
        match (left, right) {
            (Value::Bool(left), Value::Bool(right)) => match op {
                BinaryOpKind::Eq => Outcome::Value(Value::Bool(left == right)),
                BinaryOpKind::Ne => Outcome::Value(Value::Bool(left != right)),
                _ => Outcome::NotConst,
            },
            (Value::Int(left), Value::Int(right)) => int_binary(op, left, right),
            _ => Outcome::NotConst,
        }
    }
}

impl HirWalk for Checker {
    fn walk_expr(&mut self, expr: &HirExpr) {
        self.expr(expr);
    }

    fn walk_block(&mut self, block: &HirBlock) {
        self.block(block);
    }
}

fn int_binary(op: BinaryOpKind, left: i128, right: i128) -> Outcome {
    let value = match op {
        BinaryOpKind::Add => left.checked_add(right),
        BinaryOpKind::Sub => left.checked_sub(right),
        BinaryOpKind::Mul => left.checked_mul(right),
        BinaryOpKind::Div => {
            if right == 0 {
                return Outcome::DivisionByZero;
            }
            left.checked_div(right)
        }
        BinaryOpKind::Rem => {
            if right == 0 {
                return Outcome::DivisionByZero;
            }
            left.checked_rem(right)
        }
        BinaryOpKind::Pow => {
            let Ok(exponent) = u32::try_from(right) else {
                return Outcome::Overflow;
            };
            left.checked_pow(exponent)
        }
        BinaryOpKind::Shl => {
            let Ok(amount) = u32::try_from(right) else {
                return Outcome::Overflow;
            };
            left.checked_shl(amount)
        }
        BinaryOpKind::Shr => {
            let Ok(amount) = u32::try_from(right) else {
                return Outcome::Overflow;
            };
            left.checked_shr(amount)
        }
        BinaryOpKind::BitAnd => Some(left & right),
        BinaryOpKind::BitXor => Some(left ^ right),
        BinaryOpKind::BitOr => Some(left | right),
        BinaryOpKind::Eq => return Outcome::Value(Value::Bool(left == right)),
        BinaryOpKind::Ne => return Outcome::Value(Value::Bool(left != right)),
        BinaryOpKind::Lt => return Outcome::Value(Value::Bool(left < right)),
        BinaryOpKind::Le => return Outcome::Value(Value::Bool(left <= right)),
        BinaryOpKind::Gt => return Outcome::Value(Value::Bool(left > right)),
        BinaryOpKind::Ge => return Outcome::Value(Value::Bool(left >= right)),
        BinaryOpKind::MatMul | BinaryOpKind::And | BinaryOpKind::Or => {
            return Outcome::NotConst;
        }
    };
    match value {
        Some(value) => Outcome::Value(Value::Int(value)),
        None => Outcome::Overflow,
    }
}

fn literal_value(literal: &Literal) -> Outcome {
    match &literal.kind.lexical {
        Some(LexicalLiteralKind::Int { .. }) => match parse_int_constant(&literal.kind.text) {
            Some(value) => Outcome::Value(Value::Int(value)),
            None => Outcome::NotConst,
        },
        Some(_) => Outcome::NotConst,
        None => match literal.kind.text.as_str() {
            "true" => Outcome::Value(Value::Bool(true)),
            "false" => Outcome::Value(Value::Bool(false)),
            _ => Outcome::NotConst,
        },
    }
}

fn collect_consts(items: &[HirItem], out: &mut BTreeMap<String, HirExpr>) {
    for item in items {
        match &item.kind {
            HirItemKind::Const(constant) => {
                out.entry(constant.name.kind.name.clone())
                    .or_insert_with(|| constant.value.clone());
            }
            HirItemKind::Module(module_item) => {
                if let HirModuleBody::Inline(items) = &module_item.body {
                    collect_consts(items, out);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use coralc_span::SourceMap;

    use super::*;
    use crate::index::TagIndex;
    use crate::test_support::parse_crate;

    fn diagnostics_of(source_text: &str) -> Vec<Diagnostic> {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", source_text);
        let source = map.file(id).expect("registered file");
        let krate = parse_crate(source);
        let (index, index_diagnostics) = TagIndex::build(&krate);
        assert!(index_diagnostics.is_empty(), "{index_diagnostics:?}");
        check(&krate, &index)
    }

    fn message_ids(diagnostics: &[Diagnostic]) -> Vec<&str> {
        diagnostics
            .iter()
            .map(|diagnostic| diagnostic.message_id.as_str())
            .collect()
    }

    #[test]
    fn accepts_true_assertions() {
        let diagnostics = diagnostics_of(
            "const TILE: usize = 16; fn f() { assert TILE % 2 == 0; assert 1 + 2 * 3 == 7; assert !false; }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn reports_false_assertions() {
        let diagnostics =
            diagnostics_of("const TILE: usize = 15; fn f() { assert TILE % 2 == 0; }");
        assert_eq!(
            message_ids(&diagnostics),
            vec![messages::TAG_ASSERT_NOT_CONST]
        );
        assert_eq!(diagnostics[0].code.as_str(), messages::TAG_ASSERT_CODE);
    }

    #[test]
    fn reports_non_constant_assertions() {
        let diagnostics = diagnostics_of("fn f(x: usize) { assert x % 2 == 0; }");
        assert_eq!(
            message_ids(&diagnostics),
            vec![messages::TAG_ASSERT_NOT_CONST]
        );
    }

    #[test]
    fn reports_division_by_zero() {
        let diagnostics = diagnostics_of("fn f() { assert 1 / 0 == 1; }");
        assert_eq!(
            message_ids(&diagnostics),
            vec![messages::TY_CONST_DIVISION_BY_ZERO]
        );
        assert_eq!(diagnostics[0].code.as_str(), messages::TY_CONST_CODE);
    }

    #[test]
    fn evaluates_bitwise_and_comparisons() {
        let diagnostics = diagnostics_of(
            "fn f() { assert (0xF & 3) == 3; assert (1 << 4) == 16; assert 2 ** 10 == 1024; }",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn finds_assertions_in_nested_items_and_closures() {
        let diagnostics = diagnostics_of(
            "fn f() { let g = || { assert 1 == 2; }; } mod m { fn inner() { assert 3 == 3; } }",
        );
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(
            message_ids(&diagnostics),
            vec![messages::TAG_ASSERT_NOT_CONST]
        );
    }

    #[test]
    fn detects_cycles_between_consts() {
        let diagnostics =
            diagnostics_of("const A: usize = B; const B: usize = A; fn f() { assert A == 1; }");
        assert_eq!(
            message_ids(&diagnostics),
            vec![messages::TAG_ASSERT_NOT_CONST]
        );
    }

    #[test]
    fn finds_assertions_in_item_initializers() {
        let diagnostics = diagnostics_of(
            "const N: usize = { assert 1 == 2; 4 }; static M: usize = { assert 2 == 2; 5 };",
        );
        assert_eq!(
            message_ids(&diagnostics),
            vec![messages::TAG_ASSERT_NOT_CONST]
        );
        assert_eq!(diagnostics[0].code.as_str(), messages::TAG_ASSERT_CODE);
    }
}
