//! Workflow plan and executor tests.

use std::collections::{BTreeMap, BTreeSet};

use coralc_workflow::{
    Action, ActionError, Artifact, BackendPolicy, BuildParams, CacheMode, Condition, ExecMode,
    ExecutionReport, LocalExecutor, PlanError, Port, PortKind, Profile, TargetPattern, Task,
    TaskId, TaskStatus, WORKFLOW_SCHEMA_VERSION, Workflow,
};

fn sample_plan() -> Workflow {
    let params = BuildParams {
        profile: Profile::Release,
        targets: vec![
            "x86_64-unknown-linux-gnu".to_owned(),
            "aarch64-unknown-linux-gnu".to_owned(),
        ],
        tags: vec!["gpu_cuda".to_owned(), "avx512".to_owned()],
        features: vec!["jit".to_owned()],
        backend: BackendPolicy::Llvm,
    };
    let mut workflow = Workflow::new(params);
    let mut parse = Task::new("parse_file:game", "parse_file");
    parse.inputs = vec![Port::new("sources", PortKind::SourceSet)];
    parse.outputs = vec![
        Port::new("ast", PortKind::Ast),
        Port::new("diagnostics", PortKind::Diagnostics),
    ];
    parse.cache = CacheMode::ContentAddressed;
    parse.target = TargetPattern::AnyOf(vec![
        "x86_64-unknown-linux-gnu".to_owned(),
        "aarch64-unknown-linux-gnu".to_owned(),
    ]);
    let mut typeck = Task::new("typeck_body:game::update", "typeck_body");
    typeck.inputs = vec![Port::new("hir", PortKind::Hir)];
    typeck.outputs = vec![Port::new("typed_hir", PortKind::Hir)];
    typeck.deps = vec![parse.id.clone()];
    typeck.when = Condition::All(vec![
        Condition::Tag("gpu_cuda".to_owned()),
        Condition::Not(Box::new(Condition::Target(
            "wasm32-unknown-unknown".to_owned(),
        ))),
    ]);
    typeck.exec = ExecMode::Either;
    typeck.cache = CacheMode::ContentAddressed;
    workflow.tasks.push(typeck);
    workflow.tasks.push(parse);
    workflow
        .artifacts
        .push(Artifact::new("game", PortKind::Binary));
    workflow
}

#[test]
fn canonical_json_is_sorted_and_stable() {
    let workflow = sample_plan();
    let first = workflow.to_canonical_json().expect("serialize plan");
    assert_eq!(
        workflow.tasks[0].id.as_str(),
        "typeck_body:game::update",
        "serialization must not mutate the plan"
    );
    let mut reordered = workflow.clone();
    reordered.tasks.reverse();
    reordered.artifacts.reverse();
    reordered.params.targets.reverse();
    let second = reordered.to_canonical_json().expect("serialize plan");
    assert_eq!(first, second);
    let roundtrip: Workflow = serde_json::from_str(&first).expect("parse plan");
    assert_eq!(roundtrip, {
        let mut normalized = workflow.clone();
        normalized.normalize();
        normalized
    });
    insta::assert_snapshot!("canonical_plan", first);
}

#[test]
fn validates_schema_tasks_and_cycles() {
    let workflow = sample_plan();
    assert_eq!(workflow.validate(), Ok(()));
    assert_eq!(
        workflow.topological_order().expect("order"),
        vec![
            TaskId::new("parse_file:game"),
            TaskId::new("typeck_body:game::update")
        ]
    );

    let mut duplicate = sample_plan();
    duplicate
        .tasks
        .push(Task::new("parse_file:game", "parse_file"));
    assert_eq!(
        duplicate.validate(),
        Err(PlanError::DuplicateTask(TaskId::new("parse_file:game")))
    );

    let mut unknown = sample_plan();
    unknown.tasks[0].deps.push(TaskId::new("missing"));
    assert!(matches!(
        unknown.validate(),
        Err(PlanError::UnknownDependency { .. })
    ));

    let mut cycle = Workflow::new(BuildParams::default());
    let mut first = Task::new("a", "x");
    first.deps.push(TaskId::new("b"));
    let mut second = Task::new("b", "x");
    second.deps.push(TaskId::new("a"));
    cycle.tasks = vec![first, second];
    assert_eq!(cycle.validate(), Err(PlanError::DependencyCycle));

    let mut schema = sample_plan();
    schema.schema_version = WORKFLOW_SCHEMA_VERSION + 1;
    assert_eq!(
        schema.validate(),
        Err(PlanError::UnsupportedSchema(WORKFLOW_SCHEMA_VERSION + 1))
    );

    let mut empty_action = sample_plan();
    empty_action.tasks[0].action.clear();
    assert!(matches!(
        empty_action.validate(),
        Err(PlanError::EmptyAction(_))
    ));
}

#[test]
fn conditions_use_profile_and_configuration_tags() {
    let params = BuildParams {
        profile: Profile::Release,
        targets: vec!["x86_64-unknown-linux-gnu".to_owned()],
        tags: vec!["gpu_cuda".to_owned()],
        ..BuildParams::default()
    };
    let cfg = params.cfg_set();
    assert!(Condition::Tag("gpu_cuda".to_owned()).evaluate(&cfg));
    assert!(Condition::Tag("profile_release".to_owned()).evaluate(&cfg));
    assert!(!Condition::Tag("profile_dev".to_owned()).evaluate(&cfg));
    assert!(Condition::Target("x86_64-unknown-linux-gnu".to_owned()).evaluate(&cfg));
    assert!(!Condition::FileTag("sorted".to_owned()).evaluate(&cfg));
    assert!(
        Condition::All(vec![
            Condition::Tag("gpu_cuda".to_owned()),
            Condition::Not(Box::new(Condition::Tag("debug".to_owned()))),
        ])
        .evaluate(&cfg)
    );
    assert!(!Condition::Any(Vec::new()).evaluate(&cfg));
    assert!(Condition::All(Vec::new()).evaluate(&cfg));
}

struct Recorder {
    seen: Vec<TaskId>,
    fail: BTreeSet<TaskId>,
    attempts: BTreeMap<TaskId, u32>,
}

impl Action for Recorder {
    fn run(&mut self, task: &Task) -> Result<(), ActionError> {
        self.seen.push(task.id.clone());
        let attempts = self.attempts.entry(task.id.clone()).or_default();
        *attempts += 1;
        if self.fail.contains(&task.id) {
            Err(ActionError::new(format!("failed {}", task.id)))
        } else {
            Ok(())
        }
    }
}

fn executor_plan() -> Workflow {
    let mut workflow = Workflow::new(BuildParams::default());
    let mut a = Task::new("a", "work");
    a.outputs.push(Port::new("ast", PortKind::Ast));
    let mut b = Task::new("b", "work");
    b.deps.push(TaskId::new("a"));
    let c = Task::new("c", "work");
    let mut d = Task::new("d", "work");
    d.deps.push(TaskId::new("b"));
    let mut e = Task::new("e", "work");
    e.deps.push(TaskId::new("c"));
    let mut pruned = Task::new("p", "work");
    pruned.when = Condition::Tag("never".to_owned());
    workflow.tasks = vec![e, d, c, b, a, pruned];
    workflow
}

#[test]
fn executes_in_stable_topological_order() {
    let workflow = executor_plan();
    let mut recorder = Recorder {
        seen: Vec::new(),
        fail: BTreeSet::from([TaskId::new("b")]),
        attempts: BTreeMap::new(),
    };
    let mut executor = LocalExecutor::new(&mut recorder, true);
    let report: ExecutionReport = executor.execute(&workflow).expect("execute");
    assert_eq!(
        report.order,
        vec![
            TaskId::new("a"),
            TaskId::new("b"),
            TaskId::new("c"),
            TaskId::new("d"),
            TaskId::new("e"),
            TaskId::new("p"),
        ]
    );
    assert_eq!(report.statuses[&TaskId::new("a")], TaskStatus::Succeeded);
    assert_eq!(report.statuses[&TaskId::new("b")], TaskStatus::Failed);
    assert_eq!(report.statuses[&TaskId::new("c")], TaskStatus::Succeeded);
    assert_eq!(report.statuses[&TaskId::new("d")], TaskStatus::Blocked);
    assert_eq!(report.statuses[&TaskId::new("e")], TaskStatus::Succeeded);
    assert_eq!(report.statuses[&TaskId::new("p")], TaskStatus::Pruned);
    assert!(!report.is_success());
    assert_eq!(report.failures[&TaskId::new("b")], "failed b".to_owned());
    assert_eq!(
        recorder.seen,
        vec![
            TaskId::new("a"),
            TaskId::new("b"),
            TaskId::new("c"),
            TaskId::new("e")
        ]
    );
}

#[test]
fn stops_after_failure_without_keep_going() {
    let workflow = executor_plan();
    let mut recorder = Recorder {
        seen: Vec::new(),
        fail: BTreeSet::from([TaskId::new("b")]),
        attempts: BTreeMap::new(),
    };
    let mut executor = LocalExecutor::new(&mut recorder, false);
    let report = executor.execute(&workflow).expect("execute");
    assert_eq!(report.statuses[&TaskId::new("c")], TaskStatus::Blocked);
    assert_eq!(report.statuses[&TaskId::new("e")], TaskStatus::Blocked);
    assert_eq!(recorder.seen, vec![TaskId::new("a"), TaskId::new("b")]);
}

#[test]
fn retries_configured_attempts() {
    let mut workflow = Workflow::new(BuildParams::default());
    let mut task = Task::new("retry", "work");
    task.retry.max_retries = 2;
    workflow.tasks.push(task);
    let mut recorder = Recorder {
        seen: Vec::new(),
        fail: BTreeSet::from([TaskId::new("retry")]),
        attempts: BTreeMap::new(),
    };
    let mut executor = LocalExecutor::new(&mut recorder, true);
    let report = executor.execute(&workflow).expect("execute");
    assert_eq!(report.statuses[&TaskId::new("retry")], TaskStatus::Failed);
    assert_eq!(recorder.attempts[&TaskId::new("retry")], 3);
}
