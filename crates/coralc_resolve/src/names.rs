//! Namespaces, visibility classes and Unicode-normalized name comparison.
//!
//! Identifiers are compared after NFC normalization, so visually identical
//! spellings that differ only in composition collide deterministically.

use coralc_ast::attr::{Restriction, Visibility};
use unicode_normalization::UnicodeNormalization;

/// Module-level namespace of a definition.
///
/// Lifetimes and labels are not module-level names and are checked together
/// with bodies during type checking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Namespace {
    /// Types, modules and traits.
    Type,
    /// Functions, procedures, constants and statics.
    Value,
    /// Declarative macros.
    Macro,
    /// Compile-time tags.
    Tag,
}

impl Namespace {
    /// All namespaces in diagnostic order.
    pub const ALL: [Namespace; 4] = [
        Namespace::Type,
        Namespace::Value,
        Namespace::Macro,
        Namespace::Tag,
    ];

    /// Lower-case name used in diagnostics and metadata.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Namespace::Type => "type",
            Namespace::Value => "value",
            Namespace::Macro => "macro",
            Namespace::Tag => "tag",
        }
    }
}

/// Effective visibility of a definition or import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisibilityClass {
    /// `pub`
    Public,
    /// `pub(crate)`
    Crate,
    /// `pub(super)`
    Super,
    /// `pub(self)`
    SelfOnly,
    /// No visibility qualifier.
    Private,
}

impl VisibilityClass {
    /// Derives the effective visibility of an item.
    #[must_use]
    pub fn from_visibility(visibility: Option<&Visibility>) -> Self {
        match visibility {
            None => Self::Private,
            Some(visibility) => match visibility.kind.restriction {
                None => Self::Public,
                Some(Restriction::Crate) => Self::Crate,
                Some(Restriction::Super) => Self::Super,
                Some(Restriction::SelfValue) => Self::SelfOnly,
            },
        }
    }

    /// Returns whether an item defined in `def_module` is visible from
    /// `from_module`. Module paths use source spelling and are compared with
    /// normalized child keys by the caller.
    #[must_use]
    pub fn visible_from(self, def_module: &[String], from_module: &[String]) -> bool {
        match self {
            Self::Public | Self::Crate => true,
            Self::Super => {
                let parent_len = def_module.len().saturating_sub(1);
                from_module.len() >= parent_len
                    && from_module.get(..parent_len) == def_module.get(..parent_len)
            }
            Self::SelfOnly | Self::Private => {
                from_module.len() >= def_module.len()
                    && from_module.get(..def_module.len()) == def_module.get(..def_module.len())
            }
        }
    }
}

/// Normalizes an identifier for comparison.
pub(crate) fn normalize(name: &str) -> String {
    name.nfc().collect()
}
