//! Source files, byte spans and line/column mapping.
//!
//! `SourceMap` owns normalized UTF-8 source text. Bytes are decoded strictly,
//! a leading BOM is removed, and CRLF or isolated CR line endings are rewritten
//! to LF before any lexer sees the text. All offsets are byte offsets into the
//! normalized text.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Declares a `u32` newtype identifier with `new`/`get` accessors.
///
/// Every stage owns its identifier type (`NodeId`, `HirId`, `DefId`, …) but
/// the accessor bodies are identical; this macro keeps that one shape in a
/// single place so the stages cannot drift apart.
#[macro_export]
macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(u32);

        impl $name {
            /// Creates the identifier from its raw value.
            #[must_use]
            pub const fn new(raw: u32) -> Self {
                Self(raw)
            }

            /// Returns the raw value.
            #[must_use]
            pub const fn get(self) -> u32 {
                self.0
            }
        }
    };
}

id_type! {
    /// Stable identifier of a source file inside a [`SourceMap`].
    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    FileId
}

/// Half-open byte range `start..end` inside one source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Span {
    /// File containing the range.
    pub file: FileId,
    /// Inclusive start byte offset.
    pub start: u32,
    /// Exclusive end byte offset.
    pub end: u32,
}

impl Span {
    /// Creates a span. No bounds checking is performed.
    #[must_use]
    pub const fn new(file: FileId, start: u32, end: u32) -> Self {
        Self { file, start, end }
    }

    /// Returns an empty span at `offset`.
    #[must_use]
    pub const fn empty(file: FileId, offset: u32) -> Self {
        Self::new(file, offset, offset)
    }

    /// Returns the length of the span in bytes.
    #[must_use]
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    /// Returns `true` when the span contains no bytes.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }

    /// Returns `true` when `offset` lies inside `[start, end)`.
    #[must_use]
    pub const fn contains(self, offset: u32) -> bool {
        self.start <= offset && offset < self.end
    }

    /// Returns the smallest span covering both inputs, if they share a file.
    #[must_use]
    pub fn join(self, other: Self) -> Option<Self> {
        if self.file != other.file {
            return None;
        }
        Some(Self {
            file: self.file,
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        })
    }
}

/// One-based line and Unicode-scalar column position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LineCol {
    /// One-based line number.
    pub line: u32,
    /// One-based column counted in Unicode scalar values.
    pub column: u32,
}

impl LineCol {
    /// Creates a position.
    #[must_use]
    pub const fn new(line: u32, column: u32) -> Self {
        Self { line, column }
    }
}

/// One normalized source file.
#[derive(Clone, Debug)]
pub struct SourceFile {
    id: FileId,
    path: PathBuf,
    text: String,
    line_starts: Vec<u32>,
    had_bom: bool,
    normalized_newlines: bool,
}

impl SourceFile {
    fn new(id: FileId, path: PathBuf, text: String) -> Self {
        let had_bom = text.starts_with('\u{feff}');
        let text = if let Some(stripped) = text.strip_prefix('\u{feff}') {
            stripped.to_owned()
        } else {
            text
        };
        let normalized_newlines = text.contains('\r');
        let text = if normalized_newlines {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text
        };
        let mut line_starts = vec![0];
        for (index, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                line_starts.push((index + 1) as u32);
            }
        }
        Self {
            id,
            path,
            text,
            line_starts,
            had_bom,
            normalized_newlines,
        }
    }

    /// Returns the file identifier.
    #[must_use]
    pub const fn id(&self) -> FileId {
        self.id
    }

    /// Returns the path used to register the file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the normalized source text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the length of the normalized text in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.text.len()
    }

    /// Returns `true` when the normalized text is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Returns `true` when a leading BOM was removed during registration.
    #[must_use]
    pub const fn had_bom(&self) -> bool {
        self.had_bom
    }

    /// Returns `true` when CR or CRLF line endings were normalized.
    #[must_use]
    pub const fn normalized_newlines(&self) -> bool {
        self.normalized_newlines
    }

    /// Returns the number of lines. A trailing newline starts a final empty line.
    #[must_use]
    pub fn line_count(&self) -> u32 {
        self.line_starts.len() as u32
    }

    /// Returns the one-based position of a byte offset.
    ///
    /// Returns `None` when the offset is out of bounds or not on a UTF-8
    /// character boundary.
    #[must_use]
    pub fn line_col(&self, offset: u32) -> Option<LineCol> {
        let offset_usize = usize::try_from(offset).ok()?;
        if offset_usize > self.text.len() || !self.text.is_char_boundary(offset_usize) {
            return None;
        }
        let line_index = self
            .line_starts
            .partition_point(|start| *start <= offset)
            .saturating_sub(1);
        let line_start = self.line_starts[line_index] as usize;
        let column = self.text[line_start..offset_usize].chars().count() + 1;
        Some(LineCol::new(
            u32::try_from(line_index).ok()?.saturating_add(1),
            u32::try_from(column).ok()?,
        ))
    }

    /// Returns the text of a one-based line without its trailing newline.
    #[must_use]
    pub fn line_text(&self, line: u32) -> Option<&str> {
        if line == 0 {
            return None;
        }
        let index = usize::try_from(line.checked_sub(1)?).ok()?;
        let start = usize::try_from(*self.line_starts.get(index)?).ok()?;
        let end = match self.line_starts.get(index + 1) {
            Some(next) => usize::try_from(*next).ok()?.saturating_sub(1),
            None => self.text.len(),
        };
        self.text.get(start..end)
    }

    /// Returns the normalized text covered by `span`.
    #[must_use]
    pub fn span_text(&self, span: Span) -> Option<&str> {
        if span.file != self.id {
            return None;
        }
        let start = usize::try_from(span.start).ok()?;
        let end = usize::try_from(span.end).ok()?;
        if start > end || end > self.text.len() {
            return None;
        }
        if !self.text.is_char_boundary(start) || !self.text.is_char_boundary(end) {
            return None;
        }
        self.text.get(start..end)
    }
}

/// Error returned when a byte buffer is not valid UTF-8.
///
/// The lossy file is still registered in the map so that callers can point at
/// the invalid byte with a [`Span`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidUtf8 {
    /// Identifier of the lossy file that was registered.
    pub file: FileId,
    /// Byte offset of the first invalid sequence.
    pub valid_up_to: usize,
    /// Length of the invalid sequence, when known.
    pub error_len: Option<usize>,
}

impl fmt::Display for InvalidUtf8 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "source is not valid UTF-8 at byte {}",
            self.valid_up_to
        )
    }
}

impl std::error::Error for InvalidUtf8 {}

/// Collection of normalized source files.
#[derive(Clone, Debug, Default)]
pub struct SourceMap {
    files: Vec<SourceFile>,
}

impl SourceMap {
    /// Creates an empty map.
    #[must_use]
    pub const fn new() -> Self {
        Self { files: Vec::new() }
    }

    /// Registers already-decoded text and returns its identifier.
    ///
    /// A leading BOM is removed and CRLF/CR line endings are normalized.
    pub fn add_file(&mut self, path: impl Into<PathBuf>, text: impl Into<String>) -> FileId {
        let id = FileId::new(u32::try_from(self.files.len()).unwrap_or(u32::MAX));
        let file = SourceFile::new(id, path.into(), text.into());
        self.files.push(file);
        id
    }

    /// Decodes and registers a byte buffer.
    ///
    /// Invalid UTF-8 is registered through a lossy copy and reported as
    /// [`InvalidUtf8`]; the returned error carries the registered file id.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidUtf8`] when `bytes` is not valid UTF-8.
    pub fn add_bytes(
        &mut self,
        path: impl Into<PathBuf>,
        bytes: &[u8],
    ) -> Result<FileId, InvalidUtf8> {
        match std::str::from_utf8(bytes) {
            Ok(text) => Ok(self.add_file(path, text.to_owned())),
            Err(error) => {
                let valid_up_to = error.valid_up_to();
                let error_len = error.error_len();
                let lossy = String::from_utf8_lossy(bytes).into_owned();
                let file = self.add_file(path, lossy);
                Err(InvalidUtf8 {
                    file,
                    valid_up_to,
                    error_len,
                })
            }
        }
    }

    /// Returns a registered file.
    #[must_use]
    pub fn file(&self, id: FileId) -> Option<&SourceFile> {
        usize::try_from(id.get())
            .ok()
            .and_then(|index| self.files.get(index))
    }

    /// Returns the normalized text covered by `span`.
    #[must_use]
    pub fn span_text(&self, span: Span) -> Option<&str> {
        self.file(span.file)?.span_text(span)
    }

    /// Iterates over registered files in registration order.
    pub fn files(&self) -> impl Iterator<Item = &SourceFile> {
        self.files.iter()
    }
}

/// File-aware text lookup for stages that may see spans from several files.
///
/// Spans carry the identity of their owning file; [`Sources::Single`] only
/// knows one file while [`Sources::Map`] resolves every registered file.
#[derive(Clone, Copy, Debug)]
pub enum Sources<'a> {
    /// A single source file; spans from other files resolve to [`None`].
    Single(&'a SourceFile),
    /// Every file registered for the current compilation.
    Map(&'a SourceMap),
}

impl<'a> Sources<'a> {
    /// Returns the file owning `span`.
    #[must_use]
    pub fn file_of(self, span: Span) -> Option<&'a SourceFile> {
        match self {
            Sources::Single(file) => (span.file == file.id()).then_some(file),
            Sources::Map(map) => map.file(span.file),
        }
    }

    /// Returns the text covered by `span`, when it belongs to a known file.
    #[must_use]
    pub fn span_text(self, span: Span) -> Option<&'a str> {
        self.file_of(span)?.span_text(span)
    }

    /// Returns the text covered by `span`, empty when the span does not
    /// belong to a known file (mirrors the token-text fallback).
    #[must_use]
    pub fn text(self, span: Span) -> &'a str {
        self.span_text(span).unwrap_or_default()
    }
}

impl<'a> From<&'a SourceFile> for Sources<'a> {
    fn from(file: &'a SourceFile) -> Self {
        Sources::Single(file)
    }
}

impl<'a> From<&'a SourceMap> for Sources<'a> {
    fn from(map: &'a SourceMap) -> Self {
        Sources::Map(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_bom_and_normalizes_newlines() {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", "\u{feff}one\r\ntwo\rthree\n");
        let file = map.file(id).expect("registered file");
        assert_eq!(file.text(), "one\ntwo\nthree\n");
        assert!(file.had_bom());
        assert!(file.normalized_newlines());
        assert_eq!(file.line_count(), 4);
    }

    #[test]
    fn maps_offsets_to_one_based_positions() {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", "aβ\ncd");
        let file = map.file(id).expect("registered file");
        assert_eq!(file.line_col(0), Some(LineCol::new(1, 1)));
        assert_eq!(file.line_col(3), Some(LineCol::new(1, 3)));
        assert_eq!(file.line_col(4), Some(LineCol::new(2, 1)));
        assert_eq!(file.line_col(6), Some(LineCol::new(2, 3)));
        assert_eq!(file.line_col(2), None);
        assert_eq!(file.line_col(7), None);
    }

    #[test]
    fn slices_spans_on_character_boundaries() {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", "let β = 1;");
        let span = Span::new(id, 4, 6);
        assert_eq!(map.span_text(span), Some("β"));
        assert_eq!(map.span_text(Span::new(id, 5, 6)), None);
        assert_eq!(map.span_text(Span::new(id, 0, 99)), None);
        assert_eq!(map.span_text(Span::new(FileId::new(9), 0, 1)), None);
    }

    #[test]
    fn returns_line_text_without_newline() {
        let mut map = SourceMap::new();
        let id = map.add_file("test.coral", "one\ntwo\n");
        let file = map.file(id).expect("registered file");
        assert_eq!(file.line_text(1), Some("one"));
        assert_eq!(file.line_text(2), Some("two"));
        assert_eq!(file.line_text(3), Some(""));
        assert_eq!(file.line_text(0), None);
        assert_eq!(file.line_text(4), None);
    }

    #[test]
    fn reports_invalid_utf8_and_registers_lossy_file() {
        let mut map = SourceMap::new();
        let error = map
            .add_bytes("bad.coral", b"ok\xffbad")
            .expect_err("invalid UTF-8");
        assert_eq!(error.valid_up_to, 2);
        let file = map.file(error.file).expect("lossy file");
        assert!(file.text().contains('\u{fffd}'));
    }
}
