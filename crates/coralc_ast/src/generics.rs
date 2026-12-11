//! Generic parameters, bounds, where clauses and contracts.

use crate::attr::Attribute;
use crate::node::{Ident, Lifetime, Node};
use crate::path::TypePath;
use crate::tags::TagExpr;
use crate::types::Type;

/// Declared generic parameters.
pub type Generics = Node<GenericsKind>;

/// Payload of a [`Generics`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenericsKind {
    /// Parameters in source order.
    pub params: Vec<GenericParam>,
}

/// One generic parameter.
pub type GenericParam = Node<GenericParamKind>;

/// Payload of a [`GenericParam`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenericParamKind {
    /// Lifetime parameter with optional lifetime bounds.
    Lifetime {
        /// Outer attributes.
        attrs: Vec<Attribute>,
        /// Parameter name.
        name: Lifetime,
        /// Bounds after `:`.
        bounds: Vec<Lifetime>,
    },
    /// Type parameter with optional bounds.
    Type {
        /// Outer attributes.
        attrs: Vec<Attribute>,
        /// Parameter name.
        name: Ident,
        /// Bounds after `:`.
        bounds: Option<Bounds>,
    },
    /// Const parameter.
    Const {
        /// Outer attributes.
        attrs: Vec<Attribute>,
        /// Parameter name.
        name: Ident,
        /// Parameter type.
        ty: Type,
    },
}

/// Bound list such as `T: Send + 'a`.
pub type Bounds = Node<BoundsKind>;

/// Payload of a [`Bounds`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundsKind {
    /// Bounds in source order.
    pub bounds: Vec<Bound>,
}

/// One bound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bound {
    /// Lifetime bound.
    Lifetime(Lifetime),
    /// Trait bound, optionally prefixed with `?`.
    Trait {
        /// Whether the bound is written `?Trait`.
        questioned: bool,
        /// Trait path.
        path: TypePath,
    },
}

/// `where` clause.
pub type WhereClause = Node<WhereClauseKind>;

/// Payload of a [`WhereClause`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhereClauseKind {
    /// Predicates in source order.
    pub predicates: Vec<WherePredicate>,
}

/// One `where` predicate.
pub type WherePredicate = Node<WherePredicateKind>;

/// Payload of a [`WherePredicate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WherePredicateKind {
    /// Lifetime predicate such as `'a: 'b + 'c`.
    Lifetime {
        /// Subject lifetime.
        lifetime: Lifetime,
        /// Required lifetimes.
        bounds: Vec<Lifetime>,
    },
    /// Type predicate such as `T: Send`.
    Type {
        /// Subject type.
        ty: Type,
        /// Required bounds.
        bounds: Bounds,
    },
}

/// Function contract.
pub type Contract = Node<ContractKind>;

/// Payload of a [`Contract`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContractKind {
    /// Clauses in source order.
    pub clauses: Vec<Clause>,
}

/// One contract clause.
pub type Clause = Node<ClauseKind>;

/// Payload of a [`Clause`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClauseKind {
    /// Clause keyword.
    pub modifier: ClauseModifier,
    /// Contract items.
    pub items: Vec<ContractItem>,
}

/// Contract clause keyword.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClauseModifier {
    /// `ensures`.
    Ensures,
    /// `preserves`.
    Preserves,
    /// `break` (contract form).
    Break,
}

/// One contract item such as `v: ascending`.
pub type ContractItem = Node<ContractItemKind>;

/// Payload of a [`ContractItem`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContractItemKind {
    /// Parameter name or `self`.
    pub target: ContractTarget,
    /// Required tag expression.
    pub tag: TagExpr,
}

/// Target of a contract item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContractTarget {
    /// Named parameter.
    Ident(Ident),
    /// Receiver `self`.
    SelfValue,
}
