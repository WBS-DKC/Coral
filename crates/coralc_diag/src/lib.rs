//! Structured, language-neutral diagnostics for the Coral compiler.
//!
//! The compiler core emits [`Diagnostic`] values carrying a stable error code,
//! a stable [`MessageId`], typed arguments and spans. User-facing text is
//! rendered by a [`Localizer`] from JSON locale packs; diagnostic JSON never
//! contains localized prose.
//!
//! `diagnostics/catalog.json` is the single source of truth for message
//! identifiers, argument names/types, severity and owning stage.

pub mod budget;
pub mod catalog;
pub mod diagnostic;
pub mod locale;
pub mod messages;

pub use budget::{DiagnosticBudget, STAGE_DIAGNOSTIC_LIMIT};
pub use catalog::{ArgKind, Catalog, CatalogError, CatalogMessage, DIAGNOSTIC_SCHEMA};
pub use diagnostic::{
    Diagnostic, DiagnosticArg, ErrorCode, Label, MessageId, Note, Provenance, Severity, Suggestion,
    sort_diagnostics,
};
pub use locale::{
    FALLBACK_LOCALE, LocaleError, LocaleMessage, LocalePack, Localizer, RenderedDiagnostic,
    RenderedLabel,
};
