//! Per-stage diagnostic budget shared by the front-end stages.
//!
//! A stage that keeps failing on pathological input can otherwise push
//! megabytes of diagnostics into the render path. The budget bounds that: the
//! first `limit` diagnostics are reported and the rest collapse into one
//! summary diagnostic.

use coralc_span::Span;

use crate::{Diagnostic, Severity, messages, sort_diagnostics};

/// Diagnostics a single stage reports before it starts suppressing.
pub const STAGE_DIAGNOSTIC_LIMIT: usize = 64;

/// Collects one stage's diagnostics under a fixed cap.
#[derive(Clone, Debug)]
pub struct DiagnosticBudget {
    diagnostics: Vec<Diagnostic>,
    limit: usize,
    suppressed: usize,
    anchor: Option<Span>,
}

impl Default for DiagnosticBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl DiagnosticBudget {
    /// Budget with [`STAGE_DIAGNOSTIC_LIMIT`] as the cap.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limit(STAGE_DIAGNOSTIC_LIMIT)
    }

    /// Budget that reports at most `limit` diagnostics.
    #[must_use]
    pub fn with_limit(limit: usize) -> Self {
        Self {
            diagnostics: Vec::new(),
            limit,
            suppressed: 0,
            anchor: None,
        }
    }

    /// Records a diagnostic, or counts it as suppressed past the cap.
    pub fn push(&mut self, diagnostic: Diagnostic) {
        if self.diagnostics.len() >= self.limit {
            self.suppressed = self.suppressed.saturating_add(1);
            return;
        }
        self.anchor = self.anchor.or(Some(diagnostic.primary_span));
        self.diagnostics.push(diagnostic);
    }

    /// Number of diagnostics collapsed into the summary.
    #[must_use]
    pub fn suppressed(&self) -> usize {
        self.suppressed
    }

    /// Diagnostics recorded so far, in emission order.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Records diagnostics from another source under the same cap.
    pub fn extend(&mut self, incoming: impl IntoIterator<Item = Diagnostic>) {
        for diagnostic in incoming {
            self.push(diagnostic);
        }
    }

    /// Number of diagnostics recorded so far.
    #[must_use]
    pub fn len(&self) -> usize {
        self.diagnostics.len()
    }

    /// Whether nothing was recorded yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.diagnostics.is_empty()
    }

    /// Whether the next diagnostic would be suppressed.
    #[must_use]
    pub fn is_exhausted(&self) -> bool {
        self.diagnostics.len() >= self.limit
    }

    /// Sorts the recorded diagnostics and appends the suppression summary.
    #[must_use]
    pub fn finish(mut self) -> Vec<Diagnostic> {
        sort_diagnostics(&mut self.diagnostics);
        if let (true, Some(span)) = (self.suppressed > 0, self.anchor) {
            let summary = Diagnostic::new(
                messages::DIAG_BUDGET_CODE,
                messages::DIAG_TOO_MANY_DIAGNOSTICS,
                Severity::Info,
                span,
            )
            .with_arg("count", i64::try_from(self.suppressed).unwrap_or(i64::MAX))
            .with_arg("limit", i64::try_from(self.limit).unwrap_or(i64::MAX));
            self.diagnostics.push(summary);
        }
        self.diagnostics
    }
}

#[cfg(test)]
mod tests {
    use coralc_span::{FileId, Span};

    use super::*;
    use crate::DiagnosticArg;
    use crate::catalog::Catalog;

    fn diagnostic(offset: u32) -> Diagnostic {
        Diagnostic::error(
            messages::LEX_CODE,
            messages::LEX_INVALID_UTF8,
            Span::new(FileId::new(0), offset, offset + 1),
        )
        .with_arg("offset", i64::from(offset))
    }

    #[test]
    fn budget_caps_and_summarizes_suppressed_diagnostics() {
        let mut budget = DiagnosticBudget::with_limit(3);
        for offset in 0..10 {
            budget.push(diagnostic(offset));
        }
        assert_eq!(budget.suppressed(), 7);
        let diagnostics = budget.finish();
        assert_eq!(diagnostics.len(), 4);
        assert_eq!(
            diagnostics[3].message_id.as_str(),
            messages::DIAG_TOO_MANY_DIAGNOSTICS
        );
        assert_eq!(diagnostics[3].args["count"], DiagnosticArg::Number(7));
        assert_eq!(diagnostics[3].args["limit"], DiagnosticArg::Number(3));
    }

    #[test]
    fn budget_under_the_cap_adds_no_summary() {
        let mut budget = DiagnosticBudget::new();
        for offset in 0..3 {
            budget.push(diagnostic(offset));
        }
        assert_eq!(budget.suppressed(), 0);
        assert_eq!(budget.finish().len(), 3);
        assert!(DiagnosticBudget::new().finish().is_empty());
    }

    #[test]
    fn summary_conforms_to_catalog() {
        let mut budget = DiagnosticBudget::with_limit(1);
        budget.push(diagnostic(0));
        budget.push(diagnostic(1));
        let diagnostics = budget.finish();
        let catalog = Catalog::embedded().expect("embedded catalog");
        for diagnostic in &diagnostics {
            catalog
                .validate_diagnostic(diagnostic)
                .expect("catalogued diagnostic");
        }
    }
}
