//! Compile-time constant evaluation for Coral.
//!
//! This slice evaluates integer expressions used as array lengths: literals in
//! all radices, parentheses, unary negation and bitwise complement, and the
//! integer binary operators. Expressions that depend on constant items or
//! constant parameters are reported as deferred until the item is evaluated.
//! Integer overflow and division by zero are hard errors (E-TY-011); floating
//! expressions, calls and other non-integer forms are rejected as non-constant
//! array lengths.

use coralc_ast::expressions::{BinaryOpKind, Expr, ExprKind, UnaryOpKind};
use coralc_ast::node::Literal;
use coralc_lexer::token::{IntSuffix, LiteralKind as LexicalLiteralKind};

/// Result of evaluating one constant expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Evaluated to an integer.
    Value(i128),
    /// Depends on a constant item or constant parameter that is not evaluated
    /// in this slice.
    Deferred,
    /// Evaluation failed.
    Error(ConstError),
}

/// Failure of constant evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstError {
    /// Integer overflow, including `MIN / -1` and out-of-range shifts.
    Overflow,
    /// Division or remainder by zero.
    DivisionByZero,
    /// Expression is not a constant integer expression.
    NotConstant,
}

/// Evaluates an expression used as an array length.
#[must_use]
pub fn eval_array_length(expr: &Expr) -> Outcome {
    eval(expr)
}

fn eval(expr: &Expr) -> Outcome {
    match &expr.kind {
        ExprKind::Literal(literal) => literal_value(literal),
        ExprKind::Paren(inner) => eval(inner),
        ExprKind::Unary { op, operand } => unary(op.kind, operand),
        ExprKind::Binary { op, left, right } => binary(op.kind, left, right),
        ExprKind::Path(_) | ExprKind::Call { .. } | ExprKind::MethodCall { .. } => {
            Outcome::Deferred
        }
        ExprKind::Cast { .. } => Outcome::Deferred,
        _ => Outcome::Error(ConstError::NotConstant),
    }
}

fn literal_value(literal: &Literal) -> Outcome {
    let Some(LexicalLiteralKind::Int { radix, suffix }) = literal.kind.lexical else {
        return Outcome::Error(ConstError::NotConstant);
    };
    let Some(digits) = int_digits(&literal.kind.text, radix, suffix) else {
        return Outcome::Error(ConstError::NotConstant);
    };
    let digits: String = digits.chars().filter(|ch| *ch != '_').collect();
    if digits.is_empty() {
        return Outcome::Error(ConstError::NotConstant);
    }
    match i128::from_str_radix(&digits, radix.base()) {
        Ok(value) => Outcome::Value(value),
        Err(_) => Outcome::Error(ConstError::Overflow),
    }
}

fn int_digits(
    text: &str,
    radix: coralc_lexer::token::Radix,
    suffix: Option<IntSuffix>,
) -> Option<&str> {
    let text = match suffix {
        Some(suffix) => text.strip_suffix(suffix.as_str())?,
        None => text,
    };
    let prefix = radix.prefix();
    text.strip_prefix(prefix)
}

fn unary(op: UnaryOpKind, operand: &Expr) -> Outcome {
    match op {
        UnaryOpKind::Neg => match eval(operand) {
            Outcome::Value(value) => match value.checked_neg() {
                Some(value) => Outcome::Value(value),
                None => Outcome::Error(ConstError::Overflow),
            },
            other => other,
        },
        UnaryOpKind::Not => match eval(operand) {
            Outcome::Value(value) => Outcome::Value(!value),
            other => other,
        },
        UnaryOpKind::Deref | UnaryOpKind::Ref { .. } | UnaryOpKind::Move => {
            Outcome::Error(ConstError::NotConstant)
        }
    }
}

fn binary(op: BinaryOpKind, left: &Expr, right: &Expr) -> Outcome {
    let left = eval(left);
    if let Outcome::Error(error) = left {
        return Outcome::Error(error);
    }
    let right = eval(right);
    if let Outcome::Error(error) = right {
        return Outcome::Error(error);
    }
    let (Outcome::Value(left), Outcome::Value(right)) = (left, right) else {
        return Outcome::Deferred;
    };
    if matches!(op, BinaryOpKind::MatMul) {
        return Outcome::Error(ConstError::NotConstant);
    }
    if matches!(
        op,
        BinaryOpKind::Eq
            | BinaryOpKind::Ne
            | BinaryOpKind::Lt
            | BinaryOpKind::Le
            | BinaryOpKind::Gt
            | BinaryOpKind::Ge
            | BinaryOpKind::And
            | BinaryOpKind::Or
    ) {
        return Outcome::Error(ConstError::NotConstant);
    }
    let value = match op {
        BinaryOpKind::Add => left.checked_add(right),
        BinaryOpKind::Sub => left.checked_sub(right),
        BinaryOpKind::Mul => left.checked_mul(right),
        BinaryOpKind::Div => {
            if right == 0 {
                return Outcome::Error(ConstError::DivisionByZero);
            }
            left.checked_div(right)
        }
        BinaryOpKind::Rem => {
            if right == 0 {
                return Outcome::Error(ConstError::DivisionByZero);
            }
            left.checked_rem(right)
        }
        BinaryOpKind::Pow => {
            let Ok(exponent) = u32::try_from(right) else {
                return Outcome::Error(ConstError::Overflow);
            };
            left.checked_pow(exponent)
        }
        BinaryOpKind::Shl => shift(left, right, true),
        BinaryOpKind::Shr => shift(left, right, false),
        BinaryOpKind::BitAnd => Some(left & right),
        BinaryOpKind::BitXor => Some(left ^ right),
        BinaryOpKind::BitOr => Some(left | right),
        BinaryOpKind::MatMul
        | BinaryOpKind::Eq
        | BinaryOpKind::Ne
        | BinaryOpKind::Lt
        | BinaryOpKind::Le
        | BinaryOpKind::Gt
        | BinaryOpKind::Ge
        | BinaryOpKind::And
        | BinaryOpKind::Or => None,
    };
    match value {
        Some(value) => Outcome::Value(value),
        None => Outcome::Error(ConstError::Overflow),
    }
}

fn shift(value: i128, amount: i128, left: bool) -> Option<i128> {
    let amount = u32::try_from(amount).ok()?;
    if left {
        value.checked_shl(amount)
    } else {
        value.checked_shr(amount)
    }
}
