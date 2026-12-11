//! Propositional formulas over tag atoms.
//!
//! The tag system reduces every judgement to satisfiability questions over
//! boolean combinations of atoms (`Coral_标签系统规格.md` §4). Formulas are
//! kept canonical enough for set operations (`H` is a set of formulas) and
//! are decided by a small deterministic DPLL solver with a step budget; an
//! exhausted budget reports [`Sat::Unknown`], which callers treat as "too
//! hard to prove" rather than as an error of the program.

use std::collections::BTreeMap;
use std::collections::BTreeSet;

/// Canonical propositional formula.
///
/// `And` and `Or` carry at least two distinct, sorted operands; constants
/// are folded by the smart constructors, so no direct construction is
/// needed. `Not` may wrap compounds; the solver pushes negations inwards
/// before deciding.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Formula {
    /// Constant truth.
    True,
    /// Constant falsity.
    False,
    /// Atomic tag name.
    Atom(String),
    /// Logical negation.
    Not(Box<Formula>),
    /// Conjunction of distinct sorted operands.
    And(Vec<Formula>),
    /// Disjunction of distinct sorted operands.
    Or(Vec<Formula>),
}

/// Three-valued outcome of a [`verdict`] query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The formula is provably true under the state.
    True,
    /// The formula is provably false under the state.
    False,
    /// Neither direction is provable.
    Unknown,
}

/// Outcome of a satisfiability query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sat {
    /// A model was found.
    Sat,
    /// No model exists.
    Unsat,
    /// The solver budget was exhausted.
    Unknown,
}

/// Solver step budget; exhaustion yields [`Sat::Unknown`].
const STEP_BUDGET: u32 = 20_000;

impl std::ops::Not for Formula {
    type Output = Self;

    /// Negates the formula, folding constants and double negations.
    fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Not(inner) => *inner,
            other => Self::Not(Box::new(other)),
        }
    }
}

impl Formula {
    /// Builds an atomic formula.
    #[must_use]
    pub fn atom(name: impl Into<String>) -> Self {
        Self::Atom(name.into())
    }

    /// Conjoins two formulas with constant folding, flattening and dedup.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        Self::combine(vec![self, other], true)
    }

    /// Disjoins two formulas with constant folding, flattening and dedup.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        Self::combine(vec![self, other], false)
    }

    fn combine(operands: Vec<Self>, conjunction: bool) -> Self {
        let (identity, absorbing) = if conjunction {
            (Self::True, Self::False)
        } else {
            (Self::False, Self::True)
        };
        let mut flattened = Vec::new();
        let mut stack = operands;
        while let Some(operand) = stack.pop() {
            match (conjunction, operand) {
                (true, Self::And(items)) | (false, Self::Or(items)) => stack.extend(items),
                (_, other) => flattened.push(other),
            }
        }
        let mut kept = Vec::new();
        for operand in flattened {
            if operand == absorbing {
                return absorbing;
            }
            if operand != identity {
                kept.push(operand);
            }
        }
        kept.sort();
        kept.dedup();
        match kept.len() {
            0 => identity,
            1 => kept.pop().expect("one operand"),
            _ => {
                if conjunction {
                    Self::And(kept)
                } else {
                    Self::Or(kept)
                }
            }
        }
    }

    /// Collects every atom mentioned by the formula.
    #[must_use]
    pub fn atoms(&self) -> BTreeSet<&str> {
        let mut out = BTreeSet::new();
        self.collect_atoms(&mut out);
        out
    }

    fn collect_atoms<'a>(&'a self, out: &mut BTreeSet<&'a str>) {
        match self {
            Self::Atom(name) => {
                out.insert(name);
            }
            Self::Not(inner) => inner.collect_atoms(out),
            Self::And(items) | Self::Or(items) => {
                for item in items {
                    item.collect_atoms(out);
                }
            }
            Self::True | Self::False => {}
        }
    }

    /// Interprets the formula as a conjunction of literals.
    ///
    /// Returns one `(atom, positive)` pair per conjunct, or `None` when the
    /// formula is not a literal conjunction.
    #[must_use]
    pub fn literal_conjuncts(&self) -> Option<Vec<(String, bool)>> {
        match self {
            Self::True => Some(Vec::new()),
            Self::Atom(name) => Some(vec![(name.clone(), true)]),
            Self::Not(inner) => match inner.as_ref() {
                Self::Atom(name) => Some(vec![(name.clone(), false)]),
                _ => None,
            },
            Self::And(items) => {
                let mut out = Vec::new();
                for item in items {
                    out.extend(item.literal_conjuncts()?);
                }
                Some(out)
            }
            Self::False | Self::Or(_) => None,
        }
    }

    /// Interprets the negation of the formula as a conjunction of literals.
    ///
    /// Used by `break` clauses: `¬φ` must decompose into literals before the
    /// analysis may set definite atom states (`Coral_标签系统规格.md` §6.4).
    #[must_use]
    pub fn negated_literal_conjuncts(&self) -> Option<Vec<(String, bool)>> {
        match to_nnf(self, true) {
            Self::False => None,
            negated => negated.literal_conjuncts(),
        }
    }

    /// Renders the formula in source-like infix notation.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            Self::True => "true".to_owned(),
            Self::False => "false".to_owned(),
            Self::Atom(name) => name.clone(),
            Self::Not(inner) => format!("!{}", inner.render_prec(3)),
            Self::And(items) => Self::render_items(items, " & ", 2),
            Self::Or(items) => Self::render_items(items, " | ", 1),
        }
    }

    fn render_prec(&self, parent: u8) -> String {
        let prec = match self {
            Self::And(_) => 2,
            Self::Or(_) => 1,
            _ => 3,
        };
        let text = self.render();
        if prec < parent {
            format!("({text})")
        } else {
            text
        }
    }

    fn render_items(items: &[Self], separator: &str, prec: u8) -> String {
        let parts: Vec<String> = items.iter().map(|item| item.render_prec(prec)).collect();
        parts.join(separator)
    }
}

/// Pushes negations to the atoms; `negated` selects the dual formula.
fn to_nnf(formula: &Formula, negated: bool) -> Formula {
    match formula {
        Formula::True => {
            if negated {
                Formula::False
            } else {
                Formula::True
            }
        }
        Formula::False => {
            if negated {
                Formula::True
            } else {
                Formula::False
            }
        }
        Formula::Atom(name) => {
            let atom = Formula::atom(name.clone());
            if negated { !atom } else { atom }
        }
        Formula::Not(inner) => to_nnf(inner, !negated),
        Formula::And(items) => {
            let parts: Vec<Formula> = items.iter().map(|item| to_nnf(item, negated)).collect();
            Formula::combine(parts, !negated)
        }
        Formula::Or(items) => {
            let parts: Vec<Formula> = items.iter().map(|item| to_nnf(item, negated)).collect();
            Formula::combine(parts, negated)
        }
    }
}

/// Decides satisfiability of a formula.
#[must_use]
pub fn is_sat(formula: &Formula) -> Sat {
    let nnf = to_nnf(formula, false);
    let mut solver = Solver {
        steps: STEP_BUDGET,
        assignment: BTreeMap::new(),
    };
    solver.solve(&nnf)
}

struct Solver {
    steps: u32,
    assignment: BTreeMap<String, bool>,
}

impl Solver {
    fn solve(&mut self, formula: &Formula) -> Sat {
        match self.evaluate(formula) {
            Some(true) => Sat::Sat,
            Some(false) => Sat::Unsat,
            None => {
                if self.steps == 0 {
                    return Sat::Unknown;
                }
                let Some(atom) = pick_unassigned(formula, &self.assignment) else {
                    return Sat::Unknown;
                };
                for value in [true, false] {
                    self.assignment.insert(atom.clone(), value);
                    let outcome = self.solve(formula);
                    self.assignment.remove(&atom);
                    match outcome {
                        Sat::Unsat => {}
                        other => return other,
                    }
                }
                Sat::Unsat
            }
        }
    }

    /// Three-valued evaluation under the current partial assignment.
    fn evaluate(&mut self, formula: &Formula) -> Option<bool> {
        if self.steps == 0 {
            return None;
        }
        self.steps -= 1;
        match formula {
            Formula::True => Some(true),
            Formula::False => Some(false),
            Formula::Atom(name) => self.assignment.get(name).copied(),
            Formula::Not(inner) => match inner.as_ref() {
                Formula::Atom(name) => self.assignment.get(name).map(|value| !value),
                _ => None,
            },
            Formula::And(items) => {
                let mut result = Some(true);
                for item in items {
                    match self.evaluate(item) {
                        Some(false) => return Some(false),
                        Some(true) => {}
                        None => result = None,
                    }
                }
                result
            }
            Formula::Or(items) => {
                let mut result = Some(false);
                for item in items {
                    match self.evaluate(item) {
                        Some(true) => return Some(true),
                        Some(false) => {}
                        None => result = None,
                    }
                }
                result
            }
        }
    }
}

fn pick_unassigned(formula: &Formula, assignment: &BTreeMap<String, bool>) -> Option<String> {
    match formula {
        Formula::Atom(name) => {
            if assignment.contains_key(name) {
                None
            } else {
                Some(name.clone())
            }
        }
        Formula::Not(inner) => pick_unassigned(inner, assignment),
        Formula::And(items) | Formula::Or(items) => items
            .iter()
            .find_map(|item| pick_unassigned(item, assignment)),
        Formula::True | Formula::False => None,
    }
}

/// Conjunction of the base facts and every known fact.
#[must_use]
pub fn knowledge(base: &Formula, facts: &BTreeSet<Formula>) -> Formula {
    let mut result = base.clone();
    for fact in facts {
        result = result.and(fact.clone());
    }
    result
}

/// Three-valued judgement of `phi` under `(base, facts)`.
#[must_use]
pub fn verdict(base: &Formula, facts: &BTreeSet<Formula>, phi: &Formula) -> Verdict {
    let knowledge = knowledge(base, facts);
    if is_sat(&knowledge.clone().and(!phi.clone())) == Sat::Unsat {
        return Verdict::True;
    }
    if is_sat(&knowledge.and(phi.clone())) == Sat::Unsat {
        return Verdict::False;
    }
    Verdict::Unknown
}

/// Checks that the knowledge base is satisfiable.
///
/// Unsatisfiable knowledge is a contradiction introduced by `trust` or
/// clashing contracts (`E-TAG-013`).
#[must_use]
pub fn consistent(base: &Formula, facts: &BTreeSet<Formula>) -> bool {
    is_sat(&knowledge(base, facts)) != Sat::Unsat
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[Formula]) -> BTreeSet<Formula> {
        items.iter().cloned().collect()
    }

    #[test]
    fn folds_constants_and_duplicates() {
        let a = Formula::atom("a");
        assert_eq!(a.clone().and(Formula::True), a);
        assert_eq!(a.clone().and(Formula::False), Formula::False);
        assert_eq!(a.clone().and(a.clone()), a);
        assert_eq!(a.clone().or(a.clone()), a);
    }

    #[test]
    fn orders_operands_canonically() {
        let a = Formula::atom("a");
        let b = Formula::atom("b");
        assert_eq!(a.clone().and(b.clone()), b.clone().and(a.clone()));
        assert_eq!(a.clone().or(b.clone()), b.or(a));
    }

    #[test]
    fn decides_tautologies_and_contradictions() {
        let a = Formula::atom("a");
        assert_eq!(is_sat(&a.clone().and(!a.clone())), Sat::Unsat);
        assert_eq!(is_sat(&a.clone().or(!a.clone())), Sat::Sat);
        let knowledge = a.clone().and(Formula::atom("b"));
        assert_eq!(
            is_sat(&knowledge.and(!a.clone())),
            Sat::Unsat,
            "knowledge implies its conjuncts"
        );
    }

    #[test]
    fn judges_three_way() {
        let ascending = Formula::atom("ascending");
        let descending = Formula::atom("descending");
        let sorted = ascending.clone().or(descending.clone());

        let base = ascending.clone().and(!descending.clone());
        assert_eq!(verdict(&base, &BTreeSet::new(), &sorted), Verdict::True);
        assert_eq!(
            verdict(&base, &BTreeSet::new(), &Formula::atom("descending")),
            Verdict::False
        );

        let unordered = (!ascending.clone()).and(!descending.clone());
        assert_eq!(
            verdict(&unordered, &BTreeSet::new(), &sorted),
            Verdict::False
        );

        assert_eq!(
            verdict(&Formula::True, &BTreeSet::new(), &sorted),
            Verdict::Unknown
        );
    }

    #[test]
    fn facts_satisfy_disjunctions() {
        let ascending = Formula::atom("ascending");
        let descending = Formula::atom("descending");
        let sorted = ascending.or(descending);
        let facts = set(std::slice::from_ref(&sorted));
        assert_eq!(verdict(&Formula::True, &facts, &sorted), Verdict::True);
    }

    #[test]
    fn extracts_literal_conjuncts() {
        let a = Formula::atom("a");
        let b = Formula::atom("b");
        let conjunction = a.clone().and(!b.clone());
        assert_eq!(
            conjunction.literal_conjuncts(),
            Some(vec![("a".to_owned(), true), ("b".to_owned(), false)])
        );
        let disjunction = a.or(b);
        assert_eq!(disjunction.literal_conjuncts(), None);
        assert_eq!(
            disjunction.negated_literal_conjuncts(),
            Some(vec![("a".to_owned(), false), ("b".to_owned(), false)])
        );
        assert_eq!(Formula::True.negated_literal_conjuncts(), None);
    }

    #[test]
    fn detects_inconsistent_knowledge() {
        let a = Formula::atom("a");
        let base = a.clone();
        assert!(!consistent(&base, &set(&[!a.clone()])));
        assert!(consistent(&base, &set(&[a])));
    }

    #[test]
    fn renders_infix() {
        let a = Formula::atom("a");
        let b = Formula::atom("b");
        let c = Formula::atom("c");
        assert_eq!(a.clone().and(b.clone()).or(c.clone()).render(), "c | a & b");
        assert_eq!(a.and(b.or(c)).render(), "a & (b | c)");
        assert_eq!((!Formula::atom("dirty")).render(), "!dirty");
    }
}
