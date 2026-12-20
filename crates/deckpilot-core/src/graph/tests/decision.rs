//! Interactive Decision Workflows, the engine: the core parts of the
//! acceptance scenarios A (After Meeting), B (Scrum/HR branches), D
//! (interrupted side effects, Back), F (security) and G (backward
//! compatibility). Commands run through a scripted runner: no process is
//! ever started. Fixture data only; the base URL comes from a project
//! variable set to `https://jira.example.test`.

use std::sync::Arc;

use super::model::{TASKS, tasks_source};
use super::*;
use crate::graph::command::{CommandNode, CommandOutcome, EffectJournal, ScriptedRunner};
use crate::graph::decision::DynamicChoice;
use crate::graph::interactive::{AnswerSpec, ChoiceOption, Question};
use crate::graph::states::{BusinessState, StateMachine, StateTransition};
use crate::graph::test_mode::{Mock, TestMode};
use crate::graph::url::{BuildUrl, QueryParameter};
use crate::resolution::Invocation;
use crate::variables::VariableValue;
use crate::variables::project_variables::{
    ProjectVariableDefinition, ProjectVariableKey, ProjectVariableType,
};

const JIRA: &str = "https://jira.example.test";

/// An action type like the probe that changes something.
fn changer_type() -> ActionTypeId {
    ActionTypeId::new("test.changer").unwrap()
}

fn template(text: &str) -> Mapping {
    Mapping::Template {
        template: text.into(),
    }
}

fn command(text: &str) -> NodeKind {
    NodeKind::Command(CommandNode {
        command: template(text),
        working_directory: None,
        timeout_seconds: None,
        max_output_kib: None,
        accept_exit_codes: Vec::new(),
        confirm: None,
        policy: ErrorPolicy::default(),
    })
}

fn finished_with(stdout: &str, exit_code: i32) -> CommandOutcome {
    CommandOutcome::Finished {
        exit_code,
        stdout: stdout.into(),
        stderr: String::new(),
        truncated: false,
        timed_out: false,
        duration_ms: 5,
    }
}

fn question(prompt: &str, answer: AnswerSpec) -> NodeKind {
    NodeKind::Question(Question {
        prompt: prompt.into(),
        description: String::new(),
        answer,
        required: true,
        default: None,
        visible_when: None,
    })
}

fn task_choice(source: &str) -> NodeKind {
    NodeKind::DynamicChoice(DynamicChoice {
        prompt: "Which task?".into(),
        description: String::new(),
        options: tasks_source(source),
        multiple: false,
        min: None,
        max: None,
        shows_sensitive_source: true,
    })
}

fn jira_url() -> NodeKind {
    NodeKind::BuildUrl(BuildUrl {
        base: template("{{ projects.current.jira_base_url }}"),
        path: vec![
            template("browse"),
            template("{{ steps.task.output.value }}"),
        ],
        query: Vec::new(),
        fragment: None,
        allow_http: false,
    })
}

/// A fixture whose engine resolves project variables (the Projects
/// plugin's source, enabled) and runs commands with `runner`; SHOP's
/// `jira_base_url` is the fixture host.
fn decision_fixture(runner: &Arc<ScriptedRunner>) -> Fixture {
    let mut f = Fixture::new();
    // The probe, and a probe that changes something (`changer`).
    let mut actions = ActionRegistry::default();
    let probe = f
        .engine
        .registry()
        .definition(&probe_type())
        .unwrap()
        .clone();
    let mut changer = probe.clone();
    changer.id = changer_type();
    changer.node.effect = crate::graph::ActionEffect::Modifies;
    for definition in [probe, changer] {
        actions
            .register(Box::new(Probe {
                definition,
                log: f.log.clone(),
                calls: f.calls.clone(),
                concurrency: f.concurrency.clone(),
            }))
            .unwrap();
    }
    actions.register(Box::new(Select::new())).unwrap();
    let registry = crate::variables::structured_tests::registry();
    f.engine = Engine::new(actions)
        .with_variable_registry(Arc::new(registry))
        .with_commands(runner.clone());
    let key = ProjectVariableKey::new("jira_base_url").unwrap();
    f.profile.project_variables = vec![
        ProjectVariableDefinition::environment(),
        ProjectVariableDefinition::new(key.clone(), ProjectVariableType::String),
    ];
    f.profile.projects[0]
        .variables
        .insert(key, VariableValue::String(JIRA.into()));
    f
}

/// Runs `workflow` (or continues it from `snapshot` with `answers`).
fn step(
    f: &Fixture,
    workflow: WorkflowId,
    snapshot: Option<&RunSnapshot>,
    answers: &[(&str, Answer)],
    invocation: &Invocation,
) -> GraphReport {
    let mut context = ActiveProjectContext::new(&f.profile);
    let machine = MachineConfig::new(Os::current());
    let cancel = CancellationToken::new();
    match snapshot {
        None => f
            .engine
            .execute_workflow_as(
                &f.profile,
                &machine,
                &mut context,
                workflow,
                &BTreeMap::new(),
                invocation,
                &cancel,
                &|_| {},
            )
            .unwrap(),
        Some(snapshot) => {
            let answers: BTreeMap<NodeId, Answer> = answers
                .iter()
                .map(|(node, answer)| (n(node), answer.clone()))
                .collect();
            f.engine
                .resume_workflow_as(
                    &f.profile,
                    &machine,
                    &mut context,
                    workflow,
                    snapshot,
                    &answers,
                    invocation,
                    &cancel,
                    &|_| {},
                )
                .unwrap()
        }
    }
}

/// The snapshot as the agent stores and reads it back.
fn paused(report: &GraphReport) -> RunSnapshot {
    assert_eq!(report.status, RunStatus::Waiting, "{:#?}", report.nodes);
    let snapshot = report.suspended.as_ref().unwrap();
    serde_json::from_str(&serde_json::to_string(snapshot).unwrap()).unwrap()
}

fn waiting(snapshot: &RunSnapshot) -> Vec<&str> {
    snapshot.waiting.keys().map(NodeId::as_str).collect()
}

fn output<'a>(report: &'a GraphReport, node: &str, key: &str) -> Option<&'a str> {
    report.node(&n(node))?.output.get(key).map(String::as_str)
}

fn choose(value: &str) -> Answer {
    Answer::Choice {
        selected: vec![value.into()],
    }
}

/// `start → list_tasks → task → minutes → url`.
fn after_meeting(f: &mut Fixture) -> WorkflowId {
    let mut workflow = Workflow::new("After Meeting");
    workflow.graph = Some(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("list_tasks", command("bonprix\ntasks\nlist")),
            node("task", task_choice("steps.list_tasks.output.stdout")),
            node(
                "minutes",
                question(
                    "How many minutes?",
                    AnswerSpec::Number {
                        min: Some(0),
                        max: None,
                        step: None,
                    },
                ),
            ),
            node("url", jira_url()),
        ],
        vec![
            edge("start", Port::Out, "list_tasks"),
            edge("list_tasks", Port::Out, "task"),
            edge("task", Port::Out, "minutes"),
            edge("minutes", Port::Out, "url"),
        ],
    ));
    let id = workflow.id;
    f.profile.workflows.push(workflow);
    id
}

/// Scenario A in the engine: the command's tasks become exactly three
/// options, nothing is chosen for the user, the answers flow on, and the
/// URL comes from the project's configured base.
#[test]
fn after_meeting_lists_tasks_and_builds_jira_url() {
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with(TASKS, 0)]));
    let mut f = decision_fixture(&runner);
    let workflow = after_meeting(&mut f);
    assert!(
        f.issues(workflow)
            .iter()
            .all(|i| i.severity != IssueSeverity::Error),
        "{:?}",
        f.issues(workflow)
    );
    let invocation = Invocation::default();

    let report = step(&f, workflow, None, &[], &invocation);
    let snapshot = paused(&report);
    assert_eq!(waiting(&snapshot), ["task"]);
    let InteractionKind::DynamicChoice { options, .. } = &snapshot.waiting[&n("task")].kind else {
        panic!("a dynamic choice")
    };
    let values: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
    assert_eq!(values, ["BP-1255", "BP-1256", "BP-1257"]);
    let calls = runner.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].program, "bonprix");
    assert_eq!(calls[0].args, ["tasks", "list"]);
    assert!(!calls[0].interpolated);

    let report = step(
        &f,
        workflow,
        Some(&snapshot),
        &[("task", choose("BP-1256"))],
        &invocation,
    );
    let snapshot = paused(&report);
    assert_eq!(waiting(&snapshot), ["minutes"]);
    let report = step(
        &f,
        workflow,
        Some(&snapshot),
        &[("minutes", Answer::Number { value: 30 })],
        &invocation,
    );
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    assert_eq!(output(&report, "task", "value"), Some("BP-1256"));
    assert_eq!(output(&report, "minutes", "answer"), Some("30"));
    assert_eq!(
        output(&report, "url", "url"),
        Some("https://jira.example.test/browse/BP-1256")
    );
    assert_eq!(runner.calls().len(), 1, "the command ran once");
    // History keeps no output of the engine's own nodes: no stdout, no
    // answers.
    for node in &report.nodes {
        let safe = crate::history::safe_report(node, &f.profile, f.engine.registry());
        assert!(safe.output.is_empty(), "{}: {:?}", node.node, safe.output);
    }
}

/// Never auto-select: one option still asks.
#[test]
fn one_option_is_still_asked() {
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with(
        r#"{"tasks":[{"key":"BP-1256","summary":"Export report"}]}"#,
        0,
    )]));
    let mut f = decision_fixture(&runner);
    let workflow = after_meeting(&mut f);
    let report = step(&f, workflow, None, &[], &Invocation::default());
    let snapshot = paused(&report);
    assert_eq!(waiting(&snapshot), ["task"]);
}

/// Scenario A: the base URL is configuration, never a literal; without
/// it no URL is built.
#[test]
fn build_url_requires_configured_base() {
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with(TASKS, 0)]));
    let mut f = decision_fixture(&runner);
    f.profile.projects[0].variables.clear();
    f.profile.project_variables.truncate(1);
    let workflow = after_meeting(&mut f);
    let invocation = Invocation::default();
    let snapshot = paused(&step(&f, workflow, None, &[], &invocation));
    let snapshot = paused(&step(
        &f,
        workflow,
        Some(&snapshot),
        &[("task", choose("BP-1255"))],
        &invocation,
    ));
    let report = step(
        &f,
        workflow,
        Some(&snapshot),
        &[("minutes", Answer::Number { value: 5 })],
        &invocation,
    );
    assert_eq!(report.status, RunStatus::Failed);
    let url = report.node(&n("url")).unwrap();
    assert_eq!(url.error.as_ref().unwrap().code, "reference-missing");
    assert_eq!(output(&report, "url", "url"), None);
    // The example workflow names no host either.
    let example = include_str!("../../../../../docs/examples/after-meeting.workflow.json");
    assert!(example.contains("{{ projects.current.jira_base_url }}"));
    assert!(!example.contains("https://"), "a host in the example");
}

/// Scenario B: only the `CoreDev` branch runs its command.
#[test]
fn scrum_and_hr_branches_never_run_coredev_command() {
    for (answer, calls) in [("scrum", 0), ("hr", 0), ("coredev", 1)] {
        let runner = Arc::new(ScriptedRunner::new(vec![finished_with("ok", 0)]));
        let mut f = decision_fixture(&runner);
        let option = |key: &str, label: &str| ChoiceOption {
            key: key.into(),
            label: label.into(),
        };
        let workflow = f.workflow(graph(
            vec![
                node("start", NodeKind::Trigger),
                node(
                    "kind",
                    question(
                        "Which meeting?",
                        AnswerSpec::Choice {
                            options: vec![
                                option("scrum", "Scrum"),
                                option("hr", "HR"),
                                option("coredev", "CoreDev"),
                            ],
                            from_projects: false,
                            multiple: false,
                            min: None,
                            max: None,
                            branch: true,
                        },
                    ),
                ),
                node("scrum_notes", NodeKind::Wait { minutes: None }),
                node("hr_done", NodeKind::stop()),
                node("coredev_sync", command("bonprix\nsync")),
            ],
            vec![
                edge("start", Port::Out, "kind"),
                edge("kind", Port::Option(0), "scrum_notes"),
                edge("kind", Port::Option(1), "hr_done"),
                edge("kind", Port::Option(2), "coredev_sync"),
            ],
        ));
        let invocation = Invocation::default();
        let snapshot = paused(&step(&f, workflow, None, &[], &invocation));
        let report = step(
            &f,
            workflow,
            Some(&snapshot),
            &[("kind", choose(answer))],
            &invocation,
        );
        assert_eq!(runner.calls().len(), calls, "{answer}");
        if calls == 0 {
            let sync = report.node(&n("coredev_sync")).unwrap();
            assert_eq!(sync.status, NodeStatus::Skipped, "{answer}");
        }
        if answer == "scrum" {
            // Wait for User: waits until the user continues.
            let snapshot = paused(&report);
            assert!(matches!(
                snapshot.waiting[&n("scrum_notes")].kind,
                InteractionKind::WaitForUser { .. }
            ));
            let report = step(
                &f,
                workflow,
                Some(&snapshot),
                &[("scrum_notes", Answer::Continue)],
                &invocation,
            );
            assert_eq!(report.status, RunStatus::Succeeded);
        }
    }
}

/// Keeps every snapshot the engine hands over, as the agent does.
#[derive(Default)]
struct Journal(std::sync::Mutex<Vec<RunSnapshot>>);

impl EffectJournal for Journal {
    fn checkpoint(&self, _execution: Option<crate::ExecutionId>, snapshot: &RunSnapshot) -> bool {
        self.0.lock().unwrap().push(snapshot.clone());
        true
    }
}

/// `start → ready (confirm) → sync (command) → done (confirm)`.
fn with_side_effect(f: &mut Fixture) -> WorkflowId {
    f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("ready", question("Ready?", AnswerSpec::Confirm)),
            node("sync", command("bonprix\nsync")),
            node("done", question("Done?", AnswerSpec::Confirm)),
        ],
        vec![
            edge("start", Port::Out, "ready"),
            edge("ready", Port::Out, "sync"),
            edge("sync", Port::Out, "done"),
        ],
    ))
}

/// Scenario D (core): a command that was running when the run stopped is
/// never run again by itself; the user decides. Back is refused after a
/// node that acts.
#[test]
fn interrupted_node_requires_user_decision() {
    let runner = Arc::new(ScriptedRunner::new(vec![
        finished_with("", 0),
        finished_with("", 0),
    ]));
    let journal = Arc::new(Journal::default());
    let mut f = decision_fixture(&runner);
    f.engine = std::mem::take(&mut f.engine).with_effects(journal.clone());
    let workflow = with_side_effect(&mut f);
    let invocation = Invocation::default();
    let first = paused(&step(&f, workflow, None, &[], &invocation));
    let report = step(
        &f,
        workflow,
        Some(&first),
        &[("ready", Answer::Confirm)],
        &invocation,
    );
    let at_done = paused(&report);
    assert_eq!(runner.calls().len(), 1);
    // The journal got the run before the command started (marked) and
    // after it was recorded (unmarked).
    let snapshots = journal.0.lock().unwrap().clone();
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0].in_flight.len(), 1);
    assert_eq!(snapshots[0].in_flight[0].node, n("sync"));
    assert_eq!(snapshots[1].in_flight, Vec::new());
    assert!(snapshots[1].taken.contains_key(&n("sync")));

    // The agent stopped while the command ran: the run continues from the
    // marked snapshot and asks.
    let crashed: RunSnapshot =
        serde_json::from_str(&serde_json::to_string(&snapshots[0]).unwrap()).unwrap();
    let report = step(&f, workflow, Some(&crashed), &[], &invocation);
    let asked = paused(&report);
    assert!(matches!(
        asked.waiting[&n("sync")].kind,
        InteractionKind::Interrupted { .. }
    ));
    assert_eq!(runner.calls().len(), 1, "never run again by itself");
    // Mark as done: on without running it.
    let report = step(
        &f,
        workflow,
        Some(&asked),
        &[("sync", Answer::MarkDone)],
        &invocation,
    );
    let done = paused(&report);
    assert_eq!(waiting(&done), ["done"]);
    assert_eq!(runner.calls().len(), 1);
    assert_eq!(output(&report, "sync", "interrupted"), Some("true"));
    // Retry: the user's explicit choice runs it again.
    let report = step(
        &f,
        workflow,
        Some(&asked),
        &[("sync", Answer::Retry)],
        &invocation,
    );
    assert_eq!(waiting(&paused(&report)), ["done"]);
    assert_eq!(runner.calls().len(), 2);

    // Back from `done` would pass the command: refused, naming it.
    assert_eq!(at_done.back_target(), Err(Some(n("sync"))));
}

/// Back works when nothing between the two questions acted.
#[test]
fn back_returns_to_the_previous_question_when_safe() {
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("first", question("First?", AnswerSpec::YesNo)),
            node("second", question("Second?", AnswerSpec::Confirm)),
        ],
        vec![
            edge("start", Port::Out, "first"),
            edge("first", Port::True, "second"),
        ],
    ));
    let invocation = Invocation::default();
    let first = paused(&step(&f, workflow, None, &[], &invocation));
    assert_eq!(first.back_target(), Err(None), "nothing before");
    let mut second = paused(&step(
        &f,
        workflow,
        Some(&first),
        &[("first", Answer::YesNo { value: true })],
        &invocation,
    ));
    assert_eq!(second.back_target(), Ok(n("first")));
    assert_eq!(second.rewind(), Ok(n("first")));
    let again = paused(&step(&f, workflow, Some(&second), &[], &invocation));
    assert_eq!(waiting(&again), ["first"]);
}

/// Scenario F: the engine's own checks before a command runs.
#[test]
fn command_refuses_line_break_from_output() {
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with("ok", 0)]));
    let mut f = decision_fixture(&runner);
    let text = f.probe("BP-1\n--upload-pack=evil", &[]);
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            action("text", text),
            node(
                "run",
                command("bonprix\nfetch\n{{ steps.text.output.value }}"),
            ),
        ],
        vec![
            edge("start", Port::Out, "text"),
            edge("text", Port::Out, "run"),
        ],
    ));
    let report = step(&f, workflow, None, &[], &Invocation::default());
    let run = report.node(&n("run")).unwrap();
    assert_eq!(run.error.as_ref().unwrap().code, "command-line-break");
    assert!(!run.error.as_ref().unwrap().message.contains("evil"));
    assert_eq!(runner.calls().len(), 0);
}

/// Scenario F: a secret never becomes a command item; an interpolated
/// item is marked for the runner (which refuses shells with it).
#[test]
fn secret_variable_refused_in_command() {
    use crate::variables::doubles::MemoryVariables;
    use crate::variables::{
        ScopeKey, VariableDefinition, VariableKey, VariableScope, VariableType,
    };
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with("ok", 0)]));
    let mut f = decision_fixture(&runner);
    let key = VariableKey::new("deploy.token").unwrap();
    let variables = MemoryVariables::new(f.profile.clone())
        .define(VariableDefinition::new(
            key.clone(),
            VariableType::SecretRef,
            &[VariableScope::Global],
        ))
        .set(
            &key,
            ScopeKey::Global,
            VariableValue::SecretRef(crate::CredentialId::new("deploy.token").unwrap()),
        );
    f.engine = std::mem::take(&mut f.engine).with_variables(Arc::new(variables));
    let mut secret = command("unused");
    if let NodeKind::Command(c) = &mut secret {
        c.command = Mapping::Variable {
            reference: crate::variables::VariableRef::parse("shared.deploy.token").unwrap(),
            default: None,
        };
    }
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("secret", secret),
            node(
                "tool",
                command("bonprix\nopen\n{{ steps.secret.output.errorCode }}"),
            ),
        ],
        vec![
            edge("start", Port::Out, "secret"),
            edge("secret", Port::Error, "tool"),
        ],
    ));
    let report = step(&f, workflow, None, &[], &Invocation::default());
    let secret = report.node(&n("secret")).unwrap();
    assert_eq!(secret.error.as_ref().unwrap().code, "command-secret");
    let calls = runner.calls();
    assert_eq!(calls.len(), 1, "only the second command ran");
    assert!(calls[0].interpolated, "an item came from a reference");
}

/// Consent: a program not allowed yet pauses the run; allowing it runs
/// the command with the consent; refusing takes the error path.
#[test]
fn command_asks_consent_and_runs_only_when_allowed() {
    for (allow, ran) in [(true, true), (false, false)] {
        let runner = Arc::new(ScriptedRunner::new(vec![
            CommandOutcome::NeedsConsent {
                executable: "/opt/bonprix/bin/bonprix".into(),
                working_directory: None,
            },
            finished_with(TASKS, 0),
        ]));
        let mut f = decision_fixture(&runner);
        let workflow = after_meeting(&mut f);
        let invocation = Invocation::default();
        let asked = paused(&step(&f, workflow, None, &[], &invocation));
        let InteractionKind::Consent { executable, .. } = &asked.waiting[&n("list_tasks")].kind
        else {
            panic!("consent")
        };
        assert_eq!(executable, "/opt/bonprix/bin/bonprix");
        let report = step(
            &f,
            workflow,
            Some(&asked),
            &[("list_tasks", Answer::Consent { allow })],
            &invocation,
        );
        let calls = runner.calls();
        assert_eq!(calls.len(), if ran { 2 } else { 1 });
        if ran {
            assert!(calls[1].consented);
            assert_eq!(waiting(&paused(&report)), ["task"]);
        } else {
            assert_eq!(report.status, RunStatus::Failed);
            assert_eq!(
                report
                    .node(&n("list_tasks"))
                    .unwrap()
                    .error
                    .as_ref()
                    .unwrap()
                    .code,
                "command-not-allowed"
            );
        }
    }
}

/// `onError: ask`: a failure pauses; Retry is an explicit choice.
#[test]
fn a_failure_that_asks_waits_for_the_user() {
    let runner = Arc::new(ScriptedRunner::new(vec![
        finished_with("", 2),
        finished_with(TASKS, 0),
    ]));
    let mut f = decision_fixture(&runner);
    let workflow = after_meeting(&mut f);
    if let Some(NodeKind::Command(c)) = f
        .profile
        .workflows
        .last_mut()
        .and_then(|w| w.graph.as_mut())
        .and_then(|g| g.nodes.iter_mut().find(|n| n.id.as_str() == "list_tasks"))
        .map(|n| &mut n.kind)
    {
        c.policy.on_error = OnError::Ask;
    }
    let invocation = Invocation::default();
    let asked = paused(&step(&f, workflow, None, &[], &invocation));
    let InteractionKind::Failure { code, .. } = &asked.waiting[&n("list_tasks")].kind else {
        panic!("failure")
    };
    assert_eq!(code, "command-exit");
    assert_eq!(runner.calls().len(), 1);
    let report = step(
        &f,
        workflow,
        Some(&asked),
        &[("list_tasks", Answer::Retry)],
        &invocation,
    );
    assert_eq!(runner.calls().len(), 2);
    assert_eq!(waiting(&paused(&report)), ["task"]);
}

/// Decision 8: a test run mocks or skips what acts.
#[test]
fn test_mode_runs_no_side_effects() {
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let workflow = after_meeting(&mut f);
    // Without a mock the command is skipped: no options to ask.
    let skipping = Invocation {
        test: Some(TestMode::default()),
        ..Invocation::default()
    };
    let report = step(&f, workflow, None, &[], &skipping);
    assert_eq!(
        report.node(&n("list_tasks")).unwrap().message,
        "skipped (test)"
    );
    assert_eq!(runner.calls().len(), 0);
    // With a mock its result feeds the choice.
    let mocked = Invocation {
        test: Some(TestMode {
            mocks: BTreeMap::from([(
                n("list_tasks"),
                Mock {
                    outputs: BTreeMap::from([("stdout".to_owned(), TASKS.to_owned())]),
                    exit_code: Some(0),
                    fail: None,
                },
            )]),
            allow_side_effects: false,
        }),
        ..Invocation::default()
    };
    let snapshot = paused(&step(&f, workflow, None, &[], &mocked));
    assert_eq!(waiting(&snapshot), ["task"]);
    assert!(snapshot.test.is_some(), "a paused test run keeps its mocks");
    assert_eq!(runner.calls().len(), 0, "never ran");
}

/// Dynamic Choice errors take `error` (with `errorCode`) or `empty`.
#[test]
fn choice_errors_route_to_their_ports() {
    for (stdout, port_node, code) in [
        ("{bad", "broken", Some("choice-invalid-json")),
        (r#"{"tasks": []}"#, "nothing", None),
    ] {
        let runner = Arc::new(ScriptedRunner::new(vec![finished_with(stdout, 0)]));
        let mut f = decision_fixture(&runner);
        let workflow = f.workflow(graph(
            vec![
                node("start", NodeKind::Trigger),
                node("list_tasks", command("bonprix\ntasks\nlist")),
                node("task", task_choice("steps.list_tasks.output.stdout")),
                node("broken", NodeKind::stop()),
                node("nothing", NodeKind::stop()),
            ],
            vec![
                edge("start", Port::Out, "list_tasks"),
                edge("list_tasks", Port::Out, "task"),
                edge("task", Port::Error, "broken"),
                edge("task", Port::Empty, "nothing"),
            ],
        ));
        let report = step(&f, workflow, None, &[], &Invocation::default());
        assert_eq!(report.status, RunStatus::Succeeded, "{stdout}");
        assert_eq!(
            status(&report, port_node),
            NodeStatus::Succeeded,
            "{stdout}"
        );
        assert_eq!(output(&report, "task", "errorCode"), code, "{stdout}");
    }
}

/// Conditions compare any reference; a question may be hidden by one.
#[test]
fn conditions_and_hidden_questions() {
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node(
                "minutes",
                question(
                    "Minutes?",
                    AnswerSpec::Number {
                        min: None,
                        max: None,
                        step: None,
                    },
                ),
            ),
            node(
                "long",
                NodeKind::Condition {
                    predicate: Predicate::All {
                        of: vec![
                            Predicate::Compare {
                                left: Operand::Reference {
                                    reference: crate::variables::VariableRef::parse(
                                        "steps.minutes.output.answer",
                                    )
                                    .unwrap(),
                                },
                                op: CompareOp::Ge,
                                right: Operand::Value { value: "30".into() },
                            },
                            Predicate::Compare {
                                left: Operand::Reference {
                                    reference: crate::variables::VariableRef::parse(
                                        "projects.current.jira_base_url",
                                    )
                                    .unwrap(),
                                },
                                op: CompareOp::StartsWith,
                                right: Operand::Value {
                                    value: "https://".into(),
                                },
                            },
                        ],
                    },
                },
            ),
            node(
                "why",
                NodeKind::Question(Question {
                    visible_when: Some(Predicate::Compare {
                        left: Operand::Reference {
                            reference: crate::variables::VariableRef::parse(
                                "steps.minutes.output.answer",
                            )
                            .unwrap(),
                        },
                        op: CompareOp::Gt,
                        right: Operand::Value { value: "60".into() },
                    }),
                    ..match question(
                        "Why so long?",
                        AnswerSpec::Text {
                            min_length: 1,
                            max_length: None,
                            multiline: false,
                            sensitive: false,
                            pattern: None,
                        },
                    ) {
                        NodeKind::Question(q) => q,
                        _ => unreachable!(),
                    }
                }),
            ),
            node("end", NodeKind::stop()),
        ],
        vec![
            edge("start", Port::Out, "minutes"),
            edge("minutes", Port::Out, "long"),
            edge("long", Port::True, "why"),
            edge("why", Port::Out, "end"),
        ],
    ));
    let invocation = Invocation::default();
    let snapshot = paused(&step(&f, workflow, None, &[], &invocation));
    // 45 minutes: long, but not long enough to ask why.
    let report = step(
        &f,
        workflow,
        Some(&snapshot),
        &[("minutes", Answer::Number { value: 45 })],
        &invocation,
    );
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    assert_eq!(output(&report, "why", "skipped"), Some("true"));
    assert_eq!(status(&report, "end"), NodeStatus::Succeeded);
}

/// Business states: a transition follows the declaration.
#[test]
fn transitions_move_the_business_state() {
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node(
                "work",
                NodeKind::Transition {
                    to: "in_progress".into(),
                },
            ),
            node("again", NodeKind::Transition { to: "open".into() }),
            node("refused", NodeKind::stop()),
        ],
        vec![
            edge("start", Port::Out, "work"),
            edge("work", Port::Out, "again"),
            edge("again", Port::Error, "refused"),
        ],
    ));
    let state = |key: &str| BusinessState {
        key: key.into(),
        label: key.replace('_', " "),
        terminal: false,
    };
    f.profile.workflows.last_mut().unwrap().states = Some(StateMachine {
        initial: "open".into(),
        states: vec![state("open"), state("in_progress")],
        transitions: vec![StateTransition {
            from: "open".into(),
            to: "in_progress".into(),
            when: None,
            reopen: false,
        }],
        on_enter: BTreeMap::new(),
        on_exit: BTreeMap::new(),
    });
    let report = step(&f, workflow, None, &[], &Invocation::default());
    assert_eq!(output(&report, "work", "state"), Some("in_progress"));
    assert_eq!(output(&report, "work", "previous"), Some("open"));
    assert_eq!(
        output(&report, "again", "errorCode"),
        Some("transition-not-allowed")
    );
    assert_eq!(status(&report, "refused"), NodeStatus::Succeeded);
}

/// Scenario G: the Daily Scrum example (graph version 1) runs as before,
/// and snapshots of versions 1 and 2 continue under version 3.
#[test]
fn daily_scrum_example_runs_unchanged_and_old_snapshots_resume() {
    const DAILY_SCRUM: &str =
        include_str!("../../../../../docs/examples/daily-scrum.workflow.json");
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let workflow: Workflow = serde_json::from_str(DAILY_SCRUM).unwrap();
    let id = workflow.id;
    f.profile.workflows.push(workflow);
    let invocation = Invocation::default();
    let snapshot = paused(&step(&f, id, None, &[], &invocation));
    assert_eq!(waiting(&snapshot), ["attended"]);
    for version in [1, 2] {
        let mut json = serde_json::to_value(&snapshot).unwrap();
        json["version"] = serde_json::json!(version);
        for field in [
            "revision",
            "businessState",
            "checkpoints",
            "inFlight",
            "test",
        ] {
            json.as_object_mut().unwrap().remove(field);
        }
        let old: RunSnapshot = serde_json::from_value(json).unwrap();
        let report = step(
            &f,
            id,
            Some(&old),
            &[("attended", Answer::YesNo { value: true })],
            &invocation,
        );
        assert_eq!(waiting(&paused(&report)), ["project"], "version {version}");
    }
}

/// The run's variables: `workflow.vars.<key>` and `workflow.state`.
#[test]
fn workflow_vars_and_state_resolve_in_a_run() {
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node(
                "url",
                NodeKind::BuildUrl(BuildUrl {
                    base: template("{{ projects.current.jira_base_url }}"),
                    path: vec![template("{{ workflow.state }}")],
                    query: vec![QueryParameter {
                        name: "who".into(),
                        value: template("{{ workflow.vars.who }}"),
                    }],
                    fragment: None,
                    allow_http: false,
                }),
            ),
        ],
        vec![edge("start", Port::Out, "url")],
    ));
    let owned = f.profile.workflows.last_mut().unwrap();
    owned.variables = vec![WorkflowVariable {
        initial: Some("Jan Kowalski".into()),
        ..WorkflowVariable::new("who", ValueKind::Text)
    }];
    owned.states = Some(StateMachine {
        initial: "open".into(),
        states: vec![BusinessState {
            key: "open".into(),
            label: "Open".into(),
            terminal: false,
        }],
        transitions: Vec::new(),
        on_enter: BTreeMap::new(),
        on_exit: BTreeMap::new(),
    });
    let report = step(&f, workflow, None, &[], &Invocation::default());
    assert_eq!(
        output(&report, "url", "url"),
        Some("https://jira.example.test/open?who=Jan+Kowalski")
    );
}

/// The After Meeting example is valid and runs to the task choice.
#[test]
fn the_after_meeting_example_is_valid_and_runs() {
    const EXAMPLE: &str = include_str!("../../../../../docs/examples/after-meeting.workflow.json");
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with(TASKS, 0)]));
    let mut f = decision_fixture(&runner);
    let workflow: Workflow = serde_json::from_str(EXAMPLE).unwrap();
    assert_eq!(
        workflow.graph.as_ref().unwrap().required_version(),
        GRAPH_VERSION
    );
    let id = workflow.id;
    f.profile.workflows.push(workflow);
    let issues = f.issues(id);
    assert!(
        issues.iter().all(|i| i.severity != IssueSeverity::Error),
        "{issues:?}"
    );
    let snapshot = paused(&step(&f, id, None, &[], &Invocation::default()));
    assert_eq!(waiting(&snapshot), ["task"]);
}

/// Wait for Event: an event that matches continues the run; the time
/// running out takes `timeout`.
#[test]
fn wait_for_event_continues_on_a_matching_event_or_times_out() {
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node(
                "ended",
                NodeKind::WaitEvent {
                    source: "calls.meetingEnded".into(),
                    match_fields: BTreeMap::from([("meeting".to_owned(), "daily".to_owned())]),
                    timeout_minutes: Some(60),
                },
            ),
            node("after", NodeKind::stop()),
            node("late", NodeKind::stop()),
        ],
        vec![
            edge("start", Port::Out, "ended"),
            edge("ended", Port::Out, "after"),
            edge("ended", Port::Timeout, "late"),
        ],
    ));
    let invocation = Invocation::default();
    let snapshot = paused(&step(&f, workflow, None, &[], &invocation));
    assert!(matches!(
        snapshot.waiting[&n("ended")].kind,
        InteractionKind::Event { .. }
    ));
    let event = |meeting: &str| Answer::Event {
        id: "manual-1".into(),
        fields: BTreeMap::from([("meeting".to_owned(), meeting.to_owned())]),
    };
    // Another meeting's event does not fit: it keeps waiting.
    let report = step(
        &f,
        workflow,
        Some(&snapshot),
        &[("ended", event("planning"))],
        &invocation,
    );
    assert_eq!(waiting(&paused(&report)), ["ended"]);
    let report = step(
        &f,
        workflow,
        Some(&snapshot),
        &[("ended", event("daily"))],
        &invocation,
    );
    assert_eq!(status(&report, "after"), NodeStatus::Succeeded);
    assert_eq!(output(&report, "ended", "eventId"), Some("manual-1"));
    let report = step(
        &f,
        workflow,
        Some(&snapshot),
        &[("ended", Answer::TimedOut)],
        &invocation,
    );
    assert_eq!(status(&report, "late"), NodeStatus::Succeeded);
    assert_eq!(status(&report, "after"), NodeStatus::Skipped);
}

/// A checklist with items read from an earlier output.
#[test]
fn checklist_items_come_from_data() {
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with(
        r#"{"tasks":[{"key":"bp_1255","summary":"Fix login"},{"key":"bp_1256","summary":"Export report"}]}"#,
        0,
    )]));
    let mut f = decision_fixture(&runner);
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("list_tasks", command("bonprix\ntasks\nlist")),
            node(
                "todo",
                NodeKind::Checklist(crate::graph::interactive::Checklist {
                    title: "Today".into(),
                    items: Vec::new(),
                    completion: crate::graph::interactive::Completion::AllRequired,
                    auto_continue: true,
                    items_from: Some(tasks_source("steps.list_tasks.output.stdout")),
                    deadline_minutes: None,
                }),
            ),
        ],
        vec![
            edge("start", Port::Out, "list_tasks"),
            edge("list_tasks", Port::Out, "todo"),
        ],
    ));
    // Items from a command's output: sensitive, refused for checklists.
    let codes: Vec<String> = f
        .issues(workflow)
        .into_iter()
        .filter_map(|i| i.code)
        .collect();
    assert!(
        codes.contains(&"choice-sensitive-source".to_owned()),
        "{codes:?}"
    );
    // From a variable that is not sensitive they are shown.
    let source = crate::graph::decision::DynamicSource {
        source: crate::graph::decision::ChoiceSource::Variable {
            reference: crate::variables::VariableRef::parse("workflow.vars.tasks").unwrap(),
        },
        ..tasks_source("steps.list_tasks.output.stdout")
    };
    let owned = f.profile.workflows.last_mut().unwrap();
    owned.variables = vec![WorkflowVariable {
        initial: Some(
            r#"{"tasks":[{"key":"bp_1255","summary":"Fix login"},{"key":"bp_1256","summary":"Export report"}]}"#
                .into(),
        ),
        ..WorkflowVariable::new("tasks", ValueKind::Text)
    }];
    if let Some(NodeKind::Checklist(checklist)) = owned
        .graph
        .as_mut()
        .and_then(|g| g.nodes.iter_mut().find(|n| n.id.as_str() == "todo"))
        .map(|n| &mut n.kind)
    {
        checklist.items_from = Some(source);
    }
    let snapshot = paused(&step(&f, workflow, None, &[], &Invocation::default()));
    let InteractionKind::Checklist { items, .. } = &snapshot.waiting[&n("todo")].kind else {
        panic!("a checklist")
    };
    let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels, ["Fix login", "Export report"]);
}

/// A shared variable `key` with `value`, sensitive or not, for this
/// engine's runs.
fn shared_variable(f: &mut Fixture, key: &str, value: &str, sensitive: bool) {
    use crate::variables::doubles::MemoryVariables;
    use crate::variables::{
        ScopeKey, VariableDefinition, VariableKey, VariableScope, VariableType,
    };
    let key = VariableKey::new(key).unwrap();
    let mut definition =
        VariableDefinition::new(key.clone(), VariableType::String, &[VariableScope::Global]);
    definition.sensitive = sensitive;
    let variables = MemoryVariables::new(f.profile.clone())
        .define(definition)
        .set(&key, ScopeKey::Global, VariableValue::String(value.into()));
    f.engine = std::mem::take(&mut f.engine).with_variables(Arc::new(variables));
}

/// Review H1: a sensitive variable never becomes part of a command line
/// or its working folder (the reviewer's probe), and the validator
/// refuses a sensitive node output in a command.
#[test]
fn sensitive_values_never_reach_a_command() {
    for in_directory in [false, true] {
        let runner = Arc::new(ScriptedRunner::new(vec![finished_with("ok", 0)]));
        let mut f = decision_fixture(&runner);
        shared_variable(&mut f, "deploy.password", "hunter2", true);
        let mut login = command(if in_directory {
            "bonprix\nlogin"
        } else {
            "bonprix\nlogin\n--password={{ shared.deploy.password }}"
        });
        if in_directory && let NodeKind::Command(c) = &mut login {
            c.working_directory = Some(template("/srv/{{ shared.deploy.password }}"));
        }
        let workflow = f.workflow(graph(
            vec![node("start", NodeKind::Trigger), node("login", login)],
            vec![edge("start", Port::Out, "login")],
        ));
        let report = step(&f, workflow, None, &[], &Invocation::default());
        assert_eq!(report.status, RunStatus::Failed, "{in_directory}");
        let error = report.node(&n("login")).unwrap().error.clone().unwrap();
        assert_eq!(error.code, "command-secret", "{in_directory}");
        assert!(!error.message.contains("hunter2"));
        assert_eq!(runner.calls().len(), 0, "the runner never saw it");
    }

    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("list_tasks", command("bonprix\ntasks\nlist")),
            node(
                "open",
                command("bonprix\nopen\n{{ steps.list_tasks.output.stderr }}"),
            ),
        ],
        vec![
            edge("start", Port::Out, "list_tasks"),
            edge("list_tasks", Port::Out, "open"),
        ],
    ));
    let codes: Vec<String> = f
        .issues(workflow)
        .into_iter()
        .filter_map(|i| i.code)
        .collect();
    assert!(codes.contains(&"command-secret".to_owned()), "{codes:?}");
}

/// Review L1: the programs that run what their arguments say are one
/// list for the terminal and the Run Command node.
#[test]
fn interpolated_arguments_are_refused_for_programs_that_run_them() {
    for program in ["git", "tar", "rsync", "awk", "sed", "nodejs", "bash", "env"] {
        let runner = Arc::new(ScriptedRunner::new(vec![]));
        let mut f = decision_fixture(&runner);
        let workflow = f.workflow(graph(
            vec![
                node("start", NodeKind::Trigger),
                node(
                    "run",
                    command(&format!(
                        "{program}\n{{{{ projects.current.jira_base_url }}}}"
                    )),
                ),
            ],
            vec![edge("start", Port::Out, "run")],
        ));
        let codes: Vec<String> = f
            .issues(workflow)
            .into_iter()
            .filter_map(|i| i.code)
            .collect();
        assert!(
            codes.contains(&"command-shell-interpolation".to_owned()),
            "{program}: {codes:?}"
        );
    }
    assert!(!crate::script_grants::runs_what_arguments_say("bonprix"));
    assert!(crate::script_grants::runs_what_arguments_say(
        "/usr/bin/pypy3.10"
    ));
}

/// A step workflow (Multi Action) with one step running `action`.
fn steps_workflow(f: &mut Fixture, action: crate::ActionInstanceId) -> WorkflowId {
    let mut workflow = Workflow::new("Steps");
    workflow.steps = vec![crate::workflow::WorkflowStep::new(
        action,
        crate::workflow::OnFailure::Stop,
    )];
    let id = workflow.id;
    f.profile.workflows.push(workflow);
    id
}

/// A test run (no side effects) mocking `node` with no outputs.
fn mocking(node: &str) -> Invocation {
    Invocation {
        test: Some(TestMode {
            mocks: BTreeMap::from([(
                n(node),
                Mock {
                    outputs: BTreeMap::new(),
                    exit_code: None,
                    fail: None,
                },
            )]),
            allow_side_effects: false,
        }),
        ..Invocation::default()
    }
}

/// Review M1: a test run acts nowhere, also through Call and Loop into
/// step workflows and a state's entry workflow; a parent's mock never
/// applies to a nested workflow's node; a Call node can be mocked.
#[test]
fn test_runs_act_nowhere_in_nested_workflows() {
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let change = f.add(
        changer_type(),
        "change",
        crate::ActionParameters::new().with("message", ParameterValue::Text("changed".into())),
    );
    let steps = steps_workflow(&mut f, change);
    let inner_read = f.probe("inner read", &[]);
    let inner = f.workflow(graph(
        vec![node("start", NodeKind::Trigger), action("x", inner_read)],
        vec![edge("start", Port::Out, "x")],
    ));
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node(
                "call",
                NodeKind::Call {
                    workflow: steps,
                    inputs: BTreeMap::new(),
                    policy: ErrorPolicy::default(),
                },
            ),
            node(
                "repeat",
                NodeKind::Loop {
                    workflow: steps,
                    times: 2,
                },
            ),
            node(
                "nested",
                NodeKind::Call {
                    workflow: inner,
                    inputs: BTreeMap::new(),
                    policy: ErrorPolicy::default(),
                },
            ),
            node("done", NodeKind::Transition { to: "done".into() }),
        ],
        vec![
            edge("start", Port::Out, "call"),
            edge("call", Port::Out, "repeat"),
            edge("repeat", Port::Out, "nested"),
            edge("nested", Port::Out, "done"),
        ],
    ));
    let state = |key: &str| BusinessState {
        key: key.into(),
        label: key.into(),
        terminal: false,
    };
    f.profile.workflows.last_mut().unwrap().states = Some(StateMachine {
        initial: "open".into(),
        states: vec![state("open"), state("done")],
        transitions: vec![StateTransition {
            from: "open".into(),
            to: "done".into(),
            when: None,
            reopen: false,
        }],
        on_enter: BTreeMap::from([("done".to_owned(), steps)]),
        on_exit: BTreeMap::new(),
    });
    // The parent mocks its own `x`, which it does not have: the nested
    // workflow's `x` still runs (it only reads).
    let test = mocking("x");
    let report = step(&f, workflow, None, &[], &test);
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    assert_eq!(f.ran(), ["inner read"], "nothing changed, the read ran");

    // A mock replaces the called workflow.
    f.log.lock().unwrap().clear();
    let mocked = mocking("nested");
    let report = step(&f, workflow, None, &[], &mocked);
    assert_eq!(report.node(&n("nested")).unwrap().message, "mocked (test)");
    assert_eq!(f.ran(), Vec::<String>::new());

    // A real run changes things four times: Call, Loop twice, entry.
    f.log.lock().unwrap().clear();
    let report = step(&f, workflow, None, &[], &Invocation::default());
    assert_eq!(report.status, RunStatus::Succeeded);
    assert_eq!(
        f.ran(),
        ["changed", "changed", "changed", "inner read", "changed"]
    );
}

/// Review NIT: a mocked exit code counts like the command's own.
#[test]
fn a_mocked_exit_code_is_judged_like_the_command() {
    for (exit_code, failed) in [(0, false), (3, true)] {
        let runner = Arc::new(ScriptedRunner::new(vec![]));
        let mut f = decision_fixture(&runner);
        let workflow = f.workflow(graph(
            vec![
                node("start", NodeKind::Trigger),
                node("run", command("bonprix\nsync")),
                node("broken", NodeKind::stop()),
            ],
            vec![
                edge("start", Port::Out, "run"),
                edge("run", Port::Error, "broken"),
            ],
        ));
        let test = Invocation {
            test: Some(TestMode {
                mocks: BTreeMap::from([(
                    n("run"),
                    Mock {
                        outputs: BTreeMap::from([("stdout".to_owned(), "ok".to_owned())]),
                        exit_code: Some(exit_code),
                        fail: None,
                    },
                )]),
                allow_side_effects: false,
            }),
            ..Invocation::default()
        };
        let report = step(&f, workflow, None, &[], &test);
        let expected = exit_code.to_string();
        assert_eq!(output(&report, "run", "exitCode"), Some(expected.as_str()));
        assert_eq!(
            output(&report, "run", "errorCode"),
            failed.then_some("command-exit")
        );
        assert_eq!(
            status(&report, "broken"),
            if failed {
                NodeStatus::Succeeded
            } else {
                NodeStatus::Skipped
            }
        );
        assert_eq!(runner.calls().len(), 0);
    }
}

/// Review M2: a sensitive variable is never a source of options, flag or
/// not; options read from a sensitive output keep their texts sensitive.
#[test]
fn dynamic_choice_never_shows_a_sensitive_variable() {
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    shared_variable(&mut f, "team.tasks", TASKS, true);
    let source = |reference: &str| crate::graph::decision::DynamicSource {
        source: crate::graph::decision::ChoiceSource::Variable {
            reference: crate::variables::VariableRef::parse(reference).unwrap(),
        },
        ..tasks_source("steps.list_tasks.output.stdout")
    };
    let choice = |reference: &str| {
        NodeKind::DynamicChoice(DynamicChoice {
            options: source(reference),
            // The flag admits sensitive node outputs only.
            shows_sensitive_source: true,
            ..match task_choice("steps.x.output.y") {
                NodeKind::DynamicChoice(c) => c,
                _ => unreachable!(),
            }
        })
    };
    // In the run (the shared variable's sensitivity is known there).
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("task", choice("shared.team.tasks")),
        ],
        vec![edge("start", Port::Out, "task")],
    ));
    let report = step(&f, workflow, None, &[], &Invocation::default());
    assert_eq!(report.status, RunStatus::Failed);
    assert_eq!(
        output(&report, "task", "errorCode"),
        Some("choice-sensitive-source")
    );
    // In validation: a sensitive workflow variable.
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("task", choice("workflow.vars.tasks")),
        ],
        vec![edge("start", Port::Out, "task")],
    ));
    f.profile.workflows.last_mut().unwrap().variables = vec![WorkflowVariable {
        sensitive: true,
        ..WorkflowVariable::new("tasks", ValueKind::Text)
    }];
    let codes: Vec<String> = f
        .issues(workflow)
        .into_iter()
        .filter_map(|i| i.code)
        .collect();
    assert!(
        codes.contains(&"choice-sensitive-source".to_owned()),
        "{codes:?}"
    );

    // From a command's output (flag set): label and the like stay
    // sensitive; the chosen value is the user's pick.
    let outputs = interactive_outputs(&task_choice("steps.list_tasks.output.stdout"));
    let sensitive = |key: &str| outputs.iter().find(|o| o.key == key).unwrap().sensitive;
    assert!(sensitive("label") && sensitive("description") && sensitive("group"));
    assert!(!sensitive("value"));
}

/// Review L3: a test run is never continued as a real one (after a
/// restart the agent has no test settings), nor a real run as a test.
#[test]
fn test_and_real_runs_never_continue_as_each_other() {
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let workflow = with_side_effect(&mut f);
    let test = Invocation {
        test: Some(TestMode::default()),
        ..Invocation::default()
    };
    let tested = paused(&step(&f, workflow, None, &[], &test));
    let real = paused(&step(&f, workflow, None, &[], &Invocation::default()));
    let mut context = ActiveProjectContext::new(&f.profile);
    let machine = MachineConfig::new(Os::current());
    let answers = BTreeMap::from([(n("ready"), Answer::Confirm)]);
    for (snapshot, invocation) in [(&tested, Invocation::default()), (&real, test.clone())] {
        let refused = f.engine.resume_workflow_as(
            &f.profile,
            &machine,
            &mut context,
            workflow,
            snapshot,
            &answers,
            &invocation,
            &CancellationToken::new(),
            &|_| {},
        );
        assert!(
            matches!(refused, Err(crate::EngineError::InvalidWorkflow(_))),
            "{refused:?}"
        );
    }
    // The test run continues as a test: the command is skipped.
    let report = step(
        &f,
        workflow,
        Some(&tested),
        &[("ready", Answer::Confirm)],
        &test,
    );
    assert_eq!(report.node(&n("sync")).unwrap().message, "skipped (test)");
    assert_eq!(runner.calls().len(), 0);
}

/// Review M2b: the flag admits only private data a program returned (a
/// command's output); a secret (here a sensitive answer) is never a
/// source of options, flag or not, so it can never become a `value`.
#[test]
fn a_sensitive_answer_is_never_a_source_of_options() {
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node(
                "password",
                question(
                    "Password?",
                    AnswerSpec::Text {
                        min_length: 1,
                        max_length: None,
                        multiline: false,
                        sensitive: true,
                        pattern: None,
                    },
                ),
            ),
            // `showsSensitiveSource` is set.
            node("task", task_choice("steps.password.output.answer")),
        ],
        vec![
            edge("start", Port::Out, "password"),
            edge("password", Port::Out, "task"),
        ],
    ));
    let codes: Vec<String> = f
        .issues(workflow)
        .into_iter()
        .filter_map(|i| i.code)
        .collect();
    assert!(
        codes.contains(&"choice-sensitive-source".to_owned()),
        "{codes:?}"
    );
    let refused = f.engine.execute_workflow_as(
        &f.profile,
        &MachineConfig::new(Os::current()),
        &mut ActiveProjectContext::new(&f.profile),
        workflow,
        &BTreeMap::new(),
        &Invocation::default(),
        &CancellationToken::new(),
        &|_| {},
    );
    assert!(refused.is_err(), "{refused:?}");

    // A command's output is private data: admitted with the flag
    // (scenario A), and its kind is known.
    let reference = crate::graph::Reference {
        node: n("list_tasks"),
        output: "stdout".into(),
    };
    let scenario = after_meeting(&mut f);
    let graph = f.profile.workflow(scenario).unwrap().graph.clone().unwrap();
    assert!(crate::graph::private_data_output(
        &graph,
        &f.profile,
        f.engine.registry(),
        &reference
    ));
    let answer = crate::graph::Reference {
        node: n("minutes"),
        output: "answer".into(),
    };
    assert!(!crate::graph::private_data_output(
        &graph,
        &f.profile,
        f.engine.registry(),
        &answer
    ));
}

/// A checklist with a deadline: the caller answers `timedOut` at
/// `due_at` and the checklist ends through `overdue`, keeping the ticks
/// so far; without a deadline `timedOut` does not fit.
#[test]
fn an_overdue_checklist_continues_through_overdue_with_its_ticks() {
    use crate::graph::interactive::{Checklist, ChecklistItem, Completion};
    for deadline in [Some(30), None] {
        let runner = Arc::new(ScriptedRunner::new(vec![]));
        let mut f = decision_fixture(&runner);
        let item = |key: &str| ChecklistItem {
            key: key.into(),
            label: key.into(),
            optional: false,
            condition: None,
        };
        let mut edges = vec![
            edge("start", Port::Out, "todo"),
            edge("todo", Port::Out, "done"),
        ];
        let mut nodes = vec![node("done", NodeKind::stop())];
        if deadline.is_some() {
            edges.push(edge("todo", Port::Overdue, "late"));
            nodes.push(node("late", NodeKind::stop()));
        }
        nodes.extend([
            node("start", NodeKind::Trigger),
            node(
                "todo",
                NodeKind::Checklist(Checklist {
                    title: "After the meeting".into(),
                    items: vec![item("notes"), item("jira")],
                    completion: Completion::AllRequired,
                    auto_continue: true,
                    items_from: None,
                    deadline_minutes: deadline,
                }),
            ),
        ]);
        let workflow = f.workflow(graph(nodes, edges));
        let invocation = Invocation::default();
        let mut snapshot = paused(&step(&f, workflow, None, &[], &invocation));
        let waiting = snapshot.waiting.get_mut(&n("todo")).unwrap();
        let InteractionKind::Checklist {
            deadline_minutes, ..
        } = &waiting.kind
        else {
            panic!("a checklist")
        };
        assert_eq!(*deadline_minutes, deadline);
        waiting.set_checked("notes", true).unwrap();
        if deadline.is_none() {
            assert!(waiting.accept(&Answer::TimedOut).is_err());
            continue;
        }
        let report = step(
            &f,
            workflow,
            Some(&snapshot),
            &[("todo", Answer::TimedOut)],
            &invocation,
        );
        assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
        assert_eq!(status(&report, "late"), NodeStatus::Succeeded);
        assert_eq!(status(&report, "done"), NodeStatus::Skipped);
        assert_eq!(output(&report, "todo", "overdue"), Some("true"));
        assert_eq!(output(&report, "todo", "checked"), Some("1"));
        assert_eq!(output(&report, "todo", "notes"), Some("true"));
        assert_eq!(output(&report, "todo", "jira"), Some("false"));
    }
}

/// `start → term (Interactive Terminal) → after`, `term.error → failed`.
fn with_terminal(f: &mut Fixture, text: &str) -> WorkflowId {
    let NodeKind::Command(terminal) = command(text) else {
        unreachable!()
    };
    f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("term", NodeKind::Terminal(terminal)),
            node("after", NodeKind::stop()),
            node("failed", NodeKind::stop()),
        ],
        vec![
            edge("start", Port::Out, "term"),
            edge("term", Port::Out, "after"),
            edge("term", Port::Error, "failed"),
        ],
    ))
}

/// Interactive Terminal: the session starts through the runner's gates,
/// the run waits until it ends (its exit code decides) or the user
/// continues; consent, test mode and the command rules apply as for Run
/// Command.
#[test]
fn an_interactive_terminal_waits_for_its_session() {
    let started = || CommandOutcome::SessionStarted { session: 7 };
    for (answer, port_node, exit_code) in [
        (Answer::SessionEnded { exit_code: 0 }, "after", Some("0")),
        (Answer::SessionEnded { exit_code: 2 }, "failed", Some("2")),
        (Answer::Continue, "after", None),
    ] {
        let runner = Arc::new(ScriptedRunner::new(vec![started()]));
        let mut f = decision_fixture(&runner);
        let workflow = with_terminal(&mut f, "bonprix\nlogin\n--sso");
        let invocation = Invocation::default();
        let snapshot = paused(&step(&f, workflow, None, &[], &invocation));
        let InteractionKind::TerminalSession { session, program } =
            &snapshot.waiting[&n("term")].kind
        else {
            panic!("a terminal session")
        };
        assert_eq!((*session, program.as_str()), (7, "bonprix"));
        assert_eq!(runner.calls()[0].args, ["login", "--sso"]);
        let report = step(
            &f,
            workflow,
            Some(&snapshot),
            &[("term", answer.clone())],
            &invocation,
        );
        assert_eq!(report.status, RunStatus::Succeeded, "{answer:?}");
        assert_eq!(
            status(&report, port_node),
            NodeStatus::Succeeded,
            "{answer:?}"
        );
        assert_eq!(output(&report, "term", "exitCode"), exit_code);
        assert_eq!(
            output(&report, "term", "ended"),
            Some(if exit_code.is_some() { "true" } else { "false" })
        );
        assert_eq!(runner.calls().len(), 1, "never started again");
    }

    // Consent first, then the session.
    let runner = Arc::new(ScriptedRunner::new(vec![
        CommandOutcome::NeedsConsent {
            executable: "/opt/bonprix/bin/bonprix".into(),
            working_directory: None,
        },
        started(),
    ]));
    let mut f = decision_fixture(&runner);
    let workflow = with_terminal(&mut f, "bonprix\nlogin");
    let asked = paused(&step(&f, workflow, None, &[], &Invocation::default()));
    let report = step(
        &f,
        workflow,
        Some(&asked),
        &[("term", Answer::Consent { allow: true })],
        &Invocation::default(),
    );
    assert!(runner.calls()[1].consented);
    assert!(matches!(
        paused(&report).waiting[&n("term")].kind,
        InteractionKind::TerminalSession { .. }
    ));

    // A test run starts no session.
    let test = Invocation {
        test: Some(TestMode::default()),
        ..Invocation::default()
    };
    let report = step(&f, workflow, None, &[], &test);
    assert_eq!(report.node(&n("term")).unwrap().message, "skipped (test)");
    assert_eq!(runner.calls().len(), 2);
}

/// A runner without sessions, and the command rules of the node.
#[test]
fn an_interactive_terminal_follows_the_command_rules() {
    struct NoSessions;
    impl crate::graph::command::CommandRunner for NoSessions {
        fn run(
            &self,
            _request: &crate::graph::command::CommandRequest,
            _cancel: &CancellationToken,
        ) -> CommandOutcome {
            unreachable!("a terminal node never runs a command")
        }
    }
    let runner = Arc::new(ScriptedRunner::new(vec![]));
    let mut f = decision_fixture(&runner);
    f.engine = std::mem::take(&mut f.engine).with_commands(Arc::new(NoSessions));
    let workflow = with_terminal(&mut f, "bonprix\nlogin");
    let report = step(&f, workflow, None, &[], &Invocation::default());
    assert_eq!(
        output(&report, "term", "errorCode"),
        Some("terminal-unavailable")
    );

    // No interpolated argument to a shell, no secret, no timeout.
    for (text, code) in [
        (
            "bash\n{{ projects.current.jira_base_url }}",
            "command-shell-interpolation",
        ),
        ("bonprix\n{{ steps.list.output.stdout }}", "command-secret"),
    ] {
        let workflow = with_terminal(&mut f, text);
        let graph = f
            .profile
            .workflows
            .last_mut()
            .unwrap()
            .graph
            .as_mut()
            .unwrap();
        graph.nodes.push(node("list", command("bonprix\ntasks")));
        graph.edges[0] = edge("start", Port::Out, "list");
        graph.edges.push(edge("list", Port::Out, "term"));
        let codes: Vec<String> = f
            .issues(workflow)
            .into_iter()
            .filter_map(|i| i.code)
            .collect();
        assert!(codes.contains(&code.to_owned()), "{text}: {codes:?}");
    }
    let workflow = with_terminal(&mut f, "bonprix\nlogin");
    if let Some(NodeKind::Terminal(c)) = f
        .profile
        .workflows
        .last_mut()
        .and_then(|w| w.graph.as_mut())
        .and_then(|g| g.nodes.iter_mut().find(|n| n.id.as_str() == "term"))
        .map(|n| &mut n.kind)
    {
        c.timeout_seconds = Some(30);
    }
    assert!(
        f.issues(workflow)
            .iter()
            .any(|i| i.severity == IssueSeverity::Error && i.message.contains("terminal session")),
    );
    // Only graph format 2 has it.
    let node = NodeKind::Terminal(match command("bonprix") {
        NodeKind::Command(c) => c,
        _ => unreachable!(),
    });
    assert!(node.is_version_2() && node.may_pause());
    assert_eq!(node.name(), "terminal");
    let stored = serde_json::to_value(crate::graph::Node {
        id: n("term"),
        kind: node,
        label: String::new(),
        position: crate::graph::Position::default(),
    })
    .unwrap();
    assert_eq!(stored["type"], "terminal");
    assert_eq!(stored["command"]["template"], "bonprix");
}

/// A journal that cannot store (the database locked, the disk full).
struct BrokenJournal(std::sync::atomic::AtomicBool);

impl EffectJournal for BrokenJournal {
    fn checkpoint(&self, _execution: Option<crate::ExecutionId>, _snapshot: &RunSnapshot) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Decision 11, fail-closed: when the run's progress cannot be stored
/// before a node that acts, the node does not start; the run asks (retry,
/// cancel) and a retry runs it once the journal works again.
#[test]
fn an_acting_node_never_starts_without_its_checkpoint() {
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with("", 0)]));
    let journal = Arc::new(BrokenJournal(std::sync::atomic::AtomicBool::new(false)));
    let mut f = decision_fixture(&runner);
    f.engine = std::mem::take(&mut f.engine).with_effects(journal.clone());
    let workflow = with_side_effect(&mut f);
    let invocation = Invocation::default();
    let first = paused(&step(&f, workflow, None, &[], &invocation));
    let report = step(
        &f,
        workflow,
        Some(&first),
        &[("ready", Answer::Confirm)],
        &invocation,
    );
    let asked = paused(&report);
    let InteractionKind::Failure { code, .. } = &asked.waiting[&n("sync")].kind else {
        panic!("{asked:#?}")
    };
    assert_eq!(code, crate::graph::command::CHECKPOINT_FAILED);
    assert_eq!(runner.calls().len(), 0, "the command did not start");
    journal.0.store(true, std::sync::atomic::Ordering::SeqCst);
    let report = step(
        &f,
        workflow,
        Some(&asked),
        &[("sync", Answer::Retry)],
        &invocation,
    );
    assert_eq!(waiting(&paused(&report)), ["done"]);
    assert_eq!(runner.calls().len(), 1);
}

/// A working folder from a variable or an earlier node that is empty
/// (or only spaces) here never reaches the runner, which would take it
/// for an unset folder and run the command in the home folder: the node
/// fails before anything starts, for Run Command and Interactive Terminal
/// alike. A folder left empty as written, and one with a value, reach the
/// runner as before.
#[test]
fn a_working_folder_that_resolves_to_nothing_never_becomes_the_home_folder() {
    let with_folder = |kind: NodeKind, folder: Mapping| match kind {
        NodeKind::Command(mut c) => {
            c.working_directory = Some(folder);
            c
        }
        _ => unreachable!(),
    };
    for terminal in [false, true] {
        for (value, folder) in [
            ("", template("{{ shared.deploy.dir }}")),
            ("   ", template(" {{ shared.deploy.dir }} ")),
            (
                "",
                Mapping::Variable {
                    reference: crate::variables::VariableRef::parse("shared.deploy.dir").unwrap(),
                    default: None,
                },
            ),
        ] {
            let runner = Arc::new(ScriptedRunner::new(vec![finished_with("ok", 0)]));
            let mut f = decision_fixture(&runner);
            shared_variable(&mut f, "deploy.dir", value, false);
            let run = with_folder(command("bonprix\nclean"), folder.clone());
            let run = if terminal {
                NodeKind::Terminal(run)
            } else {
                NodeKind::Command(run)
            };
            let workflow = f.workflow(graph(
                vec![node("start", NodeKind::Trigger), node("run", run)],
                vec![edge("start", Port::Out, "run")],
            ));
            let report = step(&f, workflow, None, &[], &Invocation::default());
            assert_eq!(report.status, RunStatus::Failed, "{terminal} {folder:?}");
            let error = report.node(&n("run")).unwrap().error.clone().unwrap();
            assert_eq!(
                error.code, "command-invalid-folder",
                "{terminal} {folder:?}"
            );
            assert!(
                error.message.contains("shared.deploy.dir"),
                "{}",
                error.message
            );
            assert!(
                runner.calls().is_empty(),
                "{terminal} {folder:?}: nothing ran"
            );
        }
    }

    // A variable without a value, through an empty default.
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with("ok", 0)]));
    let mut f = decision_fixture(&runner);
    let run = with_folder(
        command("bonprix\nclean"),
        Mapping::Variable {
            reference: crate::variables::VariableRef::parse("shared.deploy.unset").unwrap(),
            default: Some(VariableValue::String(String::new())),
        },
    );
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("run", NodeKind::Command(run)),
        ],
        vec![edge("start", Port::Out, "run")],
    ));
    let report = step(&f, workflow, None, &[], &Invocation::default());
    let error = report.node(&n("run")).unwrap().error.clone().unwrap();
    assert_eq!(error.code, "command-invalid-folder", "{}", error.message);
    assert!(runner.calls().is_empty(), "nothing ran");

    // Written empty: unchanged, the runner's home folder. With a value:
    // that folder.
    for (value, folder, expected) in [
        ("", template(""), ""),
        (
            "/srv/shop",
            template("{{ shared.deploy.dir }}"),
            "/srv/shop",
        ),
    ] {
        let runner = Arc::new(ScriptedRunner::new(vec![finished_with("ok", 0)]));
        let mut f = decision_fixture(&runner);
        shared_variable(&mut f, "deploy.dir", value, false);
        let run = with_folder(command("bonprix\nclean"), folder);
        let workflow = f.workflow(graph(
            vec![
                node("start", NodeKind::Trigger),
                node("run", NodeKind::Command(run)),
            ],
            vec![edge("start", Port::Out, "run")],
        ));
        let report = step(&f, workflow, None, &[], &Invocation::default());
        assert_eq!(report.status, RunStatus::Succeeded, "{expected}");
        let calls = runner.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].working_directory.as_deref(), Some(expected));
    }
}

/// A paused run's snapshot — stored until the run ends, and copied by
/// encrypted migration backups — keeps private data (a command's
/// `stdout`) only while a node still to run reads it; its node reports
/// never keep it. The run continues as before (#692).
#[test]
#[allow(clippy::too_many_lines)] // Three scenarios on the same graph.
fn paused_runs_keep_only_the_private_data_a_later_node_reads() {
    const SECRET: &str = "SYNTH-SECRET-STDOUT";
    // `start → secret → ask (yes) → after`, `after` reading the stdout
    // or not.
    let workflow = |f: &mut Fixture, reads: bool| {
        let message = if reads {
            "{{ steps.secret.output.stdout }}"
        } else {
            "plain"
        };
        let probe = f.probe("after", &[]);
        f.workflow(graph(
            vec![
                node("start", NodeKind::Trigger),
                node("secret", command("bonprix\ntoken")),
                node("ask", question("Go on?", AnswerSpec::YesNo)),
                mapped(action("after", probe), "message", message),
            ],
            vec![
                edge("start", Port::Out, "secret"),
                edge("secret", Port::Out, "ask"),
                edge("ask", Port::True, "after"),
            ],
        ))
    };
    let json = |snapshot: &RunSnapshot| serde_json::to_string(snapshot).unwrap();

    // Nothing reads it after the pause: not stored at all; what is not
    // private stays.
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with(SECRET, 0)]));
    let mut f = decision_fixture(&runner);
    let unread = workflow(&mut f, false);
    let report = step(&f, unread, None, &[], &Invocation::default());
    // The run itself had it.
    assert_eq!(output(&report, "secret", "stdout"), Some(SECRET));
    let snapshot = paused(&report);
    assert!(!json(&snapshot).contains(SECRET), "{}", json(&snapshot));
    assert_eq!(
        snapshot.outputs[&n("secret")]
            .get("exitCode")
            .map(String::as_str),
        Some("0")
    );
    let report = step(
        &f,
        unread,
        Some(&snapshot),
        &[("ask", Answer::YesNo { value: true })],
        &Invocation::default(),
    );
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    assert_eq!(f.log.lock().unwrap().as_slice(), ["plain"]);

    // A later node reads it: kept in the outputs it reads from, never in
    // the reports, and that node still gets it.
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with(SECRET, 0)]));
    let mut f = decision_fixture(&runner);
    let read = workflow(&mut f, true);
    let snapshot = paused(&step(&f, read, None, &[], &Invocation::default()));
    assert_eq!(
        snapshot.outputs[&n("secret")]
            .get("stdout")
            .map(String::as_str),
        Some(SECRET)
    );
    for report in &snapshot.reports {
        assert!(!format!("{report:?}").contains(SECRET), "{report:?}");
    }
    let report = step(
        &f,
        read,
        Some(&snapshot),
        &[("ask", Answer::YesNo { value: true })],
        &Invocation::default(),
    );
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    assert_eq!(f.log.lock().unwrap().as_slice(), [SECRET]);

    // Once every node that reads it has run, the next pause forgets it;
    // the checkpoint taken before the reader ran keeps it, since going
    // back asks that node again.
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with(TASKS, 0)]));
    let mut f = decision_fixture(&runner);
    let meeting = after_meeting(&mut f);
    let snapshot = paused(&step(&f, meeting, None, &[], &Invocation::default()));
    assert_eq!(waiting(&snapshot), ["task"]);
    assert!(snapshot.outputs[&n("list_tasks")].contains_key("stdout"));
    let snapshot = paused(&step(
        &f,
        meeting,
        Some(&snapshot),
        &[("task", choose("BP-1256"))],
        &Invocation::default(),
    ));
    assert_eq!(waiting(&snapshot), ["minutes"]);
    assert!(!snapshot.outputs[&n("list_tasks")].contains_key("stdout"));
    assert!(snapshot.outputs[&n("list_tasks")].contains_key("exitCode"));
    let before_task = snapshot
        .checkpoints
        .iter()
        .find(|c| c.node == n("task"))
        .unwrap();
    assert!(before_task.outputs[&n("list_tasks")].contains_key("stdout"));
    let before_minutes = snapshot
        .checkpoints
        .iter()
        .find(|c| c.node == n("minutes"))
        .unwrap();
    assert!(!before_minutes.outputs[&n("list_tasks")].contains_key("stdout"));
    // It still finishes as before.
    let report = step(
        &f,
        meeting,
        Some(&snapshot),
        &[("minutes", Answer::Number { value: 30 })],
        &Invocation::default(),
    );
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    assert_eq!(
        output(&report, "url", "url"),
        Some("https://jira.example.test/browse/BP-1256")
    );
}

/// Every place a node holds a reference names it as a reader: templates,
/// whole-value references, conditions, sources of options, a saved
/// action's own parameters, the workflow's transition conditions (#692).
#[test]
#[allow(clippy::too_many_lines)] // One node per place.
fn readers_are_found_wherever_a_node_holds_a_reference() {
    let mut f = Fixture::new();
    let probe = f.probe("p", &[]);
    let saved = f.add(
        probe_type(),
        "saved",
        crate::ActionParameters::new().with(
            "message",
            ParameterValue::Template("x {{ steps.five.output.body }}".into()),
        ),
    );
    let g = graph(
        vec![
            node("start", NodeKind::Trigger),
            mapped(
                action("templated", probe),
                "message",
                "a {{steps.one.output.body}} b {{ steps.two.output.stdout }}",
            ),
            node(
                "branch",
                NodeKind::Condition {
                    predicate: Predicate::NotEmpty {
                        reference: Reference {
                            node: n("three"),
                            output: "value".into(),
                        },
                    },
                },
            ),
            node("choice", task_choice("steps.four.output.stdout")),
            action("saved", saved),
            node("move", NodeKind::Transition { to: "done".into() }),
        ],
        Vec::new(),
    );
    let mut workflow = Workflow::new("States");
    workflow.states = Some(StateMachine {
        initial: "open".into(),
        states: vec![
            BusinessState {
                key: "open".into(),
                label: "Open".into(),
                terminal: false,
            },
            BusinessState {
                key: "done".into(),
                label: "Done".into(),
                terminal: true,
            },
        ],
        transitions: vec![StateTransition {
            from: "open".into(),
            to: "done".into(),
            when: Some(Predicate::NotEmpty {
                reference: Reference {
                    node: n("six"),
                    output: "stdout".into(),
                },
            }),
            reopen: false,
        }],
        on_enter: BTreeMap::new(),
        on_exit: BTreeMap::new(),
    });
    let owner = workflow.id;
    f.profile.workflows.push(workflow);
    let readers = g.readers(&f.profile, owner);
    let of = |node: &str, output: &str| {
        readers
            .get(&Reference {
                node: n(node),
                output: output.into(),
            })
            .map(|nodes| nodes.iter().map(NodeId::as_str).collect::<Vec<_>>())
    };
    assert_eq!(of("one", "body"), Some(vec!["templated"]));
    assert_eq!(of("two", "stdout"), Some(vec!["templated"]));
    assert_eq!(of("three", "value"), Some(vec!["branch"]));
    assert_eq!(of("four", "stdout"), Some(vec!["choice"]));
    assert_eq!(of("five", "body"), Some(vec!["saved"]));
    assert_eq!(of("six", "stdout"), Some(vec!["move"]));
    assert_eq!(of("one", "stdout"), None);
}

/// A saved action's own parameters may read an earlier node's output
/// (`{{ steps.… }}` in the action, no mapping in the node): that node is
/// a reader too, so the private data it reads survives the pause and the
/// run continues with it (#692, review of #750).
#[test]
fn private_data_read_by_a_saved_action_s_own_parameters_is_kept() {
    const SECRET: &str = "SYNTH-SECRET-INSTANCE";
    let runner = Arc::new(ScriptedRunner::new(vec![finished_with(SECRET, 0)]));
    let mut f = decision_fixture(&runner);
    let after = f.add(
        probe_type(),
        "after",
        crate::ActionParameters::new().with(
            "message",
            ParameterValue::Template("{{ steps.secret.output.stdout }}".into()),
        ),
    );
    let workflow = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("secret", command("bonprix\ntoken")),
            node("ask", question("Go on?", AnswerSpec::YesNo)),
            action("after", after),
        ],
        vec![
            edge("start", Port::Out, "secret"),
            edge("secret", Port::Out, "ask"),
            edge("ask", Port::True, "after"),
        ],
    ));
    let snapshot = paused(&step(&f, workflow, None, &[], &Invocation::default()));
    assert_eq!(
        snapshot.outputs[&n("secret")]
            .get("stdout")
            .map(String::as_str),
        Some(SECRET)
    );
    let report = step(
        &f,
        workflow,
        Some(&snapshot),
        &[("ask", Answer::YesNo { value: true })],
        &Invocation::default(),
    );
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    assert_eq!(f.log.lock().unwrap().as_slice(), [SECRET]);
}
