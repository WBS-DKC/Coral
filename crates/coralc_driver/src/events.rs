//! Live Workflow event stream for `--emit-workflow-events` (design §3.5.7).
//!
//! The session owns the executed task subset of the plan, emits `scheduled`
//! events up front, pairs `started` with `finished`/`failed` around the real
//! pipeline phases, and marks still-scheduled tasks `blocked` when the build
//! stops early.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::time::Instant;

use anyhow::{Context, Result};
use coralc_diag::{Diagnostic, DiagnosticArg, Severity};
use coralc_workflow::{EventArg, EventDiagnostic, TaskEvent, TaskId};

/// One phase of the pipeline that can report events.
///
/// Spellings match the task identifiers of the elaborated plan
/// (`--emit=workflow`), so an event stream can be cross-read against it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Role {
    /// Lexing and parsing of the entry file.
    ParseFile,
    /// Per-file configuration evaluation (`#[when]`/file tags).
    CfgExpand,
    /// Macro expansion.
    ExpandMacros,
    /// HIR lowering, module loading and AOT attribute checks.
    LowerHir,
    /// Name resolution and type checking.
    Typeck,
    /// MIR construction.
    BuildMir,
    /// Borrow checking.
    Borrowck,
    /// Compile-time tag analysis.
    TagCheck,
    /// Monomorphization.
    MonoInstance,
    /// Backend code generation.
    CodegenUnit,
    /// Linking the executable.
    Link,
}

struct Slot {
    id: TaskId,
    critical: bool,
    terminal: bool,
}

/// Live event stream of one `coralc` run.
pub(crate) struct EventSession {
    enabled: bool,
    target: String,
    slots: BTreeMap<Role, Slot>,
    active: Option<(Role, Instant)>,
}

impl EventSession {
    /// Starts a session over the executed subset of the plan.
    ///
    /// `executable` selects the `--emit=exe` subset (front end plus
    /// `codegen_unit` and `link`); otherwise only the `--check` front-end
    /// chain is scheduled. A disabled session is a no-op.
    ///
    /// # Errors
    ///
    /// Returns an error when writing the `scheduled` events fails.
    pub(crate) fn new(
        enabled: bool,
        file_name: &str,
        target: Option<&str>,
        executable: bool,
    ) -> Result<Self> {
        let mut roles = vec![
            (Role::ParseFile, format!("parse_file:{file_name}")),
            (Role::CfgExpand, format!("cfg_expand:{file_name}")),
            (Role::ExpandMacros, format!("expand_macros:{file_name}")),
            (Role::LowerHir, "lower_hir".to_owned()),
            (Role::Typeck, "typeck".to_owned()),
            (Role::BuildMir, "build_mir".to_owned()),
            (Role::Borrowck, "borrowck".to_owned()),
            (Role::TagCheck, "tag_check".to_owned()),
            (Role::MonoInstance, "mono_instance".to_owned()),
        ];
        if executable {
            roles.push((Role::CodegenUnit, "codegen_unit".to_owned()));
            roles.push((Role::Link, "link".to_owned()));
        }
        // The plan is a single chain today, so every task is on the
        // critical path; recompute when plans start to branch.
        let critical = true;
        let mut slots = BTreeMap::new();
        for (role, name) in roles {
            slots.insert(
                role,
                Slot {
                    id: TaskId::new(name),
                    critical,
                    terminal: false,
                },
            );
        }
        let session = Self {
            enabled,
            target: target.unwrap_or("host").to_owned(),
            slots,
            active: None,
        };
        if session.enabled {
            let scheduled = session
                .slots
                .values()
                .map(|slot| TaskEvent::scheduled(slot.id.clone(), &session.target, slot.critical))
                .collect::<Vec<_>>();
            for event in scheduled {
                emit(&event)?;
            }
        }
        Ok(session)
    }

    /// A session that never emits; used by paths where the flag is invalid.
    pub(crate) fn disabled() -> Self {
        Self {
            enabled: false,
            target: String::new(),
            slots: BTreeMap::new(),
            active: None,
        }
    }

    /// Emits `started` for `role` (closing a dangling previous phase first).
    ///
    /// # Errors
    ///
    /// Returns an error when writing the event fails.
    pub(crate) fn start(&mut self, role: Role) -> Result<()> {
        self.start_inner(role, None)
    }

    /// Emits `started` for `role`, carrying the content hash of the phase
    /// inputs (design §3.5.7 task input hashes).
    ///
    /// # Errors
    ///
    /// Returns an error when writing the event fails.
    pub(crate) fn start_with_input(&mut self, role: Role, input: u64) -> Result<()> {
        self.start_inner(role, Some(input))
    }

    fn start_inner(&mut self, role: Role, input: Option<u64>) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        if self.active.is_some() {
            self.finish()?;
        }
        let Some(slot) = self.slots.get(&role) else {
            debug_assert!(false, "role {role:?} was never scheduled");
            return Ok(());
        };
        let mut event = TaskEvent::started(slot.id.clone(), &self.target, slot.critical);
        if let Some(input) = input {
            event = event.with_input_hash(format!("{input:016x}"));
        }
        emit(&event)?;
        self.active = Some((role, Instant::now()));
        Ok(())
    }

    /// Emits `finished` for the active phase.
    ///
    /// # Errors
    ///
    /// Returns an error when writing the event fails.
    pub(crate) fn finish(&mut self) -> Result<()> {
        self.finish_inner(None)
    }

    /// Emits `finished` for the active phase, carrying the content hash of
    /// the phase outputs (design §3.5.7 task output hashes).
    ///
    /// # Errors
    ///
    /// Returns an error when writing the event fails.
    pub(crate) fn finish_with_hash(&mut self, output: u64) -> Result<()> {
        self.finish_inner(Some(output))
    }

    fn finish_inner(&mut self, output: Option<u64>) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let Some((role, started)) = self.active.take() else {
            debug_assert!(false, "finish() without an active phase");
            return Ok(());
        };
        if let Some(slot) = self.slots.get_mut(&role) {
            slot.terminal = true;
            let mut event = TaskEvent::finished(
                slot.id.clone(),
                &self.target,
                slot.critical,
                started.elapsed(),
            );
            if let Some(output) = output {
                event = event.with_output_hash(format!("{output:016x}"));
            }
            emit(&event)?;
        }
        Ok(())
    }

    /// Emits `failed` with the error diagnostics of the active phase.
    ///
    /// # Errors
    ///
    /// Returns an error when writing the event fails.
    pub(crate) fn fail(&mut self, diagnostics: &[Diagnostic]) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let Some((role, started)) = self.active.take() else {
            debug_assert!(false, "fail() without an active phase");
            return Ok(());
        };
        if let Some(slot) = self.slots.get_mut(&role) {
            slot.terminal = true;
            emit(&TaskEvent::failed(
                slot.id.clone(),
                &self.target,
                slot.critical,
                started.elapsed(),
                event_diagnostics(diagnostics),
            ))?;
        }
        Ok(())
    }

    /// Marks every still-scheduled task `blocked` (the build stopped).
    ///
    /// A phase that started but never reported its terminal event is
    /// reported as `failed` without diagnostics: the build aborted between
    /// the phase's start and its end, so claiming it finished would be
    /// wrong.
    fn block_remaining(&mut self) {
        if !self.enabled {
            return;
        }
        if let Some((role, started)) = self.active.take()
            && let Some(slot) = self.slots.get_mut(&role)
        {
            slot.terminal = true;
            let _ = emit(&TaskEvent::failed(
                slot.id.clone(),
                &self.target,
                slot.critical,
                started.elapsed(),
                Vec::new(),
            ));
        }
        let target = self.target.clone();
        let remaining = self
            .slots
            .values()
            .filter(|slot| !slot.terminal)
            .map(|slot| TaskEvent::blocked(slot.id.clone(), &target, slot.critical))
            .collect::<Vec<_>>();
        for event in remaining {
            let _ = emit(&event);
        }
    }
}

impl Drop for EventSession {
    fn drop(&mut self) {
        self.block_remaining();
    }
}

/// Writes one event line to stdout and flushes it (streaming contract).
fn emit(event: &TaskEvent) -> Result<()> {
    let line = event
        .to_json_line()
        .context("serializing a Workflow event")?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{line}")
        .and_then(|()| stdout.flush())
        .context("writing a Workflow event")
}

/// Projects diagnostics onto the locale-neutral event form (§15.1).
fn event_diagnostics(diagnostics: &[Diagnostic]) -> Vec<EventDiagnostic> {
    diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .map(|diagnostic| EventDiagnostic {
            code: diagnostic.code.as_str().to_owned(),
            message_id: diagnostic.message_id.as_str().to_owned(),
            args: diagnostic
                .args
                .iter()
                .filter_map(|(name, value)| scalar_arg(value).map(|value| (name.clone(), value)))
                .collect(),
        })
        .collect()
}

/// Scalar argument values; span references and lists stay out of the stream.
fn scalar_arg(value: &DiagnosticArg) -> Option<EventArg> {
    match value {
        DiagnosticArg::String(text)
        | DiagnosticArg::TypeName(text)
        | DiagnosticArg::Ident(text) => Some(EventArg::String(text.clone())),
        DiagnosticArg::Number(number) => Some(EventArg::Number(*number)),
        DiagnosticArg::Bool(flag) => Some(EventArg::Bool(*flag)),
        DiagnosticArg::SpanRef(_) | DiagnosticArg::List(_) => None,
    }
}
