//! Message catalog loading and validation.

use std::collections::BTreeMap;

use serde::Deserialize;
use thiserror::Error;

use crate::diagnostic::{Diagnostic, DiagnosticArg, Severity};

/// Schema name shared by the catalog and locale packs.
pub const DIAGNOSTIC_SCHEMA: &str = "coral-diagnostics-1";

const EMBEDDED_CATALOG: &str = include_str!("../../../diagnostics/catalog.json");

/// Declared type of a diagnostic argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgKind {
    /// Plain text.
    String,
    /// Signed integer.
    Number,
    /// Boolean.
    Bool,
    /// Type name.
    TypeName,
    /// Identifier.
    Ident,
    /// Source span reference.
    Span,
    /// Ordered list.
    List,
}

impl ArgKind {
    fn accepts(self, value: &DiagnosticArg) -> bool {
        matches!(
            (self, value),
            (Self::String, DiagnosticArg::String(_))
                | (Self::Number, DiagnosticArg::Number(_))
                | (Self::Bool, DiagnosticArg::Bool(_))
                | (Self::TypeName, DiagnosticArg::TypeName(_))
                | (Self::Ident, DiagnosticArg::Ident(_))
                | (Self::Span, DiagnosticArg::SpanRef(_))
                | (Self::List, DiagnosticArg::List(_))
        )
    }
}

/// One message catalog entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogMessage {
    /// Stable error classification.
    pub code: String,
    /// Default severity.
    pub severity: Severity,
    /// Compiler stage that owns the message.
    pub stage: String,
    /// Allowed argument names and their types.
    pub args: BTreeMap<String, ArgKind>,
}

/// Complete message catalog.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    /// Schema identifier.
    pub schema: String,
    /// Catalog format version.
    pub catalog_version: u32,
    /// Message entries keyed by stable identifier.
    pub messages: BTreeMap<String, CatalogMessage>,
}

/// Catalog loading or validation failure.
#[derive(Debug, Error)]
pub enum CatalogError {
    /// JSON syntax or shape error.
    #[error("invalid catalog JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// Unsupported schema name.
    #[error("unsupported catalog schema `{0}`")]
    UnsupportedSchema(String),
    /// Catalog version is zero.
    #[error("catalog_version must be at least 1")]
    InvalidVersion,
    /// Error code does not follow the `E-XX-NNN` or `W-XX-NNN` format.
    #[error("invalid error code `{code}` for message `{message_id}`")]
    InvalidCode {
        /// Message that owns the code.
        message_id: String,
        /// Invalid code text.
        code: String,
    },
    /// Message stage is empty.
    #[error("message `{0}` has an empty stage")]
    EmptyStage(String),
    /// Argument name is empty or malformed.
    #[error("message `{message_id}` has an invalid argument name `{name}`")]
    InvalidArgName {
        /// Message that owns the argument.
        message_id: String,
        /// Invalid argument name.
        name: String,
    },
    /// Message identifier is unknown.
    #[error("unknown message identifier `{0}`")]
    UnknownMessage(String),
    /// Diagnostic code disagrees with the catalog.
    #[error("message `{message_id}` uses code `{actual}` but catalog declares `{expected}`")]
    CodeMismatch {
        /// Message identifier.
        message_id: String,
        /// Code declared by the catalog.
        expected: String,
        /// Code carried by the diagnostic.
        actual: String,
    },
    /// Diagnostic severity disagrees with the catalog.
    #[error("message `{message_id}` uses severity {actual:?} but catalog declares {expected:?}")]
    SeverityMismatch {
        /// Message identifier.
        message_id: String,
        /// Severity declared by the catalog.
        expected: Severity,
        /// Severity carried by the diagnostic.
        actual: Severity,
    },
    /// Required argument is missing.
    #[error("message `{message_id}` is missing argument `{name}`")]
    MissingArg {
        /// Message identifier.
        message_id: String,
        /// Missing argument name.
        name: String,
    },
    /// Undeclared argument is present.
    #[error("message `{message_id}` has undeclared argument `{name}`")]
    ExtraArg {
        /// Message identifier.
        message_id: String,
        /// Extra argument name.
        name: String,
    },
    /// Argument value has the wrong type.
    #[error("message `{message_id}` argument `{name}` expects {expected:?} but got {actual:?}")]
    ArgType {
        /// Message identifier.
        message_id: String,
        /// Argument name.
        name: String,
        /// Declared type.
        expected: ArgKind,
        /// Actual value.
        actual: DiagnosticArg,
    },
}

impl Catalog {
    /// Parses a catalog from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError`] when the JSON shape, schema or entries are
    /// invalid.
    pub fn parse(json: &str) -> Result<Self, CatalogError> {
        let catalog: Self = serde_json::from_str(json)?;
        catalog.validate()?;
        Ok(catalog)
    }

    /// Loads the catalog embedded in the compiler binary.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError`] if the embedded data is invalid.
    pub fn embedded() -> Result<Self, CatalogError> {
        Self::parse(EMBEDDED_CATALOG)
    }

    /// Validates schema, version and every entry.
    ///
    /// # Errors
    ///
    /// Returns the first validation failure.
    pub fn validate(&self) -> Result<(), CatalogError> {
        if self.schema != DIAGNOSTIC_SCHEMA {
            return Err(CatalogError::UnsupportedSchema(self.schema.clone()));
        }
        if self.catalog_version == 0 {
            return Err(CatalogError::InvalidVersion);
        }
        for (message_id, message) in &self.messages {
            if !is_valid_diagnostic_code(&message.code) {
                return Err(CatalogError::InvalidCode {
                    message_id: message_id.clone(),
                    code: message.code.clone(),
                });
            }
            if message.stage.trim().is_empty() {
                return Err(CatalogError::EmptyStage(message_id.clone()));
            }
            for name in message.args.keys() {
                if !is_valid_arg_name(name) {
                    return Err(CatalogError::InvalidArgName {
                        message_id: message_id.clone(),
                        name: name.clone(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Returns a message entry.
    #[must_use]
    pub fn message(&self, message_id: &str) -> Option<&CatalogMessage> {
        self.messages.get(message_id)
    }

    /// Validates a diagnostic against its catalog entry.
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError`] when the message is unknown, its code or
    /// severity differs, or arguments are missing, extra or mistyped.
    pub fn validate_diagnostic(&self, diagnostic: &Diagnostic) -> Result<(), CatalogError> {
        let message_id = diagnostic.message_id.as_str();
        let message = self
            .message(message_id)
            .ok_or_else(|| CatalogError::UnknownMessage(message_id.to_owned()))?;
        if message.code != diagnostic.code.as_str() {
            return Err(CatalogError::CodeMismatch {
                message_id: message_id.to_owned(),
                expected: message.code.clone(),
                actual: diagnostic.code.as_str().to_owned(),
            });
        }
        if message.severity != diagnostic.severity {
            return Err(CatalogError::SeverityMismatch {
                message_id: message_id.to_owned(),
                expected: message.severity,
                actual: diagnostic.severity,
            });
        }
        for (name, kind) in &message.args {
            let Some(value) = diagnostic.args.get(name) else {
                return Err(CatalogError::MissingArg {
                    message_id: message_id.to_owned(),
                    name: name.clone(),
                });
            };
            if !kind.accepts(value) {
                return Err(CatalogError::ArgType {
                    message_id: message_id.to_owned(),
                    name: name.clone(),
                    expected: *kind,
                    actual: value.clone(),
                });
            }
        }
        for name in diagnostic.args.keys() {
            if !message.args.contains_key(name) {
                return Err(CatalogError::ExtraArg {
                    message_id: message_id.to_owned(),
                    name: name.clone(),
                });
            }
        }
        Ok(())
    }

    /// Returns all message identifiers in deterministic order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.messages.keys().map(String::as_str)
    }
}

fn is_valid_diagnostic_code(code: &str) -> bool {
    let Some(rest) = code.strip_prefix("E-").or_else(|| code.strip_prefix("W-")) else {
        return false;
    };
    let Some((category, number)) = rest.rsplit_once('-') else {
        return false;
    };
    (2..=4).contains(&category.len())
        && category.bytes().all(|byte| byte.is_ascii_uppercase())
        && number.len() == 3
        && number.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_valid_arg_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    match bytes.next() {
        Some(byte) if byte.is_ascii_lowercase() => {}
        _ => return false,
    }
    bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use coralc_span::{FileId, Span};

    use super::*;
    use crate::messages;

    #[test]
    fn embedded_catalog_is_valid() {
        let catalog = Catalog::embedded().expect("embedded catalog");
        assert_eq!(catalog.schema, DIAGNOSTIC_SCHEMA);
        assert!(catalog.catalog_version >= 1);
        for id in messages::ALL_MESSAGE_IDS {
            assert!(catalog.message(id).is_some(), "missing catalog entry {id}");
        }
    }

    #[test]
    fn validates_argument_types_and_names() {
        let catalog = Catalog::embedded().expect("embedded catalog");
        let diagnostic = Diagnostic::error(
            messages::LEX_CODE,
            messages::LEX_INVALID_UTF8,
            Span::new(FileId::new(0), 0, 1),
        )
        .with_arg("offset", 3_i64);
        catalog
            .validate_diagnostic(&diagnostic)
            .expect("valid diagnostic");

        let missing = Diagnostic::error(
            messages::LEX_CODE,
            messages::LEX_INVALID_UTF8,
            Span::new(FileId::new(0), 0, 1),
        );
        assert!(matches!(
            catalog.validate_diagnostic(&missing),
            Err(CatalogError::MissingArg { .. })
        ));

        let extra = diagnostic.clone().with_arg("unexpected", "value");
        assert!(matches!(
            catalog.validate_diagnostic(&extra),
            Err(CatalogError::ExtraArg { .. })
        ));
    }

    #[test]
    fn rejects_bad_schema_and_codes() {
        let bad_schema = r#"{
            "schema": "other",
            "catalog_version": 1,
            "messages": {}
        }"#;
        assert!(matches!(
            Catalog::parse(bad_schema),
            Err(CatalogError::UnsupportedSchema(_))
        ));

        let bad_code = r#"{
            "schema": "coral-diagnostics-1",
            "catalog_version": 1,
            "messages": {
                "x.y": {
                    "code": "E-X-1",
                    "severity": "error",
                    "stage": "lexer",
                    "args": {}
                }
            }
        }"#;
        assert!(matches!(
            Catalog::parse(bad_code),
            Err(CatalogError::InvalidCode { .. })
        ));
    }
}
