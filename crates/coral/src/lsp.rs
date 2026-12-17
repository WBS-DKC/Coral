//! `coral lsp`: a stdio language server (design §14.3 `coral lsp`).
//!
//! First generation: the LSP base protocol (`Content-Length` framing) with
//! the initialize/shutdown/exit lifecycle and full-sync text documents whose
//! diagnostics come straight from the lexer/parser front-end. Positions are
//! Unicode scalar value indices, advertised as `utf-32`; no file access, no
//! code generation, and documents live only in memory.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};

use anyhow::{Context, Result};
use coralc_diag::{Diagnostic, FALLBACK_LOCALE, Localizer, Severity};
use coralc_lexer::build_token_trees;
use coralc_span::{SourceFile, SourceMap, Span};
use serde_json::{Value, json};

use crate::{EXIT_DIAGNOSTICS, EXIT_SUCCESS};

/// Serves the language protocol on stdin/stdout until `exit` or EOF.
pub(crate) fn run() -> Result<u8> {
    let localizer = Localizer::builtin().context("loading the built-in locale packs")?;
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut output = stdout.lock();
    let mut server = Server {
        documents: HashMap::new(),
        localizer,
        shutdown: false,
    };
    loop {
        let Some(incoming) = read_message(&mut input)? else {
            return Ok(if server.shutdown {
                EXIT_SUCCESS
            } else {
                EXIT_DIAGNOSTICS
            });
        };
        let (messages, exit) = server.handle(incoming);
        for message in &messages {
            write_message(&mut output, message)?;
        }
        if exit {
            return Ok(if server.shutdown {
                EXIT_SUCCESS
            } else {
                EXIT_DIAGNOSTICS
            });
        }
    }
}

/// One inbound frame.
#[derive(Debug)]
enum Incoming {
    Message(Value),
    /// A frame the protocol layer could not turn into a request; the reason is
    /// reported to the client and the session continues.
    Malformed(&'static str),
}

/// Largest frame body the server reads. Whatever is connected to stdin must not
/// be able to make the server allocate an announced size.
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Reads one `Content-Length`-framed JSON message; `None` ends the stream.
///
/// Framing faults come back as `Incoming::Malformed` instead of as errors:
/// ending here would drop the editor's session over one bad frame, while the
/// base protocol asks for ignoring unknown headers and reporting parse errors.
fn read_message(input: &mut impl BufRead) -> Result<Option<Incoming>> {
    let mut content_length: Option<usize> = None;
    let mut fault: Option<&'static str> = None;
    let mut started = false;
    let mut line = String::new();
    loop {
        line.clear();
        let read = input
            .read_line(&mut line)
            .context("reading an LSP header line")?;
        if read == 0 {
            return Ok(if started {
                Some(Incoming::Malformed(
                    "unexpected end of input in a header block",
                ))
            } else {
                None
            });
        }
        started = true;
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            break;
        }
        let Some((name, value)) = header.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            match value.trim().parse::<usize>() {
                Ok(length) if length <= MAX_FRAME_BYTES => content_length = Some(length),
                Ok(_) => fault = Some("Content-Length exceeds the frame limit"),
                Err(_) => fault = Some("Content-Length is not a byte count"),
            }
        }
    }
    if let Some(fault) = fault {
        return Ok(Some(Incoming::Malformed(fault)));
    }
    let Some(length) = content_length else {
        return Ok(Some(Incoming::Malformed(
            "LSP headers carried no Content-Length",
        )));
    };
    let mut body = vec![0_u8; length];
    if !read_body(input, &mut body)? {
        return Ok(Some(Incoming::Malformed(
            "unexpected end of input in a frame body",
        )));
    }
    Ok(Some(match serde_json::from_slice(&body) {
        Ok(value) => Incoming::Message(value),
        Err(_) => Incoming::Malformed("frame body is not valid JSON"),
    }))
}

/// Fills `body` from `input`; `false` when the stream ends before it is full.
fn read_body(input: &mut impl BufRead, body: &mut [u8]) -> Result<bool> {
    let mut filled = 0;
    while filled < body.len() {
        let read = input
            .read(&mut body[filled..])
            .context("reading an LSP body")?;
        if read == 0 {
            return Ok(false);
        }
        filled += read;
    }
    Ok(true)
}

/// Writes one `Content-Length`-framed JSON message.
fn write_message(output: &mut impl Write, message: &Value) -> Result<()> {
    let body = serde_json::to_string(message).context("serializing an LSP message")?;
    write!(output, "Content-Length: {}\r\n\r\n", body.len()).context("writing an LSP header")?;
    output
        .write_all(body.as_bytes())
        .context("writing an LSP body")?;
    output.flush().context("flushing an LSP message")
}

fn response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

struct Server {
    documents: HashMap<String, String>,
    localizer: Localizer,
    shutdown: bool,
}

impl Server {
    /// Handles one message; returns replies to write and whether to exit.
    fn handle(&mut self, incoming: Incoming) -> (Vec<Value>, bool) {
        let message = match incoming {
            Incoming::Malformed(reason) => {
                return (vec![error_response(&Value::Null, -32700, reason)], false);
            }
            Incoming::Message(message) => message,
        };
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // A response from the client; nothing to answer.
            return (Vec::new(), false);
        };
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "initialize" => {
                let result = json!({
                    "capabilities": {
                        "textDocumentSync": 1,
                        "positionEncoding": "utf-32",
                    },
                    "serverInfo": {"name": "coral-lsp", "version": env!("CARGO_PKG_VERSION")},
                });
                (vec![response(id.unwrap_or(Value::Null), result)], false)
            }
            "initialized" | "$/cancelRequest" | "textDocument/didSave" => (Vec::new(), false),
            "shutdown" => {
                self.shutdown = true;
                (
                    vec![response(id.unwrap_or(Value::Null), Value::Null)],
                    false,
                )
            }
            "exit" => (Vec::new(), true),
            "textDocument/didOpen" => (self.did_open(&params), false),
            "textDocument/didChange" => (self.did_change(&params), false),
            "textDocument/didClose" => (self.did_close(&params), false),
            _ => match id {
                Some(id) => (
                    vec![error_response(
                        &id,
                        -32601,
                        &format!("method `{method}` is not supported"),
                    )],
                    false,
                ),
                None => (Vec::new(), false),
            },
        }
    }

    fn did_open(&mut self, params: &Value) -> Vec<Value> {
        let Some(document) = params.get("textDocument") else {
            return Vec::new();
        };
        let (Some(uri), Some(text)) = (
            document.get("uri").and_then(Value::as_str),
            document.get("text").and_then(Value::as_str),
        ) else {
            return Vec::new();
        };
        self.documents.insert(uri.to_owned(), text.to_owned());
        vec![self.publish(uri)]
    }

    fn did_change(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = document_uri(params) else {
            return Vec::new();
        };
        if let Some(text) = params
            .get("contentChanges")
            .and_then(Value::as_array)
            .and_then(|changes| changes.last())
            .and_then(|change| change.get("text"))
            .and_then(Value::as_str)
        {
            self.documents.insert(uri.to_owned(), text.to_owned());
        }
        vec![self.publish(uri)]
    }

    fn did_close(&mut self, params: &Value) -> Vec<Value> {
        let Some(uri) = document_uri(params) else {
            return Vec::new();
        };
        self.documents.remove(uri);
        vec![json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": []},
        })]
    }

    fn publish(&self, uri: &str) -> Value {
        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": self.document_diagnostics(uri)},
        })
    }

    /// Runs the lexer/parser front-end over the in-memory document.
    fn document_diagnostics(&self, uri: &str) -> Vec<Value> {
        let Some(text) = self.documents.get(uri) else {
            return Vec::new();
        };
        let mut map = SourceMap::new();
        let id = map.add_file(uri, text.as_str());
        let Some(file) = map.file(id) else {
            return Vec::new();
        };
        let lexed = coralc_lexer::lex(file);
        let mut diagnostics = lexed.diagnostics;
        diagnostics.extend(build_token_trees(file, &lexed.tokens).diagnostics);
        diagnostics.extend(coralc_parser::parse(file, &lexed.tokens).diagnostics);
        coralc_diag::sort_diagnostics(&mut diagnostics);
        diagnostics
            .iter()
            .map(|diagnostic| to_lsp(file, &self.localizer, diagnostic))
            .collect()
    }
}

fn document_uri(params: &Value) -> Option<&str> {
    params
        .get("textDocument")
        .and_then(|document| document.get("uri"))
        .and_then(Value::as_str)
}

fn to_lsp(file: &SourceFile, localizer: &Localizer, diagnostic: &Diagnostic) -> Value {
    let rendered = localizer.render(diagnostic, FALLBACK_LOCALE);
    json!({
        "range": span_range(file, diagnostic.primary_span),
        "severity": match rendered.severity {
            Severity::Error => 1,
            Severity::Warning => 2,
            Severity::Info => 3,
        },
        "code": rendered.code,
        "source": "coralc",
        "message": rendered.message,
    })
}

/// Converts a span to a zero-based LSP range over Unicode scalar columns.
fn span_range(file: &SourceFile, span: Span) -> Value {
    let start = file.line_col(span.start);
    let end = file.line_col(span.end);
    let (start_line, start_column) =
        start.map_or((1, 1), |position| (position.line, position.column));
    let (mut end_line, mut end_column) = end.map_or((start_line, start_column + 1), |position| {
        (position.line, position.column)
    });
    if (end_line, end_column) < (start_line, start_column) {
        end_line = start_line;
        end_column = start_column + 1;
    }
    json!({
        "start": {"line": start_line - 1, "character": start_column - 1},
        "end": {"line": end_line - 1, "character": end_column - 1},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        Server {
            documents: HashMap::new(),
            localizer: Localizer::builtin().expect("built-in locale packs"),
            shutdown: false,
        }
    }

    #[test]
    fn reads_content_length_framed_messages() {
        let mut input = io::Cursor::new(
            b"Content-Length: 8\r\nContent-Type: application/vscode-jsonrpc\r\n\r\n{\"a\": 1}Content-Length: 2\n\n{}"
                .to_vec(),
        );
        let Some(Incoming::Message(first)) = read_message(&mut input).expect("first") else {
            panic!("the first frame parses");
        };
        assert_eq!(first["a"], 1);
        let Some(Incoming::Message(second)) = read_message(&mut input).expect("second") else {
            panic!("the second frame parses");
        };
        assert_eq!(second, json!({}));
        assert!(read_message(&mut input).expect("end").is_none());
    }

    #[test]
    fn malformed_json_is_reported() {
        let mut input = io::Cursor::new(b"Content-Length: 3\r\n\r\nxyz".to_vec());
        assert!(matches!(
            read_message(&mut input).expect("frame"),
            Some(Incoming::Malformed(_))
        ));
    }

    #[test]
    fn an_oversized_frame_is_refused_without_allocating() {
        // A declared length far above any real body must be answered, not read.
        let mut input = io::Cursor::new(
            b"Content-Length: 18446744073709551615\r\n\r\nContent-Length: 8\r\n\r\n{\"a\": 1}"
                .to_vec(),
        );
        assert!(matches!(
            read_message(&mut input).expect("oversized frame"),
            Some(Incoming::Malformed(reason)) if reason.contains("limit")
        ));
        let Some(Incoming::Message(next)) = read_message(&mut input).expect("next frame") else {
            panic!("the following frame still parses");
        };
        assert_eq!(next["a"], 1);
    }

    #[test]
    fn a_missing_content_length_is_answered() {
        let mut input = io::Cursor::new(
            b"Content-Type: application/vscode-jsonrpc\r\n\r\nContent-Length: 8\r\n\r\n{\"a\": 1}"
                .to_vec(),
        );
        assert!(matches!(
            read_message(&mut input).expect("header-less frame"),
            Some(Incoming::Malformed(reason)) if reason.contains("Content-Length")
        ));
        let Some(Incoming::Message(next)) = read_message(&mut input).expect("next frame") else {
            panic!("the following frame still parses");
        };
        assert_eq!(next["a"], 1);
    }

    #[test]
    fn a_truncated_body_is_answered_and_the_stream_ends_cleanly() {
        let mut input = io::Cursor::new(b"Content-Length: 40\r\n\r\n{\"a\": 1}".to_vec());
        assert!(matches!(
            read_message(&mut input).expect("short frame"),
            Some(Incoming::Malformed(reason)) if reason.contains("body")
        ));
        assert!(read_message(&mut input).expect("end").is_none());
    }

    #[test]
    fn a_non_numeric_content_length_is_answered() {
        let mut input = io::Cursor::new(b"Content-Length: many\r\n\r\n{}".to_vec());
        assert!(matches!(
            read_message(&mut input).expect("bad length"),
            Some(Incoming::Malformed(reason)) if reason.contains("byte count")
        ));
    }

    #[test]
    fn framing_faults_still_reply_and_keep_the_lifecycle() {
        let mut server = server();
        let (replies, exit) = server.handle(Incoming::Malformed("frame body is not valid JSON"));
        assert!(!exit, "a bad frame never ends the session");
        assert_eq!(replies[0]["error"]["code"], -32700);
        assert!(replies[0]["id"].is_null());
    }

    #[test]
    fn frontend_diagnostics_are_mapped() {
        let mut server = server();
        server.documents.insert(
            "file:///bad.coral".to_owned(),
            "fn main() -> i32 { let }\n".to_owned(),
        );
        let diagnostics = server.document_diagnostics("file:///bad.coral");
        assert!(!diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(diagnostics[0]["severity"], 1);
        assert!(
            diagnostics[0]["code"]
                .as_str()
                .is_some_and(|code| code.starts_with("E-")),
            "{diagnostics:?}"
        );
        assert_eq!(diagnostics[0]["range"]["start"]["line"], 0);
        server.documents.insert(
            "file:///ok.coral".to_owned(),
            "fn main() -> i32 { 0 }\n".to_owned(),
        );
        assert!(server.document_diagnostics("file:///ok.coral").is_empty());
    }

    #[test]
    fn initialize_advertises_full_sync() {
        let mut server = server();
        let (replies, exit) = server.handle(Incoming::Message(json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}
        })));
        assert!(!exit);
        assert_eq!(replies[0]["result"]["capabilities"]["textDocumentSync"], 1);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "coral-lsp");
    }

    #[test]
    fn shutdown_gates_the_exit_code() {
        let mut server = server();
        let (replies, exit) = server.handle(Incoming::Message(json!({
            "jsonrpc": "2.0", "id": 2, "method": "shutdown", "params": null
        })));
        assert!(!exit);
        assert!(replies[0]["result"].is_null());
        assert!(server.shutdown);
        let (replies, exit) = server.handle(Incoming::Message(json!({
            "jsonrpc": "2.0", "method": "exit", "params": null
        })));
        assert!(replies.is_empty());
        assert!(exit);
    }
}
