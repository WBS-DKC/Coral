//! `coral fmt`: canonical formatting at the token level (design §14.3/§14.4).
//!
//! The formatter reprints the lexed token stream with canonical indentation
//! and intra-line spacing while preserving the source's line structure,
//! comments (line, block and doc forms) and file-level attributes. Ambiguous
//! glyphs (`<`/`>` vs. generics, `&`/`&&`, `|`/`||`, `*`, `-`) keep the
//! source's spacing so a rewrite can never change the token stream; every
//! result is re-lexed and discarded unless the token kinds match exactly.
//! Line endings are normalized to `\n` like the span layer.

use std::fs;
use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use coralc_lexer::lex;
use coralc_lexer::token::{Keyword, Punct, Token, TokenKind};
use coralc_span::{SourceFile, SourceMap};

use crate::fsutil;
use crate::{EXIT_DIAGNOSTICS, EXIT_SUCCESS};

/// One indent step.
const INDENT: &str = "    ";

/// Formats one source text.
///
/// # Errors
///
/// Returns a user-facing reason when the file cannot be formatted: the lexer
/// reported diagnostics, or the rewrite would change the token stream.
pub(crate) fn format(path: &str, text: &str) -> Result<String, String> {
    let mut map = SourceMap::new();
    let id = map.add_file(path, text);
    let file = map.file(id).expect("the file was just registered");
    let lexed = lex(file);
    if !lexed.diagnostics.is_empty() {
        return Err(format!(
            "the lexer reported {} diagnostic(s); not formatting",
            lexed.diagnostics.len()
        ));
    }
    let output = rewrite(file, &lexed.tokens);

    let mut check_map = SourceMap::new();
    let check_id = check_map.add_file(path, output.as_str());
    let check_file = check_map
        .file(check_id)
        .expect("the file was just registered");
    let relexed = lex(check_file);
    if !relexed.diagnostics.is_empty()
        || !lexed
            .tokens
            .iter()
            .map(|token| token.kind)
            .eq(relexed.tokens.iter().map(|token| token.kind))
    {
        return Err("internal error: formatting changed the token stream".to_owned());
    }
    Ok(output)
}

/// Formats every collected file; with `check`, reports instead of writing.
///
/// Exit code 0 means every file was (or already is) canonical; 1 means a file
/// would change under `--check` or could not be formatted.
pub(crate) fn run(check: bool, paths: &[PathBuf]) -> Result<u8> {
    let mut files = Vec::new();
    for path in paths {
        collect(path, &mut files)?;
    }
    files.sort();
    files.dedup();
    if files.is_empty() {
        bail!("no `.coral` files matched the given paths");
    }
    let mut changed = 0_usize;
    let mut failed = 0_usize;
    for file in &files {
        let display = file.display().to_string();
        let text = match fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) => {
                failed += 1;
                eprintln!("coral: cannot read {display}: {error}");
                continue;
            }
        };
        match format(&display, &text) {
            Ok(formatted) if formatted != text => {
                changed += 1;
                if check {
                    println!("would reformat {display}");
                } else if let Err(error) = fsutil::write_atomic(file, formatted.as_bytes()) {
                    failed += 1;
                    eprintln!("coral: cannot write {display}: {error}");
                } else {
                    println!("formatted {display}");
                }
            }
            Ok(_) => {}
            Err(reason) => {
                failed += 1;
                eprintln!("coral: {display}: {reason}");
            }
        }
    }
    if failed > 0 || (check && changed > 0) {
        return Ok(EXIT_DIAGNOSTICS);
    }
    Ok(EXIT_SUCCESS)
}

/// Collects `.coral` files from a directory tree (or one explicit file).
fn collect(path: &std::path::Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let metadata = fs::metadata(path)
        .map_err(|error| anyhow!("cannot access `{}`: {error}", path.display()))?;
    if metadata.is_dir() {
        collect_dir(path, files)?;
    } else if path
        .extension()
        .is_some_and(|extension| extension == "coral")
    {
        files.push(path.to_path_buf());
    }
    Ok(())
}

/// Collects one directory's entries; only real directories are descended, so a
/// self-referential link cannot loop the walk.
fn collect_dir(dir: &std::path::Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries = Vec::new();
    for entry in
        fs::read_dir(dir).map_err(|error| anyhow!("cannot read `{}`: {error}", dir.display()))?
    {
        let entry = entry.map_err(|error| anyhow!("cannot read `{}`: {error}", dir.display()))?;
        entries.push(entry.path());
    }
    entries.sort();
    for entry in entries {
        if fsutil::is_plain_dir(&entry) {
            collect_dir(&entry, files)?;
        } else if entry
            .extension()
            .is_some_and(|extension| extension == "coral")
        {
            files.push(entry);
        }
    }
    Ok(())
}

/// Intermediate emission between tokens.
enum Emit<'a> {
    Newline { blank: bool },
    Space,
    Comment(&'a str),
    Tok(Token),
}

fn rewrite(file: &SourceFile, tokens: &[Token]) -> String {
    let source = file.text();
    let mut emits = Vec::new();
    let mut cursor = 0_usize;
    for token in tokens {
        if token.kind == TokenKind::Eof {
            break;
        }
        scan_gap(&source[cursor..token.span.start as usize], &mut emits);
        emits.push(Emit::Tok(*token));
        cursor = token.span.end as usize;
    }
    scan_gap(&source[cursor..], &mut emits);
    render(file, &emits)
}

/// Walks the whitespace/comment text between two tokens.
fn scan_gap<'a>(gap: &'a str, emits: &mut Vec<Emit<'a>>) {
    let bytes = gap.as_bytes();
    let mut index = 0_usize;
    let mut pending_newlines = 0_usize;
    let mut pending_space = false;
    while index < bytes.len() {
        match bytes[index] {
            b' ' | b'\t' => {
                pending_space = true;
                index += 1;
            }
            b'\n' => {
                pending_newlines += 1;
                pending_space = false;
                index += 1;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                flush_pending(emits, &mut pending_newlines, &mut pending_space);
                let start = index;
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                emits.push(Emit::Comment(&gap[start..index]));
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                flush_pending(emits, &mut pending_newlines, &mut pending_space);
                let start = index;
                let end = block_comment_end(bytes, index);
                emits.push(Emit::Comment(&gap[start..end]));
                index = end;
            }
            _ => index += 1,
        }
    }
    flush_pending(emits, &mut pending_newlines, &mut pending_space);
}

fn flush_pending(
    emits: &mut Vec<Emit<'_>>,
    pending_newlines: &mut usize,
    pending_space: &mut bool,
) {
    if *pending_newlines > 0 {
        emits.push(Emit::Newline {
            blank: *pending_newlines >= 2,
        });
        *pending_newlines = 0;
        *pending_space = false;
    } else if *pending_space {
        emits.push(Emit::Space);
        *pending_space = false;
    }
}

/// Returns the end offset of a (nested) block comment starting at `start`.
fn block_comment_end(bytes: &[u8], start: usize) -> usize {
    let mut index = start + 2;
    let mut depth = 1_usize;
    while index < bytes.len() {
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            depth += 1;
            index += 2;
        } else if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
            depth -= 1;
            index += 2;
            if depth == 0 {
                return index;
            }
        } else {
            index += 1;
        }
    }
    bytes.len()
}

fn render(file: &SourceFile, emits: &[Emit<'_>]) -> String {
    let mut out = String::new();
    let mut line = String::new();
    let mut depth = 0_usize;
    let mut pending_space = false;
    let mut pending_newline: Option<bool> = None;
    let mut previous: Option<TokenKind> = None;

    let flush = |out: &mut String, line: &mut String, blank: bool| {
        while line.ends_with(' ') {
            line.pop();
        }
        if line.is_empty() {
            return;
        }
        out.push_str(line);
        out.push('\n');
        if blank {
            out.push('\n');
        }
        line.clear();
    };

    for emit in emits {
        match emit {
            Emit::Newline { blank } => {
                pending_space = false;
                pending_newline = Some(pending_newline.unwrap_or(false) || *blank);
            }
            Emit::Space => {
                if pending_newline.is_none() {
                    pending_space = true;
                }
            }
            Emit::Comment(text) => {
                if let Some(blank) = pending_newline.take() {
                    flush(&mut out, &mut line, blank);
                }
                if line.is_empty() {
                    line.push_str(&INDENT.repeat(depth));
                } else if pending_space {
                    line.push(' ');
                }
                line.push_str(text);
                pending_space = false;
            }
            Emit::Tok(token) => {
                if let Some(blank) = pending_newline.take() {
                    flush(&mut out, &mut line, blank);
                }
                if matches!(token.kind, TokenKind::Punct(Punct::RBrace)) {
                    depth = depth.saturating_sub(1);
                }
                if line.is_empty() {
                    line.push_str(&INDENT.repeat(depth));
                } else if let Some(previous) = previous
                    && needs_space(previous, token.kind, pending_space)
                {
                    line.push(' ');
                }
                line.push_str(token.text(file));
                pending_space = false;
                if matches!(token.kind, TokenKind::Punct(Punct::LBrace)) {
                    depth += 1;
                }
                previous = Some(token.kind);
            }
        }
    }
    flush(&mut out, &mut line, false);
    while out.ends_with("\n\n") {
        out.pop();
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Whether two same-line tokens are separated by a space.
///
/// Ambiguous glyph pairs keep the source's choice; everything else follows
/// the canonical table.
fn needs_space(previous: TokenKind, next: TokenKind, source_had_space: bool) -> bool {
    if preserves_source_spacing(previous) || preserves_source_spacing(next) {
        return source_had_space;
    }
    // No space after opening delimiters, path separators and prefix marks.
    if let TokenKind::Punct(
        Punct::LParen
        | Punct::LBracket
        | Punct::Dot
        | Punct::DotDot
        | Punct::DotDotEq
        | Punct::ColonColon
        | Punct::Hash
        | Punct::Dollar
        | Punct::Bang,
    ) = previous
    {
        return false;
    }
    // No space before closing delimiters, separators and postfix marks.
    match next {
        TokenKind::Punct(
            Punct::Comma
            | Punct::Semi
            | Punct::Colon
            | Punct::ColonColon
            | Punct::Dot
            | Punct::DotDot
            | Punct::DotDotEq
            | Punct::RParen
            | Punct::RBracket
            | Punct::Question,
        ) => return false,
        TokenKind::Punct(Punct::LParen) => return !attachable_after(previous, true),
        TokenKind::Punct(Punct::LBracket) => return !attachable_after(previous, false),
        TokenKind::Punct(Punct::Bang) => return !matches!(previous, TokenKind::Ident),
        _ => {}
    }
    true
}

/// Whether `(`/`[` attaches tightly to the previous token (call or index).
fn attachable_after(previous: TokenKind, paren: bool) -> bool {
    match previous {
        TokenKind::Ident
        | TokenKind::Underscore
        | TokenKind::Punct(Punct::RParen)
        | TokenKind::Punct(Punct::RBracket)
        | TokenKind::Punct(Punct::Gt)
        | TokenKind::Punct(Punct::Question) => true,
        TokenKind::Keyword(Keyword::Fn) if paren => true,
        TokenKind::Keyword(Keyword::SelfValue | Keyword::SelfType) => true,
        _ => false,
    }
}

/// Glyphs whose role (unary/binary, generic angle/comparison) cannot be told
/// apart from the token stream; the source spacing is preserved instead.
fn preserves_source_spacing(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Punct(
            Punct::Lt
                | Punct::Gt
                | Punct::Shl
                | Punct::Shr
                | Punct::Amp
                | Punct::AndAnd
                | Punct::Pipe
                | Punct::OrOr
                | Punct::Star
                | Punct::Minus
        )
    )
}

#[cfg(test)]
mod tests {
    use super::format;

    fn fmt(text: &str) -> String {
        format("test.coral", text).expect("formats")
    }

    #[test]
    fn normalizes_spacing_and_indentation() {
        let messy = "fn  main( )->i32{\nlet    x:  i32=1+2;\nx\n}\n";
        assert_eq!(
            fmt(messy),
            "fn main() -> i32 {\n    let x: i32 = 1 + 2;\n    x\n}\n"
        );
    }

    #[test]
    fn keeps_line_structure_and_collapses_blank_runs() {
        let text = "fn f() {\n\n\n    let a = 1;\n\n\n\n    let b = 2;\n}\n";
        assert_eq!(
            fmt(text),
            "fn f() {\n\n    let a = 1;\n\n    let b = 2;\n}\n"
        );
    }

    #[test]
    fn preserves_comments_and_doc_comments() {
        let text = "/// Docs.\nfn f() {\n// plain\n    /* block */ let a = 1;\n}\n";
        let out = fmt(text);
        assert!(out.contains("/// Docs."), "{out}");
        assert!(out.contains("// plain"), "{out}");
        assert!(out.contains("/* block */ let a = 1;"), "{out}");
        assert!(out.contains("\n    // plain\n"), "{out}");
    }

    #[test]
    fn preserves_ambiguous_glyph_spacing() {
        let text = "fn f() {\n    let a = Vec < i32 > ::new();\n    let b = Vec<i32>::new();\n    let c = x|y;\n    let d = x | y;\n}\n";
        let out = fmt(text);
        assert!(out.contains("Vec < i32 > ::new()"), "{out}");
        assert!(out.contains("Vec<i32>::new()"), "{out}");
        assert!(out.contains("x|y"), "{out}");
        assert!(out.contains("x | y"), "{out}");
    }

    #[test]
    fn formatting_is_idempotent() {
        let text = "fn  main()->i32{\nlet x:  i32=1+2;\n\n\nx\n}";
        let once = fmt(text);
        assert_eq!(fmt(&once), once);
    }

    #[test]
    fn refuses_files_with_lex_errors() {
        let error = format("test.coral", "fn f() { let s = \"unterminated;\n");
        assert!(error.is_err(), "{error:?}");
    }
}
