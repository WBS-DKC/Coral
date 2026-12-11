//! Deterministic local sequential Workflow executor.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::plan::{PlanError, Task, TaskId, Workflow};

/// Failure returned by a registered task action.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct ActionError {
    /// Human-readable failure detail for build logs.
    pub message: String,
}

impl ActionError {
    /// Creates an action failure.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl From<String> for ActionError {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

impl From<&str> for ActionError {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

/// Executable action registered by the driver.
pub trait Action {
    /// Runs one task.
    ///
    /// # Errors
    ///
    /// Returns [`ActionError`] when the task fails and should be retried or
    /// recorded as a failure.
    fn run(&mut self, task: &Task) -> Result<(), ActionError>;
}

/// Final state of one task in an execution report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// Action completed successfully.
    Succeeded,
    /// Action failed after all retries.
    Failed,
    /// Task was not run because a dependency failed or the build stopped.
    Blocked,
    /// Condition evaluated to false; the task was excluded from the build.
    Pruned,
}

/// Result of a local execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionReport {
    /// Tasks in the order they were considered.
    pub order: Vec<TaskId>,
    /// Final status of every task.
    pub statuses: BTreeMap<TaskId, TaskStatus>,
    /// Failure messages keyed by task.
    pub failures: BTreeMap<TaskId, String>,
}

impl ExecutionReport {
    /// Returns whether every non-pruned task succeeded.
    #[must_use]
    pub fn is_success(&self) -> bool {
        self.statuses
            .values()
            .all(|status| matches!(status, TaskStatus::Succeeded | TaskStatus::Pruned))
    }
}

/// Sequential executor for a validated Workflow plan.
pub struct LocalExecutor<'a, A> {
    action: &'a mut A,
    keep_going: bool,
}

impl<'a, A: Action> LocalExecutor<'a, A> {
    /// Creates an executor around a registered action.
    #[must_use]
    pub fn new(action: &'a mut A, keep_going: bool) -> Self {
        Self { action, keep_going }
    }

    /// Executes the plan in deterministic topological order.
    ///
    /// # Errors
    ///
    /// Returns [`PlanError`] when the plan is invalid.
    pub fn execute(&mut self, workflow: &Workflow) -> Result<ExecutionReport, PlanError> {
        let order = workflow.topological_order()?;
        let cfg = workflow.params.cfg_set();
        let mut statuses = BTreeMap::new();
        let mut failures = BTreeMap::new();
        let mut stopped = false;
        for id in &order {
            let Some(task) = workflow.task(id) else {
                return Err(PlanError::MissingTask(id.clone()));
            };
            if !task.when.evaluate(&cfg) {
                statuses.insert(id.clone(), TaskStatus::Pruned);
                continue;
            }
            let dependency_failed = task.deps.iter().any(|dependency| {
                matches!(
                    statuses.get(dependency),
                    Some(TaskStatus::Failed | TaskStatus::Blocked)
                )
            });
            if dependency_failed || (stopped && !self.keep_going) {
                statuses.insert(id.clone(), TaskStatus::Blocked);
                continue;
            }
            let mut last_error = None;
            for _attempt in 0..=task.retry.max_retries {
                match self.action.run(task) {
                    Ok(()) => {
                        statuses.insert(id.clone(), TaskStatus::Succeeded);
                        last_error = None;
                        break;
                    }
                    Err(error) => {
                        last_error = Some(error);
                    }
                }
            }
            if let Some(error) = last_error {
                statuses.insert(id.clone(), TaskStatus::Failed);
                failures.insert(id.clone(), error.message);
                if !self.keep_going {
                    stopped = true;
                }
            }
        }
        Ok(ExecutionReport {
            order,
            statuses,
            failures,
        })
    }
}
