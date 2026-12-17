//! Deferred diagnostic builder used by the lexer and tree builder.
//!
//! The builder queues the diagnostic when it is dropped, so call sites can
//! either emit a diagnostic directly or chain `.with_arg(...)`.

use coralc_diag::{Diagnostic, DiagnosticArg, DiagnosticBudget, messages};
use coralc_span::Span;

/// Shared error entry point for the lexer and tree builder.
pub(crate) trait ErrorEmitter {
    /// Sink that receives the queued diagnostics.
    fn diagnostics_mut(&mut self) -> &mut DiagnosticBudget;

    /// Queues a lexer error diagnostic that call sites may extend with args.
    fn error(&mut self, message_id: &'static str, span: Span) -> PendingDiagnostic<'_> {
        PendingDiagnostic::new(
            self.diagnostics_mut(),
            Diagnostic::error(messages::LEX_CODE, message_id, span),
        )
    }
}

pub(crate) struct PendingDiagnostic<'a> {
    sink: &'a mut DiagnosticBudget,
    diagnostic: Option<Diagnostic>,
}

impl<'a> PendingDiagnostic<'a> {
    pub(crate) fn new(sink: &'a mut DiagnosticBudget, diagnostic: Diagnostic) -> Self {
        Self {
            sink,
            diagnostic: Some(diagnostic),
        }
    }

    pub(crate) fn with_arg(
        mut self,
        name: impl Into<String>,
        value: impl Into<DiagnosticArg>,
    ) -> Self {
        if let Some(diagnostic) = self.diagnostic.take() {
            self.diagnostic = Some(diagnostic.with_arg(name, value));
        }
        self
    }
}

impl Drop for PendingDiagnostic<'_> {
    fn drop(&mut self) {
        if let Some(diagnostic) = self.diagnostic.take() {
            self.sink.push(diagnostic);
        }
    }
}
