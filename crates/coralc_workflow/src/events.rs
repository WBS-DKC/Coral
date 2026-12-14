//! Streaming Workflow task events (design §3.5.7).
//!
//! A build with `--emit-workflow-events` streams one [`TaskEvent`] per line
//! as NDJSON. Events carry the task id, target, duration, artifact hashes,
//! structured diagnostics (`code` + `message_id` + typed arguments, never
//! localized text, §15.1) and the critical-path flag. Source contents and
//! absolute paths do not enter the stream.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::plan::TaskId;

/// Lifecycle kind of one task event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskEventKind {
    /// The scheduler queued the task.
    Scheduled,
    /// The action started.
    Started,
    /// The action completed successfully.
    Finished,
    /// The task was skipped because its outputs were already cached.
    Cached,
    /// The action failed.
    Failed,
    /// A `when` condition excluded the task.
    Pruned,
    /// The task never ran because a dependency failed or the build stopped.
    Blocked,
}

/// One typed diagnostic argument value.
///
/// Structured event diagnostics only admit locale-neutral scalars; span
/// references and lists stay out of the stream (spans would leak paths).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EventArg {
    /// Textual argument (plain text, type names and identifiers).
    String(String),
    /// Signed integer argument.
    Number(i64),
    /// Boolean argument.
    Bool(bool),
}

/// Locale-neutral diagnostic attached to a failed task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventDiagnostic {
    /// Stable error classification.
    pub code: String,
    /// Stable message identifier.
    pub message_id: String,
    /// Typed message arguments; omitted when empty.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, EventArg>,
}

/// One Workflow task lifecycle event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEvent {
    /// Lifecycle kind.
    pub event: TaskEventKind,
    /// Task identifier (same spelling as in the plan).
    pub task: TaskId,
    /// Build target: the `--target` triple, or `host`.
    pub target: String,
    /// Wall-clock duration of a terminal event, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Content hash of the task inputs (hex FNV-1a 64), when the phase
    /// records one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_hash: Option<String>,
    /// Content hash of the task outputs (hex FNV-1a 64), when the phase
    /// records one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_hash: Option<String>,
    /// Error diagnostics of a failed task; omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<EventDiagnostic>,
    /// Whether the task lies on the critical path of the plan.
    pub critical_path: bool,
}

impl TaskEvent {
    fn bare(
        event: TaskEventKind,
        task: TaskId,
        target: impl Into<String>,
        critical_path: bool,
    ) -> Self {
        Self {
            event,
            task,
            target: target.into(),
            duration_ms: None,
            input_hash: None,
            output_hash: None,
            diagnostics: Vec::new(),
            critical_path,
        }
    }

    /// Creates a `scheduled` event.
    #[must_use]
    pub fn scheduled(task: TaskId, target: impl Into<String>, critical_path: bool) -> Self {
        Self::bare(TaskEventKind::Scheduled, task, target, critical_path)
    }

    /// Creates a `started` event.
    #[must_use]
    pub fn started(task: TaskId, target: impl Into<String>, critical_path: bool) -> Self {
        Self::bare(TaskEventKind::Started, task, target, critical_path)
    }

    /// Creates a `finished` event.
    #[must_use]
    pub fn finished(
        task: TaskId,
        target: impl Into<String>,
        critical_path: bool,
        duration: Duration,
    ) -> Self {
        let mut event = Self::bare(TaskEventKind::Finished, task, target, critical_path);
        event.duration_ms = Some(duration_ms(duration));
        event
    }

    /// Creates a `failed` event carrying locale-neutral diagnostics.
    #[must_use]
    pub fn failed(
        task: TaskId,
        target: impl Into<String>,
        critical_path: bool,
        duration: Duration,
        diagnostics: Vec<EventDiagnostic>,
    ) -> Self {
        let mut event = Self::bare(TaskEventKind::Failed, task, target, critical_path);
        event.duration_ms = Some(duration_ms(duration));
        event.diagnostics = diagnostics;
        event
    }

    /// Creates a `blocked` event.
    #[must_use]
    pub fn blocked(task: TaskId, target: impl Into<String>, critical_path: bool) -> Self {
        Self::bare(TaskEventKind::Blocked, task, target, critical_path)
    }

    /// Creates a `cached` event.
    #[must_use]
    pub fn cached(task: TaskId, target: impl Into<String>, critical_path: bool) -> Self {
        Self::bare(TaskEventKind::Cached, task, target, critical_path)
    }

    /// Creates a `pruned` event.
    #[must_use]
    pub fn pruned(task: TaskId, target: impl Into<String>, critical_path: bool) -> Self {
        Self::bare(TaskEventKind::Pruned, task, target, critical_path)
    }

    /// Attaches the content hash of the task inputs.
    #[must_use]
    pub fn with_input_hash(mut self, hash: impl Into<String>) -> Self {
        self.input_hash = Some(hash.into());
        self
    }

    /// Attaches the content hash of the task outputs.
    #[must_use]
    pub fn with_output_hash(mut self, hash: impl Into<String>) -> Self {
        self.output_hash = Some(hash.into());
        self
    }

    /// Serializes the event as one NDJSON line (no trailing newline).
    ///
    /// # Errors
    ///
    /// Returns [`serde_json::Error`] when serialization fails; the event
    /// model is plain data, so this is a defensive path.
    pub fn to_json_line(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_kinds_use_snake_case_names() {
        let names = [
            (TaskEventKind::Scheduled, "\"scheduled\""),
            (TaskEventKind::Started, "\"started\""),
            (TaskEventKind::Finished, "\"finished\""),
            (TaskEventKind::Cached, "\"cached\""),
            (TaskEventKind::Failed, "\"failed\""),
            (TaskEventKind::Pruned, "\"pruned\""),
            (TaskEventKind::Blocked, "\"blocked\""),
        ];
        for (kind, expected) in names {
            assert_eq!(
                serde_json::to_string(&kind).expect("serialize kind"),
                expected
            );
        }
    }

    #[test]
    fn scheduled_and_finished_omit_unset_fields() {
        let scheduled = TaskEvent::scheduled(TaskId::new("typeck"), "host", true);
        let value: serde_json::Value =
            serde_json::from_str(&scheduled.to_json_line().expect("serialize")).expect("json");
        assert_eq!(value["event"], "scheduled");
        assert_eq!(value["task"], "typeck");
        assert_eq!(value["target"], "host");
        assert_eq!(value["critical_path"], true);
        assert!(value.get("duration_ms").is_none(), "{value}");
        assert!(value.get("diagnostics").is_none(), "{value}");

        let finished = TaskEvent::finished(
            TaskId::new("typeck"),
            "host",
            true,
            Duration::from_millis(7),
        );
        let value: serde_json::Value =
            serde_json::from_str(&finished.to_json_line().expect("serialize")).expect("json");
        assert_eq!(value["event"], "finished");
        assert_eq!(value["duration_ms"], 7);
    }

    #[test]
    fn failed_events_carry_structured_diagnostics() {
        let mut args = BTreeMap::new();
        args.insert("expected".to_owned(), EventArg::String("i32".to_owned()));
        args.insert("count".to_owned(), EventArg::Number(3));
        args.insert("moved".to_owned(), EventArg::Bool(true));
        let event = TaskEvent::failed(
            TaskId::new("typeck"),
            "x86_64-pc-windows-msvc",
            true,
            Duration::from_millis(1),
            vec![EventDiagnostic {
                code: "E-TY-001".to_owned(),
                message_id: "ty.mismatch".to_owned(),
                args,
            }],
        );
        let value: serde_json::Value =
            serde_json::from_str(&event.to_json_line().expect("serialize")).expect("json");
        assert_eq!(value["diagnostics"][0]["code"], "E-TY-001");
        assert_eq!(value["diagnostics"][0]["message_id"], "ty.mismatch");
        assert_eq!(value["diagnostics"][0]["args"]["expected"], "i32");
        assert_eq!(value["diagnostics"][0]["args"]["count"], 3);
        assert_eq!(value["diagnostics"][0]["args"]["moved"], true);
    }
}
