//! Workflow plan data model and local sequential executor.

pub mod exec;
pub mod plan;

pub use exec::{Action, ActionError, ExecutionReport, LocalExecutor, TaskStatus};
pub use plan::{
    Artifact, BackendPolicy, BuildParams, CacheMode, CfgSet, Condition, ExecMode, PlanError,
    Policies, Port, PortKind, Profile, Resources, RetryPolicy, TargetPattern, Task, TaskId,
    WORKFLOW_SCHEMA_VERSION, Workflow,
};
