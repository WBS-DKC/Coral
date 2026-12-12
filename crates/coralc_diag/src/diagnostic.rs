//! Structured diagnostic values.
//!
//! Diagnostics never contain localized prose. The core carries a stable error
//! code, a stable message identifier, typed arguments and spans; locale packs
//! render the user-facing text later.

use std::collections::BTreeMap;

use coralc_span::Span;
use serde::{Deserialize, Serialize};

/// Severity of a diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Compilation cannot continue successfully.
    Error,
    /// Suspicious code that still compiles.
    Warning,
    /// Informational note.
    Info,
}

/// Declares a `String`-backed identifier with `new`/`as_str` accessors and
/// `From<&str>`/`From<String>` conversions.
///
/// The diagnostic vocabulary keeps several string identifiers (`ErrorCode`,
/// `MessageId`) with one shape; this macro keeps that shape in a single place.
macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Creates the identifier from its value.
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// Returns the identifier as a string slice.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self::new(value)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self::new(value)
            }
        }
    };
}

string_id! {
    /// Stable error classification such as `E-PAR-001`.
    ErrorCode
}

string_id! {
    /// Stable message identifier such as `lex.invalid_escape`.
    MessageId
}

/// Typed argument attached to a diagnostic or a label.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum DiagnosticArg {
    /// Plain text data that is not an identifier.
    String(String),
    /// Signed integer number.
    Number(i64),
    /// Boolean value.
    Bool(bool),
    /// Type name.
    TypeName(String),
    /// Identifier.
    Ident(String),
    /// Reference to another source span.
    SpanRef(Span),
    /// Ordered list of arguments.
    List(Vec<DiagnosticArg>),
}

impl From<&str> for DiagnosticArg {
    fn from(value: &str) -> Self {
        Self::String(value.to_owned())
    }
}

impl From<String> for DiagnosticArg {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<i64> for DiagnosticArg {
    fn from(value: i64) -> Self {
        Self::Number(value)
    }
}

impl From<bool> for DiagnosticArg {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

/// Additional span annotation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Label {
    /// Annotated span.
    pub span: Span,
    /// Message identifier for the label text.
    pub message_id: MessageId,
    /// Arguments for the label message.
    pub args: BTreeMap<String, DiagnosticArg>,
}

/// Standalone note attached to a diagnostic.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// Message identifier for the note text.
    pub message_id: MessageId,
    /// Arguments for the note message.
    pub args: BTreeMap<String, DiagnosticArg>,
}

/// Suggested replacement for a span.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    /// Span replaced by the suggestion.
    pub span: Span,
    /// Replacement text.
    pub replacement: String,
    /// Message identifier describing the suggestion.
    pub message_id: MessageId,
    /// Arguments for the suggestion message.
    pub args: BTreeMap<String, DiagnosticArg>,
}

/// Opaque structured provenance payload.
///
/// Typed tag, borrow, monomorphization and macro traces are introduced in
/// later stages; D0 keeps the field but does not emit provenance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Provenance(pub serde_json::Value);

/// Language-neutral compiler diagnostic.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Stable error classification.
    pub code: ErrorCode,
    /// Stable message identifier.
    pub message_id: MessageId,
    /// Typed message arguments.
    pub args: BTreeMap<String, DiagnosticArg>,
    /// Severity.
    pub severity: Severity,
    /// Main span.
    pub primary_span: Span,
    /// Additional labels.
    pub labels: Vec<Label>,
    /// Notes.
    pub notes: Vec<Note>,
    /// Suggested fixes.
    pub suggestions: Vec<Suggestion>,
    /// Optional structured provenance.
    pub provenance: Option<Provenance>,
}

impl Diagnostic {
    /// Creates a diagnostic with the given classification.
    #[must_use]
    pub fn new(
        code: impl Into<ErrorCode>,
        message_id: impl Into<MessageId>,
        severity: Severity,
        primary_span: Span,
    ) -> Self {
        Self {
            code: code.into(),
            message_id: message_id.into(),
            args: BTreeMap::new(),
            severity,
            primary_span,
            labels: Vec::new(),
            notes: Vec::new(),
            suggestions: Vec::new(),
            provenance: None,
        }
    }

    /// Creates an error diagnostic.
    #[must_use]
    pub fn error(
        code: impl Into<ErrorCode>,
        message_id: impl Into<MessageId>,
        primary_span: Span,
    ) -> Self {
        Self::new(code, message_id, Severity::Error, primary_span)
    }

    /// Adds a typed argument.
    #[must_use]
    pub fn with_arg(mut self, name: impl Into<String>, value: impl Into<DiagnosticArg>) -> Self {
        self.args.insert(name.into(), value.into());
        self
    }

    /// Adds a label.
    #[must_use]
    pub fn with_label(
        mut self,
        span: Span,
        message_id: impl Into<MessageId>,
        args: BTreeMap<String, DiagnosticArg>,
    ) -> Self {
        self.labels.push(Label {
            span,
            message_id: message_id.into(),
            args,
        });
        self
    }

    /// Adds a note.
    #[must_use]
    pub fn with_note(
        mut self,
        message_id: impl Into<MessageId>,
        args: BTreeMap<String, DiagnosticArg>,
    ) -> Self {
        self.notes.push(Note {
            message_id: message_id.into(),
            args,
        });
        self
    }

    /// Adds a suggested replacement.
    #[must_use]
    pub fn with_suggestion(
        mut self,
        span: Span,
        replacement: impl Into<String>,
        message_id: impl Into<MessageId>,
        args: BTreeMap<String, DiagnosticArg>,
    ) -> Self {
        self.suggestions.push(Suggestion {
            span,
            replacement: replacement.into(),
            message_id: message_id.into(),
            args,
        });
        self
    }

    /// Serializes the diagnostic as one JSON line without a trailing newline.
    ///
    /// # Errors
    ///
    /// Returns a serialization error if an argument cannot be encoded.
    pub fn to_json_line(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

/// Stable ordering for diagnostics produced from the same input.
pub fn sort_diagnostics(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(|left, right| {
        left.primary_span
            .file
            .cmp(&right.primary_span.file)
            .then(left.primary_span.start.cmp(&right.primary_span.start))
            .then(left.primary_span.end.cmp(&right.primary_span.end))
            .then(left.code.cmp(&right.code))
            .then(left.message_id.cmp(&right.message_id))
    });
}
