//! Three-valued tag states and their lattice operations.
//!
//! One abstract state `σ = (α, τ, H)` tracks the guarantee atoms `α`, the
//! taint atoms `τ` and the must facts `H` of one place
//! (`Coral_标签系统规格.md` §4.1, §5). Joins implement §5.3, deep copies
//! implement §6.2, and `verdict` reduces every judgement to a satisfiability
//! question over `base(σ) ∧ H`.

use std::collections::{BTreeMap, BTreeSet};

use crate::formula::{self, Formula, Verdict};
use crate::index::{TagClass, TagIndex};

/// Three-valued truth of a guarantee atom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Truth {
    /// The atom definitely holds.
    Yes,
    /// The atom definitely does not hold.
    No,
    /// Knowledge is insufficient or the guarantee was invalidated.
    Unknown,
}

/// Abstract tag state of one tracked place.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagState {
    atoms: BTreeMap<String, Truth>,
    taints: BTreeMap<String, bool>,
    facts: BTreeSet<Formula>,
}

impl TagState {
    /// Returns the default state of a newly constructed value: every
    /// guarantee atom is unknown, taints are definitely absent and no facts
    /// are known (§6.1).
    #[must_use]
    pub fn fresh(index: &TagIndex) -> Self {
        let mut state = Self::default();
        for (name, info) in index.atoms() {
            match info.class {
                TagClass::Guarantee => {
                    state.atoms.insert(name.to_owned(), Truth::Unknown);
                }
                TagClass::Taint => {
                    state.taints.insert(name.to_owned(), false);
                }
            }
        }
        state
    }

    /// Returns the entry state of a parameter with the given expanded
    /// requirements (§7.1): requirements become facts, their literals set the
    /// atoms, other guarantee atoms stay unknown and other taints are
    /// conservatively assumed present unless `tainted` is `false`.
    #[must_use]
    pub fn entry(index: &TagIndex, requirements: &[Formula], tainted: bool) -> Self {
        let mut state = Self::fresh(index);
        if tainted {
            state.set_all_taints(index, true);
        }
        for requirement in requirements {
            state.add_fact(requirement.clone());
            state.apply_literals(requirement, index);
        }
        state
    }

    /// Returns the truth of one guarantee atom.
    #[must_use]
    pub fn truth(&self, name: &str) -> Truth {
        self.atoms.get(name).copied().unwrap_or(Truth::Unknown)
    }

    /// Returns the may-taint of one taint atom.
    #[must_use]
    pub fn taint(&self, name: &str) -> bool {
        self.taints.get(name).copied().unwrap_or(false)
    }

    /// Returns the known facts.
    #[must_use]
    pub fn facts(&self) -> &BTreeSet<Formula> {
        &self.facts
    }

    /// Adds a fact to `H`.
    pub fn add_fact(&mut self, fact: Formula) {
        self.facts.insert(fact);
    }

    /// Extends `H` with every fact.
    pub fn extend_facts(&mut self, facts: &BTreeSet<Formula>) {
        self.facts.extend(facts.iter().cloned());
    }

    /// Replaces `H` with the given facts.
    pub fn set_facts(&mut self, facts: BTreeSet<Formula>) {
        self.facts = facts;
    }

    /// Sets every taint atom.
    pub fn set_all_taints(&mut self, index: &TagIndex, tainted: bool) {
        for (name, info) in index.atoms() {
            if info.class == TagClass::Taint {
                self.taints.insert(name.to_owned(), tainted);
            }
        }
    }

    /// Forces a guarantee atom to a definite truth (§6.1 constructor
    /// inference); taint atoms are ignored here.
    pub fn force_atom(&mut self, index: &TagIndex, name: &str, truth: Truth) {
        if index
            .atom(name)
            .is_some_and(|info| info.class == TagClass::Guarantee)
        {
            self.atoms.insert(name.to_owned(), truth);
        }
    }

    /// Sets one atom to a definite truth through a literal.
    fn set_atom(&mut self, index: &TagIndex, name: &str, positive: bool) {
        match index.atom(name) {
            Some(info) if info.class == TagClass::Guarantee => {
                let truth = if positive { Truth::Yes } else { Truth::No };
                self.atoms.insert(name.to_owned(), truth);
            }
            Some(_) => {
                // Taint literals set the may-taint value directly; a `¬dirty`
                // literal is a definite clean claim (§4.5, §6.4).
                self.taints.insert(name.to_owned(), positive);
            }
            None => {}
        }
    }

    /// Sets the atoms named by a literal conjunction of `formula`.
    pub fn apply_literals(&mut self, formula: &Formula, index: &TagIndex) {
        if let Some(literals) = formula.literal_conjuncts() {
            for (name, positive) in literals {
                self.set_atom(index, &name, positive);
            }
        }
    }

    /// Joins two states along a control-flow edge (§5.3): guarantee atoms
    /// agree or become unknown, taints take the union and facts intersect.
    #[must_use]
    pub fn join(&self, other: &Self, index: &TagIndex) -> Self {
        let mut atoms = BTreeMap::new();
        for (name, info) in index.atoms() {
            if info.class != TagClass::Guarantee {
                continue;
            }
            let left = self.truth(name);
            let right = other.truth(name);
            let truth = if left == right { left } else { Truth::Unknown };
            atoms.insert(name.to_owned(), truth);
        }
        let mut taints = BTreeMap::new();
        for (name, info) in index.atoms() {
            if info.class == TagClass::Taint {
                taints.insert(name.to_owned(), self.taint(name) || other.taint(name));
            }
        }
        let facts: BTreeSet<Formula> = self.facts.intersection(&other.facts).cloned().collect();
        Self {
            atoms,
            taints,
            facts,
        }
    }

    /// Returns whether two states are equal on every tracked atom and fact.
    #[must_use]
    pub fn same_as(&self, other: &Self) -> bool {
        self == other
    }

    /// Returns the deep-copy state (§6.2): only infectious guarantee atoms
    /// survive, taints are copied and facts mentioning non-infectious
    /// guarantee atoms are dropped.
    #[must_use]
    pub fn deep_copy(&self, index: &TagIndex) -> Self {
        let mut state = self.clone();
        for (name, info) in index.atoms() {
            if info.class == TagClass::Guarantee && !info.infectious {
                state.atoms.insert(name.to_owned(), Truth::Unknown);
            }
        }
        state
            .facts
            .retain(|fact| !mentions_non_infectious(fact, index));
        state
    }

    /// Returns the moved state: every component transfers unchanged.
    #[must_use]
    pub fn moved(&self) -> Self {
        self.clone()
    }

    /// Applies the default effect of a `&mut` borrow without a matching
    /// contract (§6.4): fragile guarantee atoms become unknown, stable atoms
    /// stay, taints are sticky and facts are cleared.
    pub fn apply_mut_default(&mut self, index: &TagIndex) {
        for (name, info) in index.atoms() {
            if info.class == TagClass::Guarantee && info.fragile {
                self.atoms.insert(name.to_owned(), Truth::Unknown);
            }
        }
        self.facts.clear();
    }

    /// Applies a container write (§6.5): fragile guarantee atoms become
    /// unknown, taints join the source, stable atoms stay and facts clear.
    pub fn apply_write(&mut self, source_taints: &Self, index: &TagIndex) {
        self.apply_mut_default(index);
        for (name, info) in index.atoms() {
            if info.class == TagClass::Taint {
                let joined = self.taint(name) || source_taints.taint(name);
                self.taints.insert(name.to_owned(), joined);
            }
        }
    }

    /// Joins the taints of `other` into this state without touching
    /// guarantees or facts.
    pub fn join_taints(&mut self, other: &Self, index: &TagIndex) {
        for (name, info) in index.atoms() {
            if info.class == TagClass::Taint {
                let joined = self.taint(name) || other.taint(name);
                self.taints.insert(name.to_owned(), joined);
            }
        }
    }

    /// Sets the guarantee atoms named by `formula` literals and overrides
    /// taint atoms with the formula's literals; other fragile atoms become
    /// unknown. Used by `ensures` effects (§6.4 step two).
    pub fn apply_ensures(&mut self, formula: &Formula, index: &TagIndex) {
        self.apply_mut_default(index);
        self.apply_literals(formula, index);
        self.facts.insert(formula.clone());
    }

    /// Builds the base facts of the state (§4.2).
    #[must_use]
    pub fn base(&self, index: &TagIndex) -> Formula {
        let mut base = Formula::True;
        for (name, info) in index.atoms() {
            match info.class {
                TagClass::Guarantee => match self.truth(name) {
                    Truth::Yes => base = base.and(Formula::atom(name)),
                    Truth::No => base = base.and(!Formula::atom(name)),
                    Truth::Unknown => {}
                },
                TagClass::Taint => {
                    let atom = Formula::atom(name);
                    base = base.and(if self.taint(name) { atom } else { !atom });
                }
            }
        }
        base
    }

    /// Builds the `trust` consistency basis (§4.5): guarantee literals and
    /// definite-clean taints only. May-taints are excluded because a
    /// programmer claim may legitimately refine them.
    fn trust_base(&self, index: &TagIndex) -> Formula {
        let mut base = Formula::True;
        for (name, info) in index.atoms() {
            match info.class {
                TagClass::Guarantee => match self.truth(name) {
                    Truth::Yes => base = base.and(Formula::atom(name)),
                    Truth::No => base = base.and(!Formula::atom(name)),
                    Truth::Unknown => {}
                },
                TagClass::Taint => {
                    if !self.taint(name) {
                        base = base.and(!Formula::atom(name));
                    }
                }
            }
        }
        base
    }

    /// Returns whether trusting `formula` keeps the knowledge base
    /// satisfiable (`E-TAG-013` when not).
    #[must_use]
    pub fn trust_consistent(&self, formula: &Formula, index: &TagIndex) -> bool {
        let knowledge = formula::knowledge(&self.trust_base(index), &self.facts);
        formula::is_sat(&knowledge.and(formula.clone())) != formula::Sat::Unsat
    }

    /// Decides `phi` under this state (§4.3).
    #[must_use]
    pub fn verdict(&self, phi: &Formula, index: &TagIndex) -> Verdict {
        formula::verdict(&self.base(index), &self.facts, phi)
    }

    /// Renders the state for the tag-state report.
    #[must_use]
    pub fn render(&self, index: &TagIndex) -> String {
        let mut atoms = Vec::new();
        let mut taints = Vec::new();
        for (name, info) in index.atoms() {
            match info.class {
                TagClass::Guarantee => {
                    let symbol = match self.truth(name) {
                        Truth::Yes => "+",
                        Truth::No => "-",
                        Truth::Unknown => "?",
                    };
                    atoms.push(format!("{name}={symbol}"));
                }
                TagClass::Taint => {
                    taints.push(format!(
                        "{name}={}",
                        if self.taint(name) { "+" } else { "-" }
                    ));
                }
            }
        }
        let mut facts: Vec<String> = self.facts.iter().map(Formula::render).collect();
        facts.sort();
        format!(
            "α[{}] τ[{}] H{{{}}}",
            atoms.join(" "),
            taints.join(" "),
            facts.join(", ")
        )
    }
}

/// Returns whether the formula mentions a non-infectious guarantee atom.
fn mentions_non_infectious(fact: &Formula, index: &TagIndex) -> bool {
    fact.atoms().iter().any(|name| {
        index
            .atom(name)
            .is_some_and(|info| info.class == TagClass::Guarantee && !info.infectious)
    })
}

#[cfg(test)]
mod tests {
    use coralc_span::SourceMap;

    use super::*;
    use crate::test_support::parse_crate;

    fn index_of(source_text: &str) -> TagIndex {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", source_text);
        let source = map.file(id).expect("registered file");
        let krate = parse_crate(source);
        let (index, diagnostics) = TagIndex::build(&krate);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        index
    }

    fn atom(name: &str) -> Formula {
        Formula::atom(name)
    }

    #[test]
    fn fresh_states_are_unknown_and_clean() {
        let index = index_of("fn main() {}");
        let state = TagState::fresh(&index);
        assert_eq!(state.truth("ascending"), Truth::Unknown);
        assert!(!state.taint("dirty"));
        assert_eq!(state.verdict(&atom("dirty"), &index), Verdict::False);
        assert_eq!(state.verdict(&!atom("dirty"), &index), Verdict::True);
    }

    #[test]
    fn joins_keep_agreement_and_intersect_facts() {
        let index = index_of("fn main() {}");
        let mut left = TagState::fresh(&index);
        left.atoms.insert("ascending".to_owned(), Truth::Yes);
        left.add_fact(atom("ascending"));
        let mut right = TagState::fresh(&index);
        right.atoms.insert("ascending".to_owned(), Truth::Yes);
        let joined = left.join(&right, &index);
        assert_eq!(joined.truth("ascending"), Truth::Yes);
        assert!(joined.facts().is_empty(), "facts intersect to empty");

        let mut other = TagState::fresh(&index);
        other.atoms.insert("ascending".to_owned(), Truth::No);
        let joined = left.join(&other, &index);
        assert_eq!(joined.truth("ascending"), Truth::Unknown);
    }

    #[test]
    fn taint_joins_take_the_union() {
        let index = index_of("fn main() {}");
        let mut left = TagState::fresh(&index);
        let mut right = TagState::fresh(&index);
        right.taints.insert("dirty".to_owned(), true);
        let joined = left.join(&right, &index);
        assert!(joined.taint("dirty"));
        left.taints.insert("dirty".to_owned(), true);
        assert!(left.join(&right, &index).taint("dirty"));
    }

    #[test]
    fn deep_copy_keeps_infectious_atoms_only() {
        let index = index_of("tag aligned; fn main() {}");
        let mut state = TagState::fresh(&index);
        state.atoms.insert("ascending".to_owned(), Truth::Yes);
        state.atoms.insert("aligned".to_owned(), Truth::Yes);
        state.taints.insert("dirty".to_owned(), true);
        state.add_fact(atom("ascending"));
        state.add_fact(atom("aligned"));
        let copy = state.deep_copy(&index);
        assert_eq!(copy.truth("ascending"), Truth::Yes);
        assert_eq!(copy.truth("aligned"), Truth::Unknown);
        assert!(copy.taint("dirty"));
        assert_eq!(
            copy.facts().iter().map(Formula::render).collect::<Vec<_>>(),
            vec!["ascending".to_owned()]
        );
    }

    #[test]
    fn writes_invalidate_fragile_atoms_and_join_taints() {
        let index = index_of("tag aligned; fn main() {}");
        let mut state = TagState::fresh(&index);
        state.atoms.insert("ascending".to_owned(), Truth::Yes);
        state.atoms.insert("aligned".to_owned(), Truth::Yes);
        state.add_fact(atom("ascending"));
        let mut source = TagState::fresh(&index);
        source.taints.insert("dirty".to_owned(), true);
        state.apply_write(&source, &index);
        assert_eq!(state.truth("ascending"), Truth::Unknown);
        assert_eq!(state.truth("aligned"), Truth::Yes);
        assert!(state.taint("dirty"));
        assert!(state.facts().is_empty());
    }

    #[test]
    fn entry_requirements_become_facts_and_literals() {
        let index = index_of("fn main() {}");
        let sorted = index.expand_name("sorted").expect("builtin");
        let state = TagState::entry(&index, std::slice::from_ref(&sorted), true);
        assert!(state.facts().contains(&sorted));
        assert!(
            state.taint("dirty"),
            "taint is assumed without `without dirty`"
        );
        assert_eq!(
            state.verdict(&sorted, &index),
            Verdict::True,
            "disjunctive fact satisfies the requirement"
        );

        let clean = TagState::entry(&index, &[!atom("dirty")], true);
        assert!(!clean.taint("dirty"), "literal syncs the taint");
        let uncleaned = TagState::entry(&index, &[], true);
        assert!(uncleaned.taint("dirty"));
    }

    #[test]
    fn trust_ignores_may_taints() {
        let index = index_of("fn main() {}");
        let mut state = TagState::fresh(&index);
        state.taints.insert("dirty".to_owned(), true);
        assert!(state.trust_consistent(&!atom("dirty"), &index));

        let mut clean = TagState::fresh(&index);
        clean.taints.insert("dirty".to_owned(), false);
        clean.add_fact(!atom("dirty"));
        assert!(
            !clean.trust_consistent(&atom("dirty"), &index),
            "definite-clean facts conflict with a dirty claim"
        );

        let mut ascending = TagState::fresh(&index);
        ascending.atoms.insert("ascending".to_owned(), Truth::No);
        assert!(!ascending.trust_consistent(&atom("ascending"), &index));
        assert!(ascending.trust_consistent(&!atom("ascending"), &index));
    }

    #[test]
    fn ensures_overrides_sticky_taints() {
        let index = index_of("fn main() {}");
        let mut state = TagState::fresh(&index);
        state.taints.insert("dirty".to_owned(), true);
        state.atoms.insert("ascending".to_owned(), Truth::Yes);
        state.apply_ensures(&atom("ascending"), &index);
        assert_eq!(state.truth("ascending"), Truth::Yes);
        assert_eq!(
            state.truth("descending"),
            Truth::Unknown,
            "other fragile atoms clear"
        );
        assert!(state.taint("dirty"), "taint stays sticky");
        assert!(state.facts().contains(&atom("ascending")));

        state.apply_ensures(&!atom("dirty"), &index);
        assert!(!state.taint("dirty"), "taint literal overrides stickiness");
    }

    #[test]
    fn renders_atoms_in_name_order() {
        let index = index_of("tag aligned; fn main() {}");
        let mut state = TagState::fresh(&index);
        state.atoms.insert("ascending".to_owned(), Truth::Yes);
        state.atoms.insert("descending".to_owned(), Truth::No);
        state.taints.insert("dirty".to_owned(), false);
        let rendered = state.render(&index);
        assert_eq!(
            rendered,
            "α[aligned=? ascending=+ descending=-] τ[dirty=-] H{}"
        );
    }

    #[test]
    fn unknown_atoms_are_ignored_by_literals() {
        let index = index_of("fn main() {}");
        let mut state = TagState::fresh(&index);
        state.set_atom(&index, "missing", true);
        assert!(!state.atoms.contains_key("missing"));
    }
}
