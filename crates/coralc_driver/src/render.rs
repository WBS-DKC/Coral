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

/// Source characters shown per snippet row, so one diagnostic cannot scale with
/// the length of the quoted line.
const MAX_SNIPPET_CHARS: usize = 120;

/// Caret run length cap for spans wider than the region worth underlining.
const MAX_CARET_CHARS: usize = 32;

/// Folding marker standing in for the elided part of a quoted line.
const FOLD: char = '…';

/// Characters of context kept before the caret when a line is folded.
const SNIPPET_LEAD_CHARS: usize = 30;

struct Snippet {
    text: String,
    /// Display column of the first caret within `text`, folding marker included.
    caret: usize,
    caret_len: usize,
}

/// Folds a quoted source line to a window around the caret.
fn snippet(text: &str, caret_start: usize, caret_len: usize) -> Snippet {
    let line_chars = text.chars().count();
    let caret_len = caret_len.min(MAX_CARET_CHARS);
    if line_chars <= MAX_SNIPPET_CHARS {
        let caret = caret_start.min(line_chars.saturating_sub(1));
        return Snippet {
            text: text.to_owned(),
            caret,
            caret_len: caret_len.min(line_chars.saturating_sub(caret)).max(1),
        };
    }
    let chars: Vec<char> = text.chars().collect();
    let start = caret_start
        .saturating_sub(SNIPPET_LEAD_CHARS)
        .min(chars.len() - MAX_SNIPPET_CHARS);
    let end = start + MAX_SNIPPET_CHARS;
    let mut shown: String = chars[start..end].iter().collect();
    let mut offset = 0;
    if start > 0 {
        shown.insert(0, FOLD);
        offset = 1;
    }
    if end < chars.len() {
        shown.push(FOLD);
    }
    let visible = offset + (end - start) + usize::from(end < chars.len());
    let caret = offset + caret_start.saturating_sub(start);
    let caret = caret.min(visible - 1);
    Snippet {
        text: shown,
        caret,
        caret_len: caret_len.min(visible - caret).max(1),
    }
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
        let shown = snippet(location.text, caret_start, caret_len);
        let _ = writeln!(output, "{} |", " ".repeat(width));
        let _ = writeln!(
            output,
            "{:>width$} | {}",
            location.line,
            shown.text,
            width = width
        );
        let _ = writeln!(
            output,
            "{} | {}{}",
            " ".repeat(width),
            " ".repeat(shown.caret),
            "^".repeat(shown.caret_len)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn caret_row(shown: &Snippet) -> String {
        format!("{}{}", " ".repeat(shown.caret), "^".repeat(shown.caret_len))
    }

    /// Cycling alphabet, so a folded window can be checked for alignment.
    fn alphabet_line(len: usize) -> String {
        (0..len)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect()
    }

    fn chars_at(text: &str, start: usize, len: usize) -> Vec<char> {
        text.chars().skip(start).take(len).collect()
    }

    #[test]
    fn short_lines_are_quoted_verbatim() {
        let shown = snippet("let x = 1;", 4, 1);
        assert_eq!(shown.text, "let x = 1;");
        assert_eq!(shown.caret, 4);
        assert_eq!(caret_row(&shown), "    ^");
    }

    #[test]
    fn wide_spans_cap_the_caret_run_at_the_line_width() {
        let shown = snippet("const x = 1;", 0, 5_000);
        assert_eq!(shown.caret_len, "const x = 1;".chars().count());
        assert_eq!(caret_row(&shown), "^".repeat(12));
    }

    #[test]
    fn long_lines_fold_around_the_caret() {
        let line = alphabet_line(1_000);
        let shown = snippet(&line, 500, 3);
        let shown_chars: Vec<char> = shown.text.chars().collect();
        assert_eq!(shown_chars.len(), MAX_SNIPPET_CHARS + 2);
        assert_eq!(shown_chars[0], FOLD);
        assert_eq!(*shown_chars.last().expect("window"), FOLD);
        assert_eq!(shown.caret, SNIPPET_LEAD_CHARS + 1);
        let row = caret_row(&shown);
        assert_eq!(row.matches('^').count(), 3);
        assert_eq!(row.chars().count(), shown.caret + shown.caret_len);
        assert_eq!(
            &shown_chars[shown.caret..shown.caret + shown.caret_len],
            chars_at(&line, 500, 3)
        );
    }

    #[test]
    fn folding_stays_bounded_at_the_line_end() {
        let line = "b".repeat(5_000);
        let shown = snippet(&line, 5_000, 4_000);
        assert_eq!(shown.text.chars().count(), MAX_SNIPPET_CHARS + 1);
        assert_eq!(shown.caret, MAX_SNIPPET_CHARS);
        assert_eq!(shown.caret_len, 1);
        assert_eq!(
            caret_row(&shown).chars().count(),
            shown.text.chars().count()
        );
    }

    #[test]
    fn multi_byte_lines_fold_on_char_bounds() {
        let line = "é".repeat(1_000);
        let shown = snippet(&line, 600, 4);
        assert_eq!(shown.text.chars().count(), MAX_SNIPPET_CHARS + 2);
        assert!(shown.text.starts_with(FOLD) && shown.text.ends_with(FOLD));
        assert!(shown.caret + shown.caret_len <= shown.text.chars().count());
        assert!(shown.text.chars().all(|c| c == 'é' || c == FOLD));
    }

    #[test]
    fn empty_lines_keep_one_caret_column() {
        let shown = snippet("", 0, 4_000);
        assert_eq!(shown.caret, 0);
        assert_eq!(shown.caret_len, 1);
    }
}
