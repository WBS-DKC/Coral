//! Offline replay of a recorded Workflow event log (design §3.5.7).
//!
//! [`Replay::parse`] reads the NDJSON lines written by
//! `coralc --emit-workflow-events`, validates the task lifecycle ordering and
//! rebuilds the build timeline from the recorded durations. Events carry
//! durations but no absolute timestamps, so the reconstruction is a
//! sequential chain: each task starts where the previous terminal event
//! ended. Overlapping (parallel) executions cannot be recovered until the
//! event schema grows timestamps.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use thiserror::Error;

use crate::events::{EventArg, EventDiagnostic, TaskEvent, TaskEventKind};
use crate::plan::TaskId;

/// Lifecycle inconsistencies in a replayed event log.
#[derive(Debug, Error)]
pub enum ReplayError {
    /// The log contains no events.
    #[error("the event log is empty")]
    Empty,
    /// A line is not a JSON Workflow event.
    #[error("line {line}: invalid event: {source}")]
    Json {
        /// 1-based line number of the offending event.
        line: usize,
        /// Underlying parse error.
        #[source]
        source: serde_json::Error,
    },
    /// The lifecycle ordering of one task is inconsistent.
    #[error("line {line}: task `{task}` {detail}")]
    Lifecycle {
        /// 1-based line number of the offending event.
        line: usize,
        /// Task identifier the event names.
        task: TaskId,
        /// Human-readable invariant violation.
        detail: &'static str,
    },
}

/// Reconstruction state of one task while the log is replayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskState {
    /// Only the `scheduled` event was seen.
    Scheduled,
    /// A `started` event opened the task at this clock.
    Open { start_ms: u64 },
    /// A terminal event closed the task.
    Terminal,
}

struct TaskRecord {
    state: TaskState,
    target: String,
}

/// Terminal status of one timeline entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryStatus {
    /// The task ran to completion.
    Finished,
    /// The task ran and failed.
    Failed,
    /// The task's outputs were already cached and it was skipped.
    Cached,
}

impl EntryStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::Failed => "failed",
            Self::Cached => "cached",
        }
    }
}

/// One terminal task of the replayed timeline.
#[derive(Clone, Debug)]
pub struct Entry {
    task: TaskId,
    start_ms: u64,
    end_ms: u64,
    status: EntryStatus,
    diagnostics: Vec<EventDiagnostic>,
}

/// A replayed build: summary counts plus the reconstructed timeline.
#[derive(Clone, Debug)]
pub struct Replay {
    tasks: usize,
    finished: usize,
    failed: usize,
    cached: usize,
    pruned: usize,
    blocked: usize,
    wall_ms: u64,
    critical_ms: u64,
    targets: String,
    entries: Vec<Entry>,
    pruned_ids: Vec<TaskId>,
    blocked_ids: Vec<TaskId>,
}

impl Replay {
    /// Parses and validates an event log, rebuilding the timeline.
    ///
    /// # Errors
    ///
    /// Returns [`ReplayError::Empty`] for a log without events,
    /// [`ReplayError::Json`] for a line that is not a Workflow event, and
    /// [`ReplayError::Lifecycle`] when the events of one task violate the
    /// schedule/start/terminal ordering.
    pub fn parse(text: &str) -> Result<Self, ReplayError> {
        let mut replay = Self {
            tasks: 0,
            finished: 0,
            failed: 0,
            cached: 0,
            pruned: 0,
            blocked: 0,
            wall_ms: 0,
            critical_ms: 0,
            targets: String::new(),
            entries: Vec::new(),
            pruned_ids: Vec::new(),
            blocked_ids: Vec::new(),
        };
        let mut records = BTreeMap::new();
        let mut targets = BTreeSet::new();
        let mut saw_event = false;
        let mut last_line = 0;
        for (index, line) in text.lines().enumerate() {
            let line_number = index + 1;
            if line.trim().is_empty() {
                continue;
            }
            let event: TaskEvent =
                serde_json::from_str(line).map_err(|source| ReplayError::Json {
                    line: line_number,
                    source,
                })?;
            saw_event = true;
            last_line = line_number;
            targets.insert(event.target.clone());
            replay.apply(event, line_number, &mut records)?;
        }
        if !saw_event {
            return Err(ReplayError::Empty);
        }
        // A truncated log ends before every scheduled task reached a terminal
        // event; accepting it would report a partial build as a clean one.
        for (task, record) in &records {
            let detail = match record.state {
                TaskState::Terminal => continue,
                TaskState::Scheduled => "is scheduled but never terminated",
                TaskState::Open { .. } => "is started but never terminated",
            };
            return Err(ReplayError::Lifecycle {
                line: last_line,
                task: task.clone(),
                detail,
            });
        }
        replay.targets = targets.into_iter().collect::<Vec<_>>().join(", ");
        Ok(replay)
    }

    /// Folds one event into the lifecycle state and the timeline.
    fn apply(
        &mut self,
        event: TaskEvent,
        line: usize,
        records: &mut BTreeMap<TaskId, TaskRecord>,
    ) -> Result<(), ReplayError> {
        let kind = event.event;
        let task = event.task.clone();
        let name = task.clone();
        let lifecycle = move |detail: &'static str| ReplayError::Lifecycle {
            line,
            task: name.clone(),
            detail,
        };
        if kind == TaskEventKind::Scheduled {
            if records.contains_key(&task) {
                return Err(lifecycle("is scheduled more than once"));
            }
            records.insert(
                task,
                TaskRecord {
                    state: TaskState::Scheduled,
                    target: event.target,
                },
            );
            self.tasks += 1;
            return Ok(());
        }
        let missing = match kind {
            TaskEventKind::Started => "starts without being scheduled",
            TaskEventKind::Finished => "finishes without being scheduled",
            TaskEventKind::Failed => "fails without being scheduled",
            TaskEventKind::Cached => "is cached without being scheduled",
            TaskEventKind::Pruned => "is pruned without being scheduled",
            TaskEventKind::Blocked => "is blocked without being scheduled",
            TaskEventKind::Scheduled => unreachable!("handled above"),
        };
        let Some(record) = records.get_mut(&task) else {
            return Err(lifecycle(missing));
        };
        if record.target != event.target {
            return Err(lifecycle("mixes two build targets"));
        }
        match kind {
            TaskEventKind::Started => match record.state {
                TaskState::Scheduled => {
                    record.state = TaskState::Open {
                        start_ms: self.wall_ms,
                    };
                }
                TaskState::Open { .. } => return Err(lifecycle("starts more than once")),
                TaskState::Terminal => {
                    return Err(lifecycle("starts after it already terminated"));
                }
            },
            TaskEventKind::Finished | TaskEventKind::Failed => {
                let start_ms = match record.state {
                    TaskState::Open { start_ms } => start_ms,
                    TaskState::Terminal => {
                        return Err(lifecycle("reaches a second terminal event"));
                    }
                    TaskState::Scheduled => {
                        return Err(lifecycle(match kind {
                            TaskEventKind::Finished => "finishes without being started",
                            _ => "fails without being started",
                        }));
                    }
                };
                let duration_ms = event.duration_ms.unwrap_or(0);
                let end_ms = start_ms.saturating_add(duration_ms);
                self.wall_ms = self.wall_ms.max(end_ms);
                if event.critical_path {
                    self.critical_ms = self.critical_ms.saturating_add(duration_ms);
                }
                let status = match kind {
                    TaskEventKind::Finished => EntryStatus::Finished,
                    _ => EntryStatus::Failed,
                };
                match status {
                    EntryStatus::Finished => self.finished += 1,
                    EntryStatus::Failed => self.failed += 1,
                    EntryStatus::Cached => {}
                }
                record.state = TaskState::Terminal;
                self.entries.push(Entry {
                    task,
                    start_ms,
                    end_ms,
                    status,
                    diagnostics: event.diagnostics,
                });
            }
            TaskEventKind::Cached => {
                match record.state {
                    TaskState::Scheduled => {}
                    TaskState::Open { .. } => return Err(lifecycle("is cached after it started")),
                    TaskState::Terminal => {
                        return Err(lifecycle("reaches a second terminal event"));
                    }
                }
                record.state = TaskState::Terminal;
                self.cached += 1;
                self.entries.push(Entry {
                    task,
                    start_ms: self.wall_ms,
                    end_ms: self.wall_ms,
                    status: EntryStatus::Cached,
                    diagnostics: Vec::new(),
                });
            }
            TaskEventKind::Pruned => {
                match record.state {
                    TaskState::Scheduled => {}
                    TaskState::Open { .. } => return Err(lifecycle("is pruned after it started")),
                    TaskState::Terminal => {
                        return Err(lifecycle("reaches a second terminal event"));
                    }
                }
                record.state = TaskState::Terminal;
                self.pruned += 1;
                self.pruned_ids.push(task);
            }
            TaskEventKind::Blocked => {
                match record.state {
                    TaskState::Scheduled => {}
                    TaskState::Open { .. } => return Err(lifecycle("is blocked after it started")),
                    TaskState::Terminal => {
                        return Err(lifecycle("reaches a second terminal event"));
                    }
                }
                record.state = TaskState::Terminal;
                self.blocked += 1;
                self.blocked_ids.push(task);
            }
            TaskEventKind::Scheduled => unreachable!("handled above"),
        }
        Ok(())
    }

    /// Whether the replayed build ended with failures or blocked tasks.
    #[must_use]
    pub fn has_failures(&self) -> bool {
        self.failed > 0 || self.blocked > 0
    }

    /// Renders the replayed build as a deterministic text report.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "workflow replay: {} tasks, {} finished, {} cached, {} pruned, {} failed, {} blocked",
            self.tasks, self.finished, self.cached, self.pruned, self.failed, self.blocked
        );
        let _ = writeln!(out, "target: {}", self.targets);
        let _ = writeln!(
            out,
            "wall: {} ms (critical path {} ms)",
            self.wall_ms, self.critical_ms
        );
        let _ = writeln!(out, "timeline:");
        for entry in &self.entries {
            let _ = writeln!(
                out,
                "{:>6} -> {:>6} ms  {:<28}  {}",
                entry.start_ms,
                entry.end_ms,
                entry.task.as_str(),
                entry.status.as_str()
            );
        }
        for entry in self
            .entries
            .iter()
            .filter(|entry| entry.status == EntryStatus::Failed)
        {
            let mut line = format!("failed: {}", entry.task.as_str());
            for diagnostic in &entry.diagnostics {
                let _ = write!(line, " [{} {}", diagnostic.code, diagnostic.message_id);
                for (name, value) in &diagnostic.args {
                    let _ = write!(line, " {name}={}", arg_text(value));
                }
                line.push(']');
            }
            let _ = writeln!(out, "{line}");
        }
        if !self.pruned_ids.is_empty() {
            let _ = writeln!(out, "pruned: {}", join_ids(&self.pruned_ids));
        }
        if !self.blocked_ids.is_empty() {
            let _ = writeln!(out, "blocked: {}", join_ids(&self.blocked_ids));
        }
        out
    }
}

fn join_ids(ids: &[TaskId]) -> String {
    ids.iter()
        .map(TaskId::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

fn arg_text(value: &EventArg) -> String {
    match value {
        EventArg::String(text) => text.clone(),
        EventArg::Number(number) => number.to_string(),
        EventArg::Bool(flag) => flag.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn text_of(events: &[TaskEvent]) -> String {
        let mut text = String::new();
        for event in events {
            text.push_str(&event.to_json_line().expect("serialize event"));
            text.push('\n');
        }
        text
    }

    #[test]
    fn replay_reconstructs_a_sequential_timeline() {
        let parse = TaskId::new("parse_file:main.coral");
        let typeck = TaskId::new("typeck");
        let text = text_of(&[
            TaskEvent::scheduled(parse.clone(), "host", true),
            TaskEvent::scheduled(typeck.clone(), "host", true),
            TaskEvent::started(parse.clone(), "host", true),
            TaskEvent::finished(parse.clone(), "host", true, Duration::from_millis(3)),
            TaskEvent::started(typeck.clone(), "host", true),
            TaskEvent::finished(typeck.clone(), "host", true, Duration::from_millis(2)),
        ]);
        let replay = Replay::parse(&text).expect("replay parses");
        assert_eq!(replay.tasks, 2);
        assert_eq!(replay.finished, 2);
        assert_eq!(replay.wall_ms, 5);
        assert_eq!(replay.critical_ms, 5);
        assert!(!replay.has_failures());
        let rendered = replay.render();
        assert!(
            rendered.contains(
                "workflow replay: 2 tasks, 2 finished, 0 cached, 0 pruned, 0 failed, 0 blocked"
            ),
            "{rendered}"
        );
        assert!(rendered.contains("target: host"), "{rendered}");
        assert!(
            rendered.contains("wall: 5 ms (critical path 5 ms)"),
            "{rendered}"
        );
        let first = rendered.find("parse_file:main.coral").expect("first task");
        let second = rendered.find("typeck").expect("second task");
        assert!(
            first < second,
            "the timeline keeps the recorded order: {rendered}"
        );
    }

    #[test]
    fn replay_reports_failures_and_blocked_tasks() {
        let typeck = TaskId::new("typeck");
        let build_mir = TaskId::new("build_mir");
        let mut args = BTreeMap::new();
        args.insert("expected".to_owned(), EventArg::String("i32".to_owned()));
        args.insert("count".to_owned(), EventArg::Number(3));
        let text = text_of(&[
            TaskEvent::scheduled(typeck.clone(), "host", true),
            TaskEvent::scheduled(build_mir.clone(), "host", true),
            TaskEvent::started(typeck.clone(), "host", true),
            TaskEvent::failed(
                typeck.clone(),
                "host",
                true,
                Duration::from_millis(1),
                vec![EventDiagnostic {
                    code: "E-TY-002".to_owned(),
                    message_id: "ty.mismatch".to_owned(),
                    args,
                }],
            ),
            TaskEvent::blocked(build_mir.clone(), "host", true),
        ]);
        let replay = Replay::parse(&text).expect("replay parses");
        assert!(replay.has_failures());
        assert_eq!(replay.failed, 1);
        assert_eq!(replay.blocked, 1);
        let rendered = replay.render();
        assert!(rendered.contains("1 failed, 1 blocked"), "{rendered}");
        assert!(
            rendered.contains("failed: typeck [E-TY-002 ty.mismatch count=3 expected=i32]"),
            "{rendered}"
        );
        assert!(rendered.contains("blocked: build_mir"), "{rendered}");
    }

    #[test]
    fn replay_counts_cached_and_pruned_tasks() {
        let cached = TaskId::new("parse_file:main.coral");
        let pruned = TaskId::new("cfg_expand:main.coral");
        let typeck = TaskId::new("typeck");
        let text = text_of(&[
            TaskEvent::scheduled(cached.clone(), "host", true),
            TaskEvent::scheduled(pruned.clone(), "host", true),
            TaskEvent::scheduled(typeck.clone(), "host", true),
            TaskEvent::cached(cached.clone(), "host", true),
            TaskEvent::pruned(pruned.clone(), "host", true),
            TaskEvent::started(typeck.clone(), "host", true),
            TaskEvent::finished(typeck.clone(), "host", true, Duration::from_millis(4)),
        ]);
        let replay = Replay::parse(&text).expect("replay parses");
        assert!(
            !replay.has_failures(),
            "cache hits and pruning are not failures"
        );
        assert_eq!((replay.finished, replay.cached, replay.pruned), (1, 1, 1));
        assert_eq!(replay.wall_ms, 4);
        let rendered = replay.render();
        assert!(
            rendered.contains("3 tasks, 1 finished, 1 cached, 1 pruned, 0 failed, 0 blocked"),
            "{rendered}"
        );
        assert!(
            rendered.contains("pruned: cfg_expand:main.coral"),
            "{rendered}"
        );
    }

    #[test]
    fn replay_rejects_malformed_or_inconsistent_logs() {
        assert!(matches!(Replay::parse(""), Err(ReplayError::Empty)));
        assert!(matches!(Replay::parse("\n\n"), Err(ReplayError::Empty)));
        let error = Replay::parse("{not an event}\n").expect_err("malformed line");
        assert!(error.to_string().contains("line 1"), "{error}");
        let task = TaskId::new("typeck");
        let started_only = text_of(&[TaskEvent::started(task.clone(), "host", true)]);
        let error = Replay::parse(&started_only).expect_err("started without scheduled");
        assert!(
            error.to_string().contains("starts without being scheduled"),
            "{error}"
        );
        let scheduled_twice = text_of(&[
            TaskEvent::scheduled(task.clone(), "host", true),
            TaskEvent::scheduled(task.clone(), "host", true),
        ]);
        let error = Replay::parse(&scheduled_twice).expect_err("duplicate scheduled");
        assert!(
            error.to_string().contains("scheduled more than once"),
            "{error}"
        );
        let wrong_target = text_of(&[
            TaskEvent::scheduled(task.clone(), "host", true),
            TaskEvent::started(task.clone(), "win", true),
        ]);
        let error = Replay::parse(&wrong_target).expect_err("target mismatch");
        assert!(
            error.to_string().contains("mixes two build targets"),
            "{error}"
        );
        let finished_without_start = text_of(&[
            TaskEvent::scheduled(task.clone(), "host", true),
            TaskEvent::finished(task.clone(), "host", true, Duration::from_millis(1)),
        ]);
        let error = Replay::parse(&finished_without_start).expect_err("finished without started");
        assert!(
            error.to_string().contains("finishes without being started"),
            "{error}"
        );
        let scheduled_only = text_of(&[TaskEvent::scheduled(task.clone(), "host", true)]);
        let error = Replay::parse(&scheduled_only).expect_err("scheduled but truncated");
        assert!(
            error
                .to_string()
                .contains("scheduled but never terminated"),
            "{error}"
        );
        let truncated = text_of(&[
            TaskEvent::scheduled(task.clone(), "host", true),
            TaskEvent::started(task.clone(), "host", true),
        ]);
        let error = Replay::parse(&truncated).expect_err("truncated after started");
        assert!(
            error.to_string().contains("started but never terminated"),
            "{error}"
        );
    }

    #[test]
    fn replay_wall_never_moves_backwards_on_out_of_order_finishes() {
        let first = TaskId::new("first");
        let second = TaskId::new("second");
        let text = text_of(&[
            TaskEvent::scheduled(first.clone(), "host", true),
            TaskEvent::scheduled(second.clone(), "host", true),
            TaskEvent::started(first.clone(), "host", true),
            TaskEvent::started(second.clone(), "host", true),
            TaskEvent::finished(first.clone(), "host", true, Duration::from_millis(20)),
            TaskEvent::finished(second.clone(), "host", true, Duration::from_millis(10)),
        ]);
        let replay = Replay::parse(&text).expect("replay parses");
        assert_eq!(replay.wall_ms, 20);
        let rendered = replay.render();
        assert!(
            rendered.contains("wall: 20 ms (critical path 30 ms)"),
            "{rendered}"
        );
    }
}
