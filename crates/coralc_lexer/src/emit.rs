//! Deferred diagnostic builder used by the lexer and tree builder.
//!
//! The builder queues the diagnostic when it is dropped, so call sites can
//! either emit a diagnostic directly or chain `.with_arg(...)`.

use coralc_diag::{Diagnostic, DiagnosticArg};

pub(crate) struct PendingDiagnostic<'a> {
    sink: &'a mut Vec<Diagnostic>,
    diagnostic: Option<Diagnostic>,
}

impl<'a> PendingDiagnostic<'a> {
    pub(crate) fn new(sink: &'a mut Vec<Diagnostic>, diagnostic: Diagnostic) -> Self {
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
