//! Deterministic Workflow plan data model.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Current Workflow schema version.
pub const WORKFLOW_SCHEMA_VERSION: u32 = 1;

/// Stable task identifier.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TaskId(String);

impl TaskId {
    /// Creates a task identifier.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Returns the identifier as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for TaskId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for TaskId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl fmt::Display for TaskId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Build profile recorded in the plan.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    /// Development profile.
    #[default]
    Dev,
    /// Release profile.
    Release,
}

impl Profile {
    /// Returns the built-in configuration tag associated with the profile.
    #[must_use]
    pub const fn config_tag(self) -> &'static str {
        match self {
            Self::Dev => "profile_dev",
            Self::Release => "profile_release",
        }
    }
}

/// Preferred code-generation backend.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum BackendPolicy {
    /// Let profile and target policy decide.
    #[default]
    Auto,
    /// Prefer LLVM.
    Llvm,
    /// Prefer Cranelift.
    Cranelift,
}

/// Inputs shared by every task in one plan.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildParams {
    /// Build profile.
    pub profile: Profile,
    /// Target triples in the build.
    pub targets: Vec<String>,
    /// Configuration tags supplied by the command line or manifest.
    pub tags: Vec<String>,
    /// Enabled Cargo-style features.
    pub features: Vec<String>,
    /// Backend selection policy.
    pub backend: BackendPolicy,
}

impl BuildParams {
    /// Builds the configuration set used to evaluate `when` conditions.
    #[must_use]
    pub fn cfg_set(&self) -> CfgSet {
        let mut tags = self.tags.iter().cloned().collect::<BTreeSet<_>>();
        tags.insert(self.profile.config_tag().to_owned());
        CfgSet {
            tags,
            targets: self.targets.iter().cloned().collect(),
            file_tags: BTreeSet::new(),
        }
    }
}

/// Configuration tags visible while evaluating a task condition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CfgSet {
    /// Global configuration tags.
    pub tags: BTreeSet<String>,
    /// Active target triples.
    pub targets: BTreeSet<String>,
    /// Tags attached to the current file or module.
    pub file_tags: BTreeSet<String>,
}

/// Port category carried between tasks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortKind {
    /// Source file set.
    SourceSet,
    /// Package manifest.
    Manifest,
    /// Dependency graph.
    DepGraph,
    /// Configuration tag set.
    CfgSet,
    /// Abstract syntax tree.
    Ast,
    /// High-level IR.
    Hir,
    /// Item summary.
    Summary,
    /// Mid-level IR.
    Mir,
    /// Monomorphized MIR.
    MonoMir,
    /// Object file.
    Object,
    /// Metadata blob.
    Metadata,
    /// Executable or library.
    Binary,
    /// Structured diagnostics.
    Diagnostics,
    /// Incremental workflow additions.
    WorkflowDelta,
    /// Optimization report.
    OptReport,
}

/// Named input or output port.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Port {
    /// Port name, stable within the task.
    pub name: String,
    /// Port category.
    pub kind: PortKind,
}

impl Port {
    /// Creates a port.
    #[must_use]
    pub fn new(name: impl Into<String>, kind: PortKind) -> Self {
        Self {
            name: name.into(),
            kind,
        }
    }
}

/// Condition controlling whether a task is pruned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    /// Always execute the task.
    Always,
    /// Require a configuration tag.
    Tag(String),
    /// Require a target triple.
    Target(String),
    /// Require a file or module tag.
    FileTag(String),
    /// Require every condition.
    All(Vec<Condition>),
    /// Require at least one condition.
    Any(Vec<Condition>),
    /// Negate a condition.
    Not(Box<Condition>),
}

impl Condition {
    /// Evaluates the condition against a configuration set.
    #[must_use]
    pub fn evaluate(&self, cfg: &CfgSet) -> bool {
        match self {
            Self::Always => true,
            Self::Tag(name) => cfg.tags.contains(name),
            Self::Target(target) => cfg.targets.contains(target),
            Self::FileTag(name) => cfg.file_tags.contains(name),
            Self::All(conditions) => conditions.iter().all(|condition| condition.evaluate(cfg)),
            Self::Any(conditions) => conditions.iter().any(|condition| condition.evaluate(cfg)),
            Self::Not(condition) => !condition.evaluate(cfg),
        }
    }
}

/// Target applicability of a task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetPattern {
    /// Target-independent task.
    Agnostic,
    /// Exactly one target triple.
    Exact(String),
    /// Any of the listed target triples.
    AnyOf(Vec<String>),
}

/// Where a task may execute.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ExecMode {
    /// Local execution only.
    #[default]
    Local,
    /// Remote execution only.
    Remote,
    /// Local or remote.
    Either,
}

/// Caching policy for a task.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CacheMode {
    /// Do not cache the task output.
    #[default]
    None,
    /// Cache by content hash.
    ContentAddressed,
}

/// Resource requirements of a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Resources {
    /// CPU slots.
    pub cpu: u32,
    /// Memory in mebibytes.
    pub mem_mb: u64,
    /// GPU slots.
    pub gpu: u32,
    /// Wall-clock limit in milliseconds; zero means unlimited.
    pub time_ms: u64,
}

impl Default for Resources {
    fn default() -> Self {
        Self {
            cpu: 1,
            mem_mb: 0,
            gpu: 0,
            time_ms: 0,
        }
    }
}

/// Retry policy for a task.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct RetryPolicy {
    /// Maximum retries after the first attempt.
    pub max_retries: u32,
    /// Base backoff in milliseconds.
    pub backoff_ms: u64,
}

/// One executable unit in the plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// Stable task identifier.
    pub id: TaskId,
    /// Registered action name.
    pub action: String,
    /// Action implementation version.
    pub action_version: u32,
    /// Declared inputs.
    pub inputs: Vec<Port>,
    /// Declared outputs.
    pub outputs: Vec<Port>,
    /// Prerequisite tasks.
    pub deps: Vec<TaskId>,
    /// Graph pruning condition.
    pub when: Condition,
    /// Target applicability.
    pub target: TargetPattern,
    /// Execution placement.
    pub exec: ExecMode,
    /// Cache policy.
    pub cache: CacheMode,
    /// Resource requirements.
    pub resources: Resources,
    /// Retry policy.
    pub retry: RetryPolicy,
}

impl Task {
    /// Creates a task with default ports, conditions and policies.
    #[must_use]
    pub fn new(id: impl Into<TaskId>, action: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            action: action.into(),
            action_version: 1,
            inputs: Vec::new(),
            outputs: Vec::new(),
            deps: Vec::new(),
            when: Condition::Always,
            target: TargetPattern::Agnostic,
            exec: ExecMode::Local,
            cache: CacheMode::None,
            resources: Resources::default(),
            retry: RetryPolicy::default(),
        }
    }
}

/// Plan-level policy defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policies {
    /// Default cache policy for undeclared tasks.
    pub cache: CacheMode,
    /// Default retry policy.
    pub retry: RetryPolicy,
    /// Whether independent branches continue after a failure.
    pub keep_going: bool,
    /// Maximum parallel tasks; `0` means auto (the executor decides). The
    /// bundled D0 executor runs sequentially.
    pub max_parallel: u32,
}

impl Default for Policies {
    fn default() -> Self {
        Self {
            cache: CacheMode::None,
            retry: RetryPolicy::default(),
            keep_going: false,
            max_parallel: 1,
        }
    }
}

/// One output recorded by the plan.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Artifact {
    /// Artifact name.
    pub name: String,
    /// Artifact category.
    pub kind: PortKind,
    /// Content hash when the artifact has been produced.
    pub hash: Option<String>,
}

impl Artifact {
    /// Creates an artifact that has not been produced yet.
    #[must_use]
    pub fn new(name: impl Into<String>, kind: PortKind) -> Self {
        Self {
            name: name.into(),
            kind,
            hash: None,
        }
    }
}

/// Serializable Workflow plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workflow {
    /// Schema version; must equal [`WORKFLOW_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Build parameters shared by all tasks.
    pub params: BuildParams,
    /// Tasks in arbitrary order until normalized.
    pub tasks: Vec<Task>,
    /// Planned outputs.
    pub artifacts: Vec<Artifact>,
    /// Plan-level policy defaults.
    pub policies: Policies,
}

impl Workflow {
    /// Creates an empty plan for the given parameters.
    #[must_use]
    pub fn new(params: BuildParams) -> Self {
        Self {
            schema_version: WORKFLOW_SCHEMA_VERSION,
            params,
            tasks: Vec::new(),
            artifacts: Vec::new(),
            policies: Policies::default(),
        }
    }

    /// Returns a task by identifier.
    #[must_use]
    pub fn task(&self, id: &TaskId) -> Option<&Task> {
        self.tasks.iter().find(|task| &task.id == id)
    }

    /// Sorts every collection so equal plans serialize identically.
    pub fn normalize(&mut self) {
        self.params.targets.sort();
        self.params.targets.dedup();
        self.params.tags.sort();
        self.params.tags.dedup();
        self.params.features.sort();
        self.params.features.dedup();
        for task in &mut self.tasks {
            task.inputs.sort();
            task.outputs.sort();
            task.deps.sort();
            task.deps.dedup();
            if let TargetPattern::AnyOf(targets) = &mut task.target {
                targets.sort();
                targets.dedup();
            }
        }
        self.tasks.sort_by(|left, right| left.id.cmp(&right.id));
        self.artifacts.sort();
    }

    /// Serializes the plan as pretty JSON after normalization, without
    /// modifying the plan.
    ///
    /// # Errors
    ///
    /// Returns a JSON serialization error if a value cannot be encoded.
    pub fn to_canonical_json(&self) -> Result<String, serde_json::Error> {
        let mut normalized = self.clone();
        normalized.normalize();
        serde_json::to_string_pretty(&normalized)
    }

    /// Validates schema, identifiers, dependency references and acyclicity.
    ///
    /// # Errors
    ///
    /// Returns [`PlanError`] describing the first structural problem.
    pub fn validate(&self) -> Result<(), PlanError> {
        self.topological_order().map(|_| ())
    }

    /// Returns tasks in a deterministic topological order.
    ///
    /// Ready tasks are chosen in ascending [`TaskId`] order.
    ///
    /// # Errors
    ///
    /// Returns [`PlanError`] for an invalid plan or dependency cycle.
    pub fn topological_order(&self) -> Result<Vec<TaskId>, PlanError> {
        self.validate_structure()?;
        let mut indegree = self
            .tasks
            .iter()
            .map(|task| (task.id.clone(), task.deps.len()))
            .collect::<BTreeMap<_, _>>();
        let mut dependents = BTreeMap::<TaskId, Vec<TaskId>>::new();
        for task in &self.tasks {
            for dependency in &task.deps {
                dependents
                    .entry(dependency.clone())
                    .or_default()
                    .push(task.id.clone());
            }
        }
        let mut ready = indegree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(id, _)| id.clone())
            .collect::<BTreeSet<_>>();
        let mut order = Vec::with_capacity(self.tasks.len());
        while let Some(id) = ready.pop_first() {
            order.push(id.clone());
            if let Some(children) = dependents.get(&id) {
                for child in children {
                    if let Some(degree) = indegree.get_mut(child) {
                        *degree = degree.saturating_sub(1);
                        if *degree == 0 {
                            ready.insert(child.clone());
                        }
                    }
                }
            }
        }
        if order.len() != self.tasks.len() {
            return Err(PlanError::DependencyCycle);
        }
        Ok(order)
    }

    fn validate_structure(&self) -> Result<(), PlanError> {
        if self.schema_version != WORKFLOW_SCHEMA_VERSION {
            return Err(PlanError::UnsupportedSchema(self.schema_version));
        }
        let mut ids = BTreeSet::new();
        for task in &self.tasks {
            if task.action.trim().is_empty() {
                return Err(PlanError::EmptyAction(task.id.clone()));
            }
            if !ids.insert(task.id.clone()) {
                return Err(PlanError::DuplicateTask(task.id.clone()));
            }
        }
        for task in &self.tasks {
            for dependency in &task.deps {
                if !ids.contains(dependency) {
                    return Err(PlanError::UnknownDependency {
                        task: task.id.clone(),
                        dependency: dependency.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

/// Structural Workflow failure.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum PlanError {
    /// Plan uses an unsupported schema version.
    #[error("unsupported workflow schema version {0}")]
    UnsupportedSchema(u32),
    /// Two tasks share one identifier.
    #[error("duplicate task identifier `{0}`")]
    DuplicateTask(TaskId),
    /// A task has no action name.
    #[error("task `{0}` has an empty action")]
    EmptyAction(TaskId),
    /// A task depends on an unknown task.
    #[error("task `{task}` depends on unknown task `{dependency}`")]
    UnknownDependency {
        /// Dependent task.
        task: TaskId,
        /// Missing dependency.
        dependency: TaskId,
    },
    /// A task returned by the dependency order is absent from the plan.
    #[error("task `{0}` is missing from the plan")]
    MissingTask(TaskId),
    /// The dependency graph contains a cycle.
    #[error("workflow dependency graph contains a cycle")]
    DependencyCycle,
}
