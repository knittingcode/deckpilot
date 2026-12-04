//! A `terminal.run` in wait mode as an action node (Key Effects P1,
//! `docs/terminal.md` "Execution result"): the run pauses on the session
//! without blocking, every end of the session answers it, the result is
//! the node's outputs and its port, and a launch failure is never an exit
//! code. The handler here stands in for the terminal module: it never
//! starts a process.

use std::sync::Arc;

use super::*;
use crate::graph::command::ScriptedRunner;
use crate::resolution::Invocation;
use crate::terminal::{SessionExit, TerminalHandoff, TerminalResult, TerminalStatus, codes};

fn session_type() -> ActionTypeId {
    ActionTypeId::new("test.session").unwrap()
}

/// `test.session`: `mode` `wait` hands the run session `session` to wait
/// for, `launch` only starts it, `refused` does not start it. With
/// `cancel_run`, the run is cancelled while the action runs.
struct Session {
    definition: ActionType,
    cancel: Option<CancellationToken>,
}

impl ActionHandler for Session {
    fn definition(&self) -> &ActionType {
        &self.definition
    }

    fn execute(
        &self,
        parameters: &crate::ActionParameters,
        _context: &ExecutionContext<'_>,
    ) -> ActionResult {
        let session = u64::try_from(parameters.integer("session").unwrap_or(1)).unwrap();
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        let started = ActionResult::success(format!("runs in terminal session {session}"))
            .with_data("session", session.to_string())
            .with_data("status", "started")
            .with_data("startedAt", "1000");
        match parameters.text("mode").unwrap_or("launch") {
            "wait" => started.with_terminal(TerminalHandoff::Await {
                session,
                program: "fixture".into(),
                started_at: 1000,
            }),
            "refused" => ActionResult::error(codes::START_FAILED, "fixture: not found")
                .with_terminal(TerminalHandoff::LaunchFailed {
                    code: codes::START_FAILED.into(),
                }),
            _ => started,
        }
    }
}

struct Waits {
    f: Fixture,
    runner: Arc<ScriptedRunner>,
}

fn fixture(cancel: Option<CancellationToken>) -> Waits {
    let mut f = Fixture::new();
    let mut registry = ActionRegistry::default();
    registry
        .register(Box::new(Session {
            definition: ActionType {
                contexts: None,
                editor_navigation: None,
                title: None,
                id: session_type(),
                name: "Session".into(),
                description: String::new(),
                category: "Test".into(),
                parameters: vec![
                    parameter(
                        "mode",
                        ParameterKind::Text {
                            multiline: false,
                            max_length: None,
                        },
                    ),
                    parameter(
                        "session",
                        ParameterKind::Integer {
                            min: None,
                            max: None,
                        },
                    ),
                ],
                requires_project: false,
                deprecated: false,
                controls: None,
                node: crate::graph::NodeSpec {
                    outputs: crate::graph::command::session_result_outputs(),
                    effect: crate::graph::ActionEffect::Modifies,
                    ..crate::graph::NodeSpec::default()
                },
            },
            cancel,
        }))
        .unwrap();
    let runner = Arc::new(ScriptedRunner::new(Vec::new()));
    f.engine = Engine::new(registry).with_commands(runner.clone());
    Waits { f, runner }
}

impl Waits {
    fn session(&mut self, mode: &str, session: i64) -> crate::ActionInstanceId {
        self.f.add(
            session_type(),
            mode,
            crate::ActionParameters::new()
                .with("mode", ParameterValue::Text(mode.into()))
                .with("session", ParameterValue::Integer(session)),
        )
    }

    /// `start → run → after`, `run.error → failed` (when `error_port`).
    fn workflow(
        &mut self,
        action: crate::ActionInstanceId,
        policy: Option<ErrorPolicy>,
    ) -> WorkflowId {
        let mut run = super::action("run", action);
        let error_port = policy.is_none();
        if let Some(policy) = policy {
            run = with_policy(run, policy);
        }
        let mut nodes = vec![
            node("start", NodeKind::Trigger),
            run,
            node("after", NodeKind::stop()),
        ];
        let mut edges = vec![
            edge("start", Port::Out, "run"),
            edge("run", Port::Out, "after"),
        ];
        if error_port {
            nodes.push(node("failed", NodeKind::stop()));
            edges.push(edge("run", Port::Error, "failed"));
        }
        self.f.workflow(graph(nodes, edges))
    }

    fn step(
        &self,
        workflow: WorkflowId,
        snapshot: Option<&RunSnapshot>,
        answers: &[(&str, Answer)],
    ) -> GraphReport {
        let mut context = ActiveProjectContext::new(&self.f.profile);
        let machine = MachineConfig::new(Os::current());
        let cancel = CancellationToken::new();
        let invocation = Invocation::default();
        match snapshot {
            None => self.f.engine.execute_workflow_as(
                &self.f.profile,
                &machine,
                &mut context,
                workflow,
                &BTreeMap::new(),
                &invocation,
                &cancel,
                &|_| {},
            ),
            Some(snapshot) => self.f.engine.resume_workflow_as(
                &self.f.profile,
                &machine,
                &mut context,
                workflow,
                snapshot,
                &answers
                    .iter()
                    .map(|(node, answer)| (n(node), answer.clone()))
                    .collect(),
                &invocation,
                &cancel,
                &|_| {},
            ),
        }
        .unwrap()
    }
}

fn paused(report: &GraphReport) -> RunSnapshot {
    assert_eq!(report.status, RunStatus::Waiting, "{:#?}", report.nodes);
    let snapshot = report.suspended.as_ref().unwrap();
    serde_json::from_str(&serde_json::to_string(snapshot).unwrap()).unwrap()
}

fn output<'a>(report: &'a GraphReport, node: &str, key: &str) -> Option<&'a str> {
    report.node(&n(node))?.output.get(key).map(String::as_str)
}

fn ended(session: u64, code: Option<i64>, signal: Option<&str>, terminated: bool) -> Answer {
    Answer::SessionFinished {
        result: TerminalResult::ended(
            session,
            1000,
            &SessionExit {
                code,
                signal: signal.map(ToOwned::to_owned),
                terminated,
                ended_at: 1750,
            },
        ),
    }
}

/// Each end of the session the run waits for decides the node: exit 0
/// through `out`, everything else through `error` with its code; the exit
/// code only when the program exited by itself; times and duration from
/// the session.
#[test]
fn a_waited_session_s_end_decides_the_node() {
    for (answer, port, status, exit_code, error_code) in [
        (
            ended(5, Some(0), None, false),
            "after",
            "succeeded",
            Some("0"),
            None,
        ),
        (
            ended(5, Some(3), None, false),
            "failed",
            "failed",
            Some("3"),
            Some(codes::EXIT),
        ),
        (
            ended(5, None, Some("Terminated"), false),
            "failed",
            "signaled",
            None,
            Some(codes::SIGNAL),
        ),
        (
            ended(5, None, Some("Hangup"), true),
            "failed",
            "cancelled",
            None,
            Some(codes::CANCELLED),
        ),
        (
            Answer::SessionFinished {
                result: TerminalResult::lost(5),
            },
            "failed",
            "lost",
            None,
            Some(codes::LOST),
        ),
    ] {
        let mut w = fixture(None);
        let action = w.session("wait", 5);
        let workflow = w.workflow(action, None);
        let first = w.step(workflow, None, &[]);
        let snapshot = paused(&first);
        let InteractionKind::TerminalSession { session, program } =
            &snapshot.waiting[&n("run")].kind
        else {
            panic!("{snapshot:?}")
        };
        assert_eq!((*session, program.as_str()), (5, "fixture"));
        assert_eq!(status_of(&first, "after"), None, "nothing after it ran yet");

        let report = w.step(workflow, Some(&snapshot), &[("run", answer.clone())]);
        assert_eq!(report.status, RunStatus::Succeeded, "{answer:?}");
        assert_eq!(
            status_of(&report, port),
            Some(NodeStatus::Succeeded),
            "{answer:?}"
        );
        assert_eq!(output(&report, "run", "status"), Some(status), "{answer:?}");
        assert_eq!(output(&report, "run", "session"), Some("5"));
        assert_eq!(output(&report, "run", "exitCode"), exit_code, "{answer:?}");
        assert_eq!(
            output(&report, "run", "errorCode"),
            error_code,
            "{answer:?}"
        );
        assert_eq!(
            output(&report, "run", "ended"),
            None,
            "only Interactive Terminal's"
        );
        if status == "lost" {
            assert_eq!(output(&report, "run", "durationMs"), None);
        } else {
            assert_eq!(output(&report, "run", "startedAt"), Some("1000"));
            assert_eq!(output(&report, "run", "finishedAt"), Some("1750"));
            assert_eq!(output(&report, "run", "durationMs"), Some("750"));
        }
        // The node is the action's: the agent links the session to the run.
        assert_eq!(report.node(&n("run")).unwrap().action, Some(action));
        assert_eq!(w.runner.stopped(), Vec::<u64>::new());
    }
}

fn status_of(report: &GraphReport, node: &str) -> Option<NodeStatus> {
    report.node(&n(node)).map(|r| r.status)
}

/// Without an error port the node's error policy decides, as for any
/// failed action: `continue` goes on through `out` with the outputs set;
/// `stop` fails the run.
#[test]
fn without_an_error_port_the_error_policy_decides() {
    let mut w = fixture(None);
    let action = w.session("wait", 2);
    let continues = w.workflow(
        action,
        Some(ErrorPolicy {
            on_error: OnError::Continue,
            ..ErrorPolicy::default()
        }),
    );
    let snapshot = paused(&w.step(continues, None, &[]));
    let report = w.step(
        continues,
        Some(&snapshot),
        &[("run", ended(2, Some(3), None, false))],
    );
    assert_eq!(report.status, RunStatus::Succeeded);
    assert_eq!(status_of(&report, "after"), Some(NodeStatus::Succeeded));
    assert_eq!(output(&report, "run", "status"), Some("failed"));
    assert_eq!(output(&report, "run", "exitCode"), Some("3"));

    let stops = w.workflow(action, Some(ErrorPolicy::default()));
    let snapshot = paused(&w.step(stops, None, &[]));
    let report = w.step(
        stops,
        Some(&snapshot),
        &[("run", ended(2, Some(3), None, false))],
    );
    assert_eq!(report.status, RunStatus::Failed);
    assert_ne!(status_of(&report, "after"), Some(NodeStatus::Succeeded));
}

/// Only the session the node waits for answers it; the user may go on
/// while it runs (`continue`: status `started`).
#[test]
fn only_its_own_session_ends_the_wait() {
    let mut w = fixture(None);
    let action = w.session("wait", 7);
    let workflow = w.workflow(action, None);
    let snapshot = paused(&w.step(workflow, None, &[]));
    let other = w.step(
        workflow,
        Some(&snapshot),
        &[("run", ended(8, Some(0), None, false))],
    );
    assert_eq!(other.status, RunStatus::Waiting, "another session's end");
    let report = w.step(workflow, Some(&snapshot), &[("run", Answer::Continue)]);
    assert_eq!(report.status, RunStatus::Succeeded);
    assert_eq!(status_of(&report, "after"), Some(NodeStatus::Succeeded));
    assert_eq!(output(&report, "run", "status"), Some("started"));
    assert_eq!(output(&report, "run", "exitCode"), None);
    assert_eq!(
        output(&report, "run", "ended"),
        None,
        "only Interactive Terminal's"
    );
    assert_eq!(report.node(&n("run")).unwrap().action, Some(action));
}

/// Two waited sessions of one run (after a Parallel node) wait and end
/// independently, each with its own result.
#[test]
fn waited_sessions_of_one_run_are_independent() {
    let mut w = fixture(None);
    let a = w.session("wait", 1);
    let b = w.session("wait", 2);
    let continues = ErrorPolicy {
        on_error: OnError::Continue,
        ..ErrorPolicy::default()
    };
    let workflow = w.f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("fork", NodeKind::Parallel),
            with_policy(super::action("a", a), continues),
            with_policy(super::action("b", b), continues),
        ],
        vec![
            edge("start", Port::Out, "fork"),
            edge("fork", Port::Out, "a"),
            edge("fork", Port::Out, "b"),
        ],
    ));
    let snapshot = paused(&w.step(workflow, None, &[]));
    assert_eq!(snapshot.waiting.len(), 2);
    let report = w.step(
        workflow,
        Some(&snapshot),
        &[("b", ended(2, Some(4), None, false))],
    );
    let snapshot = paused(&report);
    assert_eq!(
        snapshot
            .waiting
            .keys()
            .map(NodeId::as_str)
            .collect::<Vec<_>>(),
        ["a"]
    );
    let report = w.step(
        workflow,
        Some(&snapshot),
        &[("a", ended(1, Some(0), None, false))],
    );
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    assert_eq!(output(&report, "a", "status"), Some("succeeded"));
    assert_eq!(output(&report, "b", "status"), Some("failed"));
    assert_eq!(output(&report, "b", "exitCode"), Some("4"));
    assert_eq!(status_of(&report, "a"), Some(NodeStatus::Succeeded));
    assert_eq!(status_of(&report, "b"), Some(NodeStatus::Failed));
}

/// A session that never started is `launchFailed` with its code, never an
/// exit code, and takes the error path; launch mode never pauses.
#[test]
fn a_launch_failure_is_not_an_exit_code_and_launch_never_waits() {
    let mut w = fixture(None);
    let refused = w.session("refused", 1);
    let workflow = w.workflow(refused, None);
    let report = w.step(workflow, None, &[]);
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    assert_eq!(status_of(&report, "failed"), Some(NodeStatus::Succeeded));
    assert_eq!(output(&report, "run", "status"), Some("launchFailed"));
    assert_eq!(
        output(&report, "run", "errorCode"),
        Some(codes::START_FAILED)
    );
    assert_eq!(output(&report, "run", "exitCode"), None);

    let launch = w.session("launch", 3);
    let workflow = w.workflow(launch, None);
    let report = w.step(workflow, None, &[]);
    assert_eq!(report.status, RunStatus::Succeeded);
    assert!(report.suspended.is_none());
    assert_eq!(status_of(&report, "after"), Some(NodeStatus::Succeeded));
    assert_eq!(output(&report, "run", "status"), Some("started"));
    assert_eq!(output(&report, "run", "session"), Some("3"));
}

/// A run cancelled while the session started never waits for it: the
/// session is stopped and the node is cancelled.
#[test]
fn a_run_cancelled_as_the_session_starts_stops_it() {
    let cancel = CancellationToken::new();
    let mut w = fixture(Some(cancel.clone()));
    let action = w.session("wait", 9);
    let workflow = w.workflow(action, None);
    let mut context = ActiveProjectContext::new(&w.f.profile);
    let report =
        w.f.engine
            .run_graph(
                &w.f.profile,
                &MachineConfig::new(Os::current()),
                &mut context,
                workflow,
                &cancel,
                &|_| {},
            )
            .unwrap();
    assert_eq!(report.status, RunStatus::Cancelled, "{:#?}", report.nodes);
    assert!(report.suspended.is_none());
    assert_eq!(status_of(&report, "run"), Some(NodeStatus::Cancelled));
    assert_eq!(output(&report, "run", "status"), Some("cancelled"));
    assert_eq!(w.runner.stopped(), [9]);
}

/// A workflow inside another cannot pause: the node fails with
/// `terminal-wait-unavailable` instead of waiting (the session runs on).
#[test]
fn a_nested_workflow_cannot_wait_for_a_session() {
    let mut w = fixture(None);
    let action = w.session("wait", 4);
    let inner = w.workflow(action, Some(ErrorPolicy::default()));
    let outer = w.f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node(
                "call",
                NodeKind::Call {
                    workflow: inner,
                    inputs: BTreeMap::new(),
                    policy: ErrorPolicy::default(),
                },
            ),
            node("failed", NodeKind::stop()),
        ],
        vec![
            edge("start", Port::Out, "call"),
            edge("call", Port::Error, "failed"),
        ],
    ));
    let report = w.f.run(outer);
    assert!(report.suspended.is_none(), "{:#?}", report.nodes);
    assert_eq!(status_of(&report, "failed"), Some(NodeStatus::Succeeded));
    let call = report.node(&n("call")).unwrap();
    let message = call
        .error
        .as_ref()
        .map(|e| e.message.clone())
        .unwrap_or_default();
    assert!(message.contains("cannot wait"), "{call:#?}");
}

/// The Interactive Terminal node gets the same result: a signal now takes
/// the error path (it used to wait for the user), its accepted exit codes
/// still decide, and an answer from an older agent still continues it. A
/// session the user stopped or closed still makes the run ask (D-L2).
#[test]
#[allow(clippy::too_many_lines)] // The results, then the ends that ask.
fn an_interactive_terminal_gets_the_session_result() {
    use crate::graph::command::{CommandNode, CommandOutcome};
    let accepting = |accept: Vec<i32>| {
        NodeKind::Terminal(CommandNode {
            command: Mapping::Template {
                template: "fixture".into(),
            },
            working_directory: None,
            timeout_seconds: None,
            max_output_kib: None,
            accept_exit_codes: accept,
            confirm: None,
            policy: ErrorPolicy::default(),
        })
    };
    for (accept, answer, port, status) in [
        (
            vec![],
            ended(7, None, Some("Killed"), false),
            "failed",
            Some("signaled"),
        ),
        (
            vec![3],
            ended(7, Some(3), None, false),
            "after",
            Some("succeeded"),
        ),
        (
            vec![],
            ended(7, Some(3), None, false),
            "failed",
            Some("failed"),
        ),
        (
            vec![],
            Answer::SessionEnded { exit_code: 0 },
            "after",
            Some("succeeded"),
        ),
    ] {
        let runner = Arc::new(ScriptedRunner::new(vec![CommandOutcome::SessionStarted {
            session: 7,
        }]));
        let mut f = Fixture::new();
        f.engine = Engine::new(ActionRegistry::default()).with_commands(runner.clone());
        let workflow = f.workflow(graph(
            vec![
                node("start", NodeKind::Trigger),
                node("term", accepting(accept.clone())),
                node("after", NodeKind::stop()),
                node("failed", NodeKind::stop()),
            ],
            vec![
                edge("start", Port::Out, "term"),
                edge("term", Port::Out, "after"),
                edge("term", Port::Error, "failed"),
            ],
        ));
        let w = Waits { f, runner };
        let snapshot = paused(&w.step(workflow, None, &[]));
        let report = w.step(workflow, Some(&snapshot), &[("term", answer.clone())]);
        assert_eq!(report.status, RunStatus::Succeeded, "{answer:?}");
        assert_eq!(
            status_of(&report, port),
            Some(NodeStatus::Succeeded),
            "{answer:?}"
        );
        assert_eq!(output(&report, "term", "status"), status, "{answer:?}");
        assert_eq!(output(&report, "term", "ended"), Some("true"));
        assert_eq!(output(&report, "term", "session"), Some("7"));
        if port == "after" {
            assert_eq!(output(&report, "term", "errorCode"), None, "{answer:?}");
        }
    }
    for answer in [
        ended(7, None, Some("Hangup"), true),
        Answer::SessionFinished {
            result: TerminalResult::lost(7),
        },
    ] {
        let runner = Arc::new(ScriptedRunner::new(vec![CommandOutcome::SessionStarted {
            session: 7,
        }]));
        let mut f = Fixture::new();
        f.engine = Engine::new(ActionRegistry::default()).with_commands(runner.clone());
        let workflow = f.workflow(graph(
            vec![
                node("start", NodeKind::Trigger),
                node("term", accepting(vec![])),
                node("after", NodeKind::stop()),
            ],
            vec![
                edge("start", Port::Out, "term"),
                edge("term", Port::Out, "after"),
            ],
        ));
        let w = Waits { f, runner };
        let snapshot = paused(&w.step(workflow, None, &[]));
        let asks = paused(&w.step(workflow, Some(&snapshot), &[("term", answer.clone())]));
        assert!(
            matches!(
                asks.waiting[&n("term")].kind,
                InteractionKind::Interrupted { .. }
            ),
            "{answer:?}: {asks:?}"
        );
    }
}

/// The answer's wire form: what an agent sends a waiting run.
#[test]
fn the_session_finished_answer_keeps_its_wire_form() {
    let answer = ended(3, Some(0), None, false);
    let json = serde_json::to_value(&answer).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"type": "sessionFinished", "result": {"session": 3,
            "status": "succeeded", "exitCode": 0, "startedAt": 1000, "finishedAt": 1750,
            "durationMs": 750}})
    );
    assert_eq!(serde_json::from_value::<Answer>(json).unwrap(), answer);
    // The answer an older agent sent still decodes.
    let old: Answer =
        serde_json::from_value(serde_json::json!({"type": "sessionEnded", "exitCode": 2})).unwrap();
    assert_eq!(old, Answer::SessionEnded { exit_code: 2 });
    let _ = TerminalStatus::Started;
}

/// The result is usable by an existing Condition on the error path: a
/// failed, signaled or stopped session's `status` and `exitCode` reach
/// the nodes after it, so `status = cancelled` tells a Stop from a
/// failure (the example graph of `docs/key-effects.md`).
#[test]
fn a_condition_on_the_error_path_reads_the_result() {
    use crate::graph::Predicate;
    use crate::graph::mapping::Reference;
    for (answer, branch) in [
        (ended(5, Some(3), None, false), "failure"),
        (ended(5, None, Some("Terminated"), false), "failure"),
        (ended(5, None, Some("Hangup"), true), "stopped"),
    ] {
        let mut w = fixture(None);
        let action = w.session("wait", 5);
        let workflow = w.f.workflow(graph(
            vec![
                node("start", NodeKind::Trigger),
                super::action("run", action),
                node("after", NodeKind::stop()),
                node(
                    "was_stopped",
                    NodeKind::Condition {
                        predicate: Predicate::Equals {
                            reference: Reference {
                                node: n("run"),
                                output: "status".into(),
                            },
                            value: "cancelled".into(),
                        },
                    },
                ),
                node("stopped", NodeKind::stop()),
                node("failure", NodeKind::stop()),
            ],
            vec![
                edge("start", Port::Out, "run"),
                edge("run", Port::Out, "after"),
                edge("run", Port::Error, "was_stopped"),
                edge("was_stopped", Port::True, "stopped"),
                edge("was_stopped", Port::False, "failure"),
            ],
        ));
        let first = w.step(workflow, None, &[]);
        let report = w.step(workflow, Some(&paused(&first)), &[("run", answer.clone())]);
        assert_eq!(
            status_of(&report, branch),
            Some(NodeStatus::Succeeded),
            "{answer:?}: {:#?}",
            report.nodes
        );
    }
}

/// `start → <tested> -error→ check (did <tested> succeed?) → yes | no`,
/// with `<tested>`'s `out` to `done`.
fn checks_success(tested: Node) -> WorkflowGraph {
    use crate::graph::Predicate;
    let id = tested.id.clone();
    graph(
        vec![
            node("start", NodeKind::Trigger),
            tested,
            node("done", NodeKind::stop()),
            node(
                "check",
                NodeKind::Condition {
                    predicate: Predicate::Succeeded { node: id.clone() },
                },
            ),
            node("yes", NodeKind::stop()),
            node("no", NodeKind::stop()),
        ],
        vec![
            edge("start", Port::Out, id.as_str()),
            edge(id.as_str(), Port::Out, "done"),
            edge(id.as_str(), Port::Error, "check"),
            edge("check", Port::True, "yes"),
            edge("check", Port::False, "no"),
        ],
    )
}

fn answered_by(report: &GraphReport) -> &'static str {
    match (status_of(report, "yes"), status_of(report, "no")) {
        (Some(NodeStatus::Succeeded), _) => "yes",
        (_, Some(NodeStatus::Succeeded)) => "no",
        _ => "neither",
    }
}

/// "Did it succeed?" is the node's result, never whether it has outputs: a
/// failed wait-mode `terminal.run` keeps `status`, `exitCode` and
/// `errorCode` for the error path, and still did not succeed.
#[test]
fn a_failed_waited_session_did_not_succeed() {
    for answer in [
        ended(5, Some(3), None, false),
        ended(5, None, Some("Terminated"), false),
        ended(5, None, Some("Hangup"), true),
    ] {
        let mut w = fixture(None);
        let action = w.session("wait", 5);
        let workflow = w.f.workflow(checks_success(super::action("run", action)));
        let first = w.step(workflow, None, &[]);
        let report = w.step(workflow, Some(&paused(&first)), &[("run", answer.clone())]);
        assert!(output(&report, "run", "errorCode").is_some(), "{answer:?}");
        assert_eq!(
            answered_by(&report),
            "no",
            "{answer:?}: {:#?}",
            report.nodes
        );
    }
}

/// A launch failure keeps `status` and `errorCode` too, and did not
/// succeed.
#[test]
fn a_launch_failure_did_not_succeed() {
    let mut w = fixture(None);
    let action = w.session("refused", 1);
    let workflow = w.f.workflow(checks_success(super::action("run", action)));
    let report = w.step(workflow, None, &[]);
    assert_eq!(output(&report, "run", "status"), Some("launchFailed"));
    assert_eq!(answered_by(&report), "no", "{:#?}", report.nodes);
}

/// A Run Command node that failed by its exit code keeps `exitCode` and
/// `errorCode` for the error path (as before) and did not succeed: it used
/// to count as succeeded because it had outputs.
#[test]
fn a_failed_command_did_not_succeed() {
    use crate::graph::command::{CommandNode, CommandOutcome};
    let runner = Arc::new(ScriptedRunner::new(vec![CommandOutcome::Finished {
        exit_code: 2,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        timed_out: false,
        duration_ms: 1,
    }]));
    let mut f = Fixture::new();
    f.engine = Engine::new(ActionRegistry::default()).with_commands(runner.clone());
    let workflow = f.workflow(checks_success(node(
        "cmd",
        NodeKind::Command(CommandNode {
            command: Mapping::Template {
                template: "fixture".into(),
            },
            working_directory: None,
            timeout_seconds: None,
            max_output_kib: None,
            accept_exit_codes: Vec::new(),
            confirm: None,
            policy: ErrorPolicy::default(),
        }),
    )));
    let w = Waits { f, runner };
    let report = w.step(workflow, None, &[]);
    assert_eq!(output(&report, "cmd", "exitCode"), Some("2"));
    assert_eq!(output(&report, "cmd", "errorCode"), Some(codes::EXIT));
    assert_eq!(answered_by(&report), "no", "{:#?}", report.nodes);
}

/// A declined confirmation gives `errorCode` `declined` on the error path
/// and the action did not succeed.
#[test]
fn a_declined_action_did_not_succeed() {
    let mut w = fixture(None);
    let action = w.session("launch", 1);
    let mut run = super::action("run", action);
    if let NodeKind::Action { confirm, .. } = &mut run.kind {
        *confirm = Some(crate::graph::ConfirmSpec {
            prompt: "Start it?".into(),
        });
    }
    let workflow = w.f.workflow(checks_success(run));
    let first = w.step(workflow, None, &[]);
    let report = w.step(
        workflow,
        Some(&paused(&first)),
        &[("run", Answer::YesNo { value: false })],
    );
    assert_eq!(output(&report, "run", "errorCode"), Some("declined"));
    assert_eq!(answered_by(&report), "no", "{:#?}", report.nodes);
}

/// A run that paused after the node and is resumed from its stored
/// snapshot still knows the node's result: from the reports the snapshot
/// keeps (also in snapshots stored before this was kept), never from its
/// outputs. A node that did succeed still is succeeded.
#[test]
fn a_resumed_run_still_knows_what_succeeded() {
    use crate::graph::Predicate;
    use crate::graph::interactive::{AnswerSpec, Question};
    for (answer, port, expected) in [
        (ended(5, Some(3), None, false), Port::Error, "no"),
        (ended(5, Some(0), None, false), Port::Out, "yes"),
    ] {
        let mut w = fixture(None);
        let action = w.session("wait", 5);
        let workflow = w.f.workflow(graph(
            vec![
                node("start", NodeKind::Trigger),
                super::action("run", action),
                node(
                    "ask",
                    NodeKind::Question(Question {
                        prompt: "Go on?".into(),
                        description: String::new(),
                        answer: AnswerSpec::YesNo,
                        required: true,
                        default: None,
                        visible_when: None,
                    }),
                ),
                node(
                    "check",
                    NodeKind::Condition {
                        predicate: Predicate::Succeeded { node: n("run") },
                    },
                ),
                node("yes", NodeKind::stop()),
                node("no", NodeKind::stop()),
            ],
            vec![
                edge("start", Port::Out, "run"),
                edge("run", port, "ask"),
                edge("ask", Port::True, "check"),
                edge("check", Port::True, "yes"),
                edge("check", Port::False, "no"),
            ],
        ));
        let first = paused(&w.step(workflow, None, &[]));
        // The session's end: the run goes on and pauses at the question.
        let asked = paused(&w.step(workflow, Some(&first), &[("run", answer.clone())]));
        assert!(asked.waiting.contains_key(&n("ask")), "{answer:?}");
        // Read back as stored, then answered: a new engine run.
        let report = w.step(
            workflow,
            Some(&asked),
            &[("ask", Answer::YesNo { value: true })],
        );
        assert_eq!(
            answered_by(&report),
            expected,
            "{answer:?}: {:#?}",
            report.nodes
        );
    }
}

/// A converted step workflow: "previous step failed" and "previous step
/// succeeded" follow the step's result after a step that failed with
/// outputs (a launch failure, continue on failure).
#[test]
fn previous_step_failed_follows_the_result() {
    let mut w = fixture(None);
    let refused = w.session("refused", 1);
    let on_success = w.session("launch", 2);
    let on_failure = w.session("launch", 3);
    let mut legacy = Workflow::new("Legacy");
    legacy.steps = vec![
        WorkflowStep::new(refused, OnFailure::Continue),
        WorkflowStep {
            condition: StepCondition::PreviousSucceeded,
            ..WorkflowStep::new(on_success, OnFailure::Stop)
        },
        WorkflowStep {
            condition: StepCondition::PreviousFailed,
            ..WorkflowStep::new(on_failure, OnFailure::Stop)
        },
    ];
    let conversion = from_steps(&legacy, &w.f.profile);
    let converted = w.f.workflow(conversion.graph);
    let report = w.f.run(converted);
    let ran: Vec<&str> = report
        .nodes
        .iter()
        .filter(|r| r.status == NodeStatus::Succeeded && r.action.is_some())
        .filter_map(|r| r.output.get("session").map(String::as_str))
        .collect();
    assert!(
        !ran.contains(&"2"),
        "the success step ran: {:#?}",
        report.nodes
    );
    assert!(
        ran.contains(&"3"),
        "the failure step did not run: {:#?}",
        report.nodes
    );
}
