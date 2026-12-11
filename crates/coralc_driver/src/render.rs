//! Human diagnostic rendering and token dumps.

use std::fmt::Write as _;
use std::path::Path;

use coralc_diag::{Diagnostic, Localizer};
use coralc_lexer::token::Token;
use coralc_span::{SourceFile, SourceMap, Span};

struct Location<'a> {
    path: &'a Path,
    line: u32,
    column: u32,
    text: &'a str,
}

fn locate(sources: &SourceMap, span: Span) -> Option<Location<'_>> {
    let file = sources.file(span.file)?;
    let position = file.line_col(span.start)?;
    let text = file.line_text(position.line)?;
    Some(Location {
        path: file.path(),
        line: position.line,
        column: position.column,
        text,
    })
}

/// Renders one diagnostic for the terminal.
pub(crate) fn render_human(
    sources: &SourceMap,
    localizer: &Localizer,
    locale: &str,
    diagnostic: &Diagnostic,
) -> String {
    let rendered = localizer.render(diagnostic, locale);
    let mut output = String::new();
    if let Some(location) = locate(sources, diagnostic.primary_span) {
        let _ = writeln!(
            output,
            "{}:{}:{}: {}: {}",
            location.path.display(),
            location.line,
            location.column,
            rendered.code,
            rendered.message
        );
        let _ = writeln!(
            output,
            "  --> {}:{}:{}",
            location.path.display(),
            location.line,
            location.column
        );
        let width = location.line.to_string().len();
        let _ = writeln!(output, "{} |", " ".repeat(width));
        let _ = writeln!(
            output,
            "{:>width$} | {}",
            location.line,
            location.text,
            width = width
        );
        let line_chars = location.text.chars().count();
        let caret_start = usize::try_from(location.column.saturating_sub(1))
            .unwrap_or(usize::MAX)
            .min(line_chars);
        let span_chars = sources
            .span_text(diagnostic.primary_span)
            .map(|text| {
                text.chars()
                    .take_while(|character| *character != '\n')
                    .count()
            })
            .unwrap_or(0)
            .max(1);
        let caret_len = span_chars
            .min(line_chars.saturating_sub(caret_start).max(1))
            .max(1);
        let _ = writeln!(
            output,
            "{} | {}{}",
            " ".repeat(width),
            " ".repeat(caret_start),
            "^".repeat(caret_len)
        );
    } else {
        let _ = writeln!(output, "{}: {}", rendered.code, rendered.message);
    }
    for label in &rendered.labels {
        if let Some(location) = locate(sources, label.span) {
            let _ = writeln!(
                output,
                "  = {}:{}:{}: {}",
                location.path.display(),
                location.line,
                location.column,
                label.message
            );
        } else {
            let _ = writeln!(output, "  = {}", label.message);
        }
    }
    for note in &rendered.notes {
        let _ = writeln!(output, "  = {note}");
    }
    for (suggestion, message) in diagnostic.suggestions.iter().zip(&rendered.suggestions) {
        let _ = writeln!(output, "  = {message}: {:?}", suggestion.replacement);
    }
    output
}

/// Dumps one token per line in a debug format.
///
/// The exact layout is diagnostic tooling and is not a stable interface.
pub(crate) fn dump_tokens(file: &SourceFile, tokens: &[Token]) -> String {
    let mut output = String::new();
    for token in tokens {
        let position = file.line_col(token.span.start);
        let (line, column) = position.map_or((0, 0), |position| (position.line, position.column));
        let _ = writeln!(
            output,
            "{line}:{column}\t{}..{}\t{:?}\t{:?}",
            token.span.start,
            token.span.end,
            token.kind,
            token.text(file)
        );
    }
    output
}
