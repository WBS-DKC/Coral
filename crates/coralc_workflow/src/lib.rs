//! Workflow plan data model, task events and local sequential executor.

pub mod events;
pub mod exec;
pub mod plan;
pub mod replay;

pub use events::{EventArg, EventDiagnostic, TaskEvent, TaskEventKind};
pub use exec::{Action, ActionError, ExecutionReport, LocalExecutor, TaskStatus};
pub use plan::{
    Artifact, BackendPolicy, BuildParams, CacheMode, CfgSet, Condition, ExecMode, PlanError,
    Policies, Port, PortKind, Profile, Resources, RetryPolicy, TargetPattern, Task, TaskId,
    WORKFLOW_SCHEMA_VERSION, Workflow,
};
pub use replay::{EntryStatus, Replay, ReplayError};
