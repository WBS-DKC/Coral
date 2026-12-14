//! Locale packs and rendering of structured diagnostics.

use std::collections::{BTreeMap, BTreeSet};

use coralc_span::Span;
use serde::Deserialize;
use thiserror::Error;

use crate::catalog::{Catalog, CatalogError, DIAGNOSTIC_SCHEMA};
use crate::diagnostic::{Diagnostic, DiagnosticArg, Severity};

const EN_US_PACK: &str = include_str!("../../../share/coral/locales/en-US.json");
const ZH_CN_PACK: &str = include_str!("../../../share/coral/locales/zh-CN.json");

/// Locale used when a requested translation is unavailable.
pub const FALLBACK_LOCALE: &str = "en-US";

/// One localized message.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocaleMessage {
    /// Template text with `{argument}` placeholders.
    pub text: String,
    /// Optional named notes.
    #[serde(default)]
    pub notes: BTreeMap<String, String>,
    /// Optional named suggestions.
    #[serde(default)]
    pub suggestions: BTreeMap<String, String>,
}

/// One locale pack.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalePack {
    /// Schema identifier.
    pub schema: String,
    /// Locale tag such as `en-US`.
    pub locale: String,
    /// Messages keyed by stable message identifier.
    pub messages: BTreeMap<String, LocaleMessage>,
}

/// Locale pack loading or validation failure.
#[derive(Debug, Error)]
pub enum LocaleError {
    /// JSON syntax or shape error.
    #[error("invalid locale JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// Catalog error.
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    /// Unsupported schema name.
    #[error("unsupported locale schema `{0}`")]
    UnsupportedSchema(String),
    /// Locale tag is empty.
    #[error("locale tag must not be empty")]
    EmptyLocale,
    /// Duplicate locale packs.
    #[error("duplicate locale pack `{0}`")]
    DuplicateLocale(String),
    /// Translation references an unknown message.
    #[error("locale `{locale}` contains unknown message `{message_id}`")]
    UnknownMessage {
        /// Locale tag.
        locale: String,
        /// Unknown message identifier.
        message_id: String,
    },
    /// Template references an argument not declared by the catalog.
    #[error("locale `{locale}` message `{message_id}` references undeclared argument `{argument}`")]
    UnknownArg {
        /// Locale tag.
        locale: String,
        /// Message identifier.
        message_id: String,
        /// Undeclared argument name.
        argument: String,
    },
    /// Template placeholder syntax is invalid.
    #[error("locale `{locale}` message `{message_id}` has invalid template: {detail}")]
    InvalidTemplate {
        /// Locale tag.
        locale: String,
        /// Message identifier.
        message_id: String,
        /// Human-readable detail for the compiler developer.
        detail: String,
    },
}

impl LocalePack {
    /// Parses a locale pack from JSON.
    ///
    /// # Errors
    ///
    /// Returns [`LocaleError`] when the JSON shape or schema is invalid.
    pub fn parse(json: &str) -> Result<Self, LocaleError> {
        let pack: Self = serde_json::from_str(json)?;
        if pack.schema != DIAGNOSTIC_SCHEMA {
            return Err(LocaleError::UnsupportedSchema(pack.schema));
        }
        if pack.locale.trim().is_empty() {
            return Err(LocaleError::EmptyLocale);
        }
        Ok(pack)
    }

    /// Validates every translation against the catalog.
    ///
    /// # Errors
    ///
    /// Returns [`LocaleError`] for unknown messages, unknown placeholders or
    /// malformed templates.
    pub fn validate(&self, catalog: &Catalog) -> Result<(), LocaleError> {
        for (message_id, message) in &self.messages {
            let Some(catalog_message) = catalog.message(message_id) else {
                return Err(LocaleError::UnknownMessage {
                    locale: self.locale.clone(),
                    message_id: message_id.clone(),
                });
            };
            for template in std::iter::once(&message.text)
                .chain(message.notes.values())
                .chain(message.suggestions.values())
            {
                let placeholders =
                    placeholders(template).map_err(|detail| LocaleError::InvalidTemplate {
                        locale: self.locale.clone(),
                        message_id: message_id.clone(),
                        detail,
                    })?;
                for placeholder in placeholders {
                    if !catalog_message.args.contains_key(&placeholder) {
                        return Err(LocaleError::UnknownArg {
                            locale: self.locale.clone(),
                            message_id: message_id.clone(),
                            argument: placeholder,
                        });
                    }
                }
            }
        }
        Ok(())
    }
}

/// Rendered form of one label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedLabel {
    /// Rendered label text.
    pub message: String,
    /// Label span.
    pub span: Span,
}

/// Rendered, user-facing diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedDiagnostic {
    /// Severity.
    pub severity: Severity,
    /// Error code.
    pub code: String,
    /// Main message.
    pub message: String,
    /// Rendered labels.
    pub labels: Vec<RenderedLabel>,
    /// Rendered notes.
    pub notes: Vec<String>,
    /// Rendered suggestions.
    pub suggestions: Vec<String>,
}

/// Catalog plus loaded locale packs.
#[derive(Clone, Debug)]
pub struct Localizer {
    catalog: Catalog,
    packs: BTreeMap<String, LocalePack>,
}

impl Localizer {
    /// Loads the embedded catalog and the built-in `en-US`/`zh-CN` packs.
    ///
    /// # Errors
    ///
    /// Returns [`LocaleError`] if embedded data is invalid.
    pub fn builtin() -> Result<Self, LocaleError> {
        let catalog = Catalog::embedded()?;
        let en_us = LocalePack::parse(EN_US_PACK)?;
        let zh_cn = LocalePack::parse(ZH_CN_PACK)?;
        Self::new(catalog, [en_us, zh_cn])
    }

    /// Builds a localizer from a catalog and locale packs.
    ///
    /// # Errors
    ///
    /// Returns [`LocaleError`] for duplicate locales or invalid translations.
    pub fn new(
        catalog: Catalog,
        packs: impl IntoIterator<Item = LocalePack>,
    ) -> Result<Self, LocaleError> {
        let mut by_locale = BTreeMap::new();
        for pack in packs {
            pack.validate(&catalog)?;
            let locale = pack.locale.clone();
            if by_locale.insert(locale.clone(), pack).is_some() {
                return Err(LocaleError::DuplicateLocale(locale));
            }
        }
        Ok(Self {
            catalog,
            packs: by_locale,
        })
    }

    /// Returns the catalog.
    #[must_use]
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Returns whether a locale pack is loaded.
    #[must_use]
    pub fn has_locale(&self, locale: &str) -> bool {
        self.packs.contains_key(locale)
    }

    /// Returns the loaded locale tags in sorted order.
    pub fn locales(&self) -> impl Iterator<Item = &str> {
        self.packs.keys().map(String::as_str)
    }

    /// Returns the catalog messages missing from a loaded pack, in catalog
    /// order. An unknown locale has no pack, so every message counts as
    /// missing (§15.2: missing translations never change compilation, but
    /// `coral doctor` reports them).
    #[must_use]
    pub fn missing_messages(&self, locale: &str) -> Vec<&str> {
        match self.packs.get(locale) {
            Some(pack) => self
                .catalog
                .ids()
                .filter(|id| !pack.messages.contains_key(*id))
                .collect(),
            None => self.catalog.ids().collect(),
        }
    }

    /// Selects the requested locale or falls back to `en-US`.
    #[must_use]
    pub fn select_locale<'a>(&self, requested: Option<&'a str>) -> &'a str {
        requested
            .filter(|locale| self.packs.contains_key(*locale))
            .unwrap_or(FALLBACK_LOCALE)
    }

    /// Renders a diagnostic. Missing translations fall back to `en-US` and
    /// finally to the message identifier plus arguments.
    #[must_use]
    pub fn render(&self, diagnostic: &Diagnostic, locale: &str) -> RenderedDiagnostic {
        let message_id = diagnostic.message_id.as_str();
        RenderedDiagnostic {
            severity: diagnostic.severity,
            code: diagnostic.code.as_str().to_owned(),
            message: self.render_message(locale, message_id, &diagnostic.args),
            labels: diagnostic
                .labels
                .iter()
                .map(|label| RenderedLabel {
                    message: self.render_message(locale, label.message_id.as_str(), &label.args),
                    span: label.span,
                })
                .collect(),
            notes: diagnostic
                .notes
                .iter()
                .map(|note| self.render_message(locale, note.message_id.as_str(), &note.args))
                .collect(),
            suggestions: diagnostic
                .suggestions
                .iter()
                .map(|suggestion| {
                    self.render_message(locale, suggestion.message_id.as_str(), &suggestion.args)
                })
                .collect(),
        }
    }

    fn render_message(
        &self,
        locale: &str,
        message_id: &str,
        args: &BTreeMap<String, DiagnosticArg>,
    ) -> String {
        for candidate in [locale, FALLBACK_LOCALE] {
            if let Some(message) = self
                .packs
                .get(candidate)
                .and_then(|pack| pack.messages.get(message_id))
                && let Ok(rendered) = render_template(&message.text, args)
            {
                return rendered;
            }
        }
        fallback_text(message_id, args)
    }
}

fn fallback_text(message_id: &str, args: &BTreeMap<String, DiagnosticArg>) -> String {
    if args.is_empty() {
        return message_id.to_owned();
    }
    let arguments = args
        .iter()
        .map(|(name, value)| format!("{name}={}", display_arg(value)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{message_id} ({arguments})")
}

fn display_arg(value: &DiagnosticArg) -> String {
    match value {
        DiagnosticArg::String(value)
        | DiagnosticArg::TypeName(value)
        | DiagnosticArg::Ident(value) => value.clone(),
        DiagnosticArg::Number(value) => value.to_string(),
        DiagnosticArg::Bool(value) => value.to_string(),
        DiagnosticArg::SpanRef(span) => {
            format!("{}:{}..{}", span.file.get(), span.start, span.end)
        }
        DiagnosticArg::List(values) => {
            let values = values
                .iter()
                .map(display_arg)
                .collect::<Vec<_>>()
                .join(", ");
            format!("[{values}]")
        }
    }
}

fn placeholders(template: &str) -> Result<BTreeSet<String>, String> {
    let mut result = BTreeSet::new();
    let mut characters = template.char_indices().peekable();
    while let Some((_, character)) = characters.next() {
        match character {
            '{' => {
                let mut name = String::new();
                let mut closed = false;
                for (_, inner) in characters.by_ref() {
                    if inner == '}' {
                        closed = true;
                        break;
                    }
                    if inner == '{' {
                        return Err("nested `{` in placeholder".to_owned());
                    }
                    name.push(inner);
                }
                if !closed {
                    return Err("unclosed `{` in placeholder".to_owned());
                }
                if !is_placeholder_name(&name) {
                    return Err(format!("invalid placeholder `{{{name}}}`"));
                }
                result.insert(name);
            }
            '}' => return Err("unmatched `}` in template".to_owned()),
            _ => {}
        }
    }
    Ok(result)
}

fn render_template(
    template: &str,
    args: &BTreeMap<String, DiagnosticArg>,
) -> Result<String, String> {
    let mut output = String::with_capacity(template.len());
    let mut characters = template.char_indices().peekable();
    while let Some((_, character)) = characters.next() {
        match character {
            '{' => {
                let mut name = String::new();
                let mut closed = false;
                for (_, inner) in characters.by_ref() {
                    if inner == '}' {
                        closed = true;
                        break;
                    }
                    if inner == '{' {
                        return Err("nested `{` in placeholder".to_owned());
                    }
                    name.push(inner);
                }
                if !closed {
                    return Err("unclosed `{` in placeholder".to_owned());
                }
                let Some(value) = args.get(&name) else {
                    return Err(format!("missing argument `{name}`"));
                };
                output.push_str(&display_arg(value));
            }
            '}' => return Err("unmatched `}` in template".to_owned()),
            _ => output.push(character),
        }
    }
    Ok(output)
}

fn is_placeholder_name(name: &str) -> bool {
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
    use crate::messages::{self, IO_READ_FAILED};

    fn sample_diagnostic() -> Diagnostic {
        Diagnostic::error(
            messages::LEX_CODE,
            messages::LEX_INVALID_UTF8,
            Span::new(FileId::new(0), 2, 3),
        )
        .with_arg("offset", 2_i64)
    }

    #[test]
    fn builtin_packs_cover_catalog() {
        let localizer = Localizer::builtin().expect("built-in localizer");
        let ids = localizer
            .catalog()
            .ids()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        for locale in ["en-US", "zh-CN"] {
            let pack = localizer.packs.get(locale).expect("locale pack");
            for id in &ids {
                assert!(pack.messages.contains_key(id), "{locale} misses {id}");
            }
        }
    }

    #[test]
    fn missing_messages_locates_gaps_and_unknown_locales() {
        let localizer = Localizer::builtin().expect("built-in localizer");
        let locales = localizer.locales().collect::<Vec<_>>();
        assert_eq!(locales, ["en-US", "zh-CN"]);
        for locale in &locales {
            assert!(
                localizer.missing_messages(locale).is_empty(),
                "{locale} is incomplete"
            );
        }
        let catalog_size = localizer.catalog().ids().count();
        assert_eq!(localizer.missing_messages("de-DE").len(), catalog_size);
    }

    #[test]
    fn renders_english_and_chinese() {
        let localizer = Localizer::builtin().expect("built-in localizer");
        let rendered_en = localizer.render(&sample_diagnostic(), "en-US");
        assert_eq!(
            rendered_en.message,
            "source file is not valid UTF-8 (first invalid byte at offset 2)"
        );
        let rendered_zh = localizer.render(&sample_diagnostic(), "zh-CN");
        assert_eq!(
            rendered_zh.message,
            "源文件不是有效的 UTF-8（首个无效字节位于偏移 2）"
        );
        insta::assert_debug_snapshot!("rendered_diagnostic_en", rendered_en);
        insta::assert_debug_snapshot!("rendered_diagnostic_zh", rendered_zh);
    }

    #[test]
    fn falls_back_to_identifier_for_unknown_message() {
        let localizer = Localizer::builtin().expect("built-in localizer");
        let diagnostic = Diagnostic::error(
            "E-XX-999",
            "unknown.message",
            Span::new(FileId::new(0), 0, 1),
        )
        .with_arg("value", "x");
        let rendered = localizer.render(&diagnostic, "en-US");
        assert_eq!(rendered.message, "unknown.message (value=x)");
    }

    #[test]
    fn json_contains_no_localized_text() {
        let diagnostic = sample_diagnostic();
        let json = diagnostic.to_json_line().expect("diagnostic JSON");
        assert!(json.contains(messages::LEX_INVALID_UTF8));
        assert!(!json.contains("source file"));
        assert!(!json.contains("源文件"));
    }

    #[test]
    fn rejects_unknown_placeholder() {
        let catalog = Catalog::embedded().expect("catalog");
        let pack: LocalePack = serde_json::from_str(
            r#"{
                "schema": "coral-diagnostics-1",
                "locale": "xx-XX",
                "messages": {
                    "lex.invalid_utf8": { "text": "offset {offset} {other}" }
                }
            }"#,
        )
        .expect("locale JSON");
        assert!(matches!(
            pack.validate(&catalog),
            Err(LocaleError::UnknownArg { .. })
        ));
    }

    #[test]
    fn renders_io_error() {
        let localizer = Localizer::builtin().expect("built-in localizer");
        let diagnostic = Diagnostic::error(
            messages::IO_CODE,
            IO_READ_FAILED,
            Span::new(FileId::new(0), 0, 0),
        )
        .with_arg("path", "a.coral")
        .with_arg("error", "not found");
        assert_eq!(
            localizer.render(&diagnostic, "en-US").message,
            "cannot read `a.coral`: not found"
        );
        assert_eq!(
            localizer.render(&diagnostic, "zh-CN").message,
            "无法读取 `a.coral`：not found"
        );
    }
}
