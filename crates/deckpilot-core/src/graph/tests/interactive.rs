//! Interactive nodes: runs that pause at a Question, Checklist or Wait,
//! are stored as a snapshot and continue — in another process, after a
//! restart — when the answer arrives. The Daily Scrum example
//! (`docs/examples/daily-scrum.workflow.json`) is the reference scenario.

use super::*;
use crate::graph::interactive::{
    Checklist, ChecklistItem, Completion, MAX_WAIT_MINUTES, Question, SNAPSHOT_VERSION,
};

const DAILY_SCRUM: &str = include_str!("../../../../../docs/examples/daily-scrum.workflow.json");

/// The Daily Scrum example, added to the fixture's profile.
fn daily_scrum(f: &mut Fixture) -> WorkflowId {
    let workflow: Workflow = serde_json::from_str(DAILY_SCRUM).expect("the example parses");
    let id = workflow.id;
    f.profile.workflows.push(workflow);
    id
}

/// What the agent does between two parts of a run: the snapshot goes to
/// the database as JSON and comes back in a new process.
fn stored(report: &GraphReport) -> RunSnapshot {
    assert_eq!(report.status, RunStatus::Waiting);
    let snapshot = report
        .suspended
        .as_ref()
        .expect("a paused run has a snapshot");
    let json = serde_json::to_string(snapshot).unwrap();
    // The report itself never carries the snapshot.
    let json_report = serde_json::to_string(report).unwrap();
    assert!(!json_report.contains("suspended") && !json_report.contains("elapsedMs"));
    serde_json::from_str(&json).unwrap()
}

fn resume(
    f: &Fixture,
    workflow: WorkflowId,
    snapshot: &RunSnapshot,
    answers: &[(&str, Answer)],
) -> (GraphReport, ActiveProjectContext) {
    let answers: BTreeMap<NodeId, Answer> = answers
        .iter()
        .map(|(node, answer)| (n(node), answer.clone()))
        .collect();
    let mut context = snapshot_context(f);
    let report = f
        .engine
        .resume_workflow_as(
            &f.profile,
            &MachineConfig::new(Os::current()),
            &mut context,
            workflow,
            snapshot,
            &answers,
            &crate::resolution::Invocation::default(),
            &CancellationToken::new(),
            &|_| {},
        )
        .unwrap();
    (report, context)
}

fn snapshot_context(f: &Fixture) -> ActiveProjectContext {
    ActiveProjectContext::new(&f.profile)
}

fn waiting_at(snapshot: &RunSnapshot) -> Vec<String> {
    snapshot
        .waiting
        .keys()
        .map(|id| id.as_str().to_owned())
        .collect()
}

#[test]
fn the_daily_scrum_example_is_valid() {
    let mut f = Fixture::new();
    let id = daily_scrum(&mut f);
    let issues = f.issues(id);
    assert!(WorkflowGraph::is_runnable(&issues), "{issues:?}");
    assert!(
        issues.is_empty(),
        "answering No ends the workflow on purpose: {issues:?}"
    );
    // The stored form is the one the editor saves: it round-trips.
    let workflow = f.profile.workflow(id).unwrap();
    let again: Workflow = serde_json::from_str(&serde_json::to_string(workflow).unwrap()).unwrap();
    assert_eq!(&again, workflow);
}

#[test]
#[allow(clippy::too_many_lines)] // One scenario, step by step.
fn daily_scrum_yes_runs_through_question_choice_and_checklist_across_restarts() {
    let mut f = Fixture::new();
    let id = daily_scrum(&mut f);

    // First part: the run pauses at the first question.
    let report = f.run(id);
    assert_eq!(report.status, RunStatus::Waiting);
    let snapshot = stored(&report);
    assert_eq!(snapshot.version, SNAPSHOT_VERSION);
    assert_eq!(waiting_at(&snapshot), ["attended"]);
    let question = snapshot.interaction(&n("attended")).unwrap();
    assert!(matches!(
        &question.kind,
        InteractionKind::Question { prompt, answer: AnswerSpec::YesNo, .. }
            if prompt == "Did you attend the Scrum meeting?"
    ));
    // An answer of the wrong kind is refused before anything runs.
    assert!(
        question
            .accept(&Answer::Text {
                value: "yes".into()
            })
            .is_err()
    );

    // Yes: the project question, with the profile's projects as options.
    let (report, _) = resume(
        &f,
        id,
        &snapshot,
        &[("attended", Answer::YesNo { value: true })],
    );
    let snapshot = stored(&report);
    assert_eq!(waiting_at(&snapshot), ["project"]);
    let InteractionKind::Question {
        answer: AnswerSpec::Choice { options, .. },
        ..
    } = &snapshot.interaction(&n("project")).unwrap().kind
    else {
        panic!("a choice")
    };
    let keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
    assert_eq!(keys, ["SHOP", "CMS"]);
    let question = snapshot.interaction(&n("project")).unwrap();
    assert!(
        question
            .accept(&Answer::Choice {
                selected: vec!["project_a".into()]
            })
            .is_err(),
        "the fallback options are not offered while the profile has projects"
    );

    // The project: the checklist, its title filled with the answer.
    let (report, _) = resume(
        &f,
        id,
        &snapshot,
        &[(
            "project",
            Answer::Choice {
                selected: vec!["CMS".into()],
            },
        )],
    );
    let mut snapshot = stored(&report);
    assert_eq!(waiting_at(&snapshot), ["after_meeting"]);
    let checklist = snapshot.interaction_mut(&n("after_meeting")).unwrap();
    let InteractionKind::Checklist { title, items, .. } = &checklist.kind else {
        panic!("a checklist")
    };
    assert_eq!(title, "After the CMS Scrum");
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|i| i.required && !i.checked));

    // Two of three items ticked; the agent stores the progress and restarts.
    checklist.set_checked("report_jira", true).unwrap();
    checklist.set_checked("update_worklog", true).unwrap();
    assert!(checklist.set_checked("nope", true).is_err());
    assert_eq!(checklist.checklist_answer(), None, "not complete yet");
    let json = serde_json::to_string(&snapshot).unwrap();
    let mut snapshot: RunSnapshot = serde_json::from_str(&json).unwrap();
    let checklist = snapshot.interaction_mut(&n("after_meeting")).unwrap();
    let InteractionKind::Checklist { items, .. } = &checklist.kind else {
        panic!("a checklist")
    };
    assert_eq!(
        items.iter().filter(|i| i.checked).count(),
        2,
        "ticks survive the restart"
    );
    // Completing it early is refused.
    assert!(
        checklist
            .accept(&Answer::Checklist {
                checked: vec!["report_jira".into()]
            })
            .is_err()
    );
    checklist.set_checked("send_summary", true).unwrap();
    let answer = checklist.checklist_answer().expect("complete");
    assert!(checklist.auto_continues());

    let (report, _) = resume(&f, id, &snapshot, &[("after_meeting", answer)]);
    assert_eq!(report.status, RunStatus::Succeeded);
    assert!(report.suspended.is_none());
    for node in ["start", "attended", "project", "after_meeting", "done"] {
        assert_eq!(status(&report, node), NodeStatus::Succeeded, "{node}");
    }
    let checklist = report.node(&n("after_meeting")).unwrap();
    assert_eq!(
        checklist.output.get("checked").map(String::as_str),
        Some("3")
    );
    assert_eq!(
        checklist.output.get("send_summary").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        report
            .node(&n("project"))
            .unwrap()
            .output
            .get("answer")
            .map(String::as_str),
        Some("CMS")
    );
    // Every node is reported once, in the order resolved.
    assert_eq!(report.nodes.len(), 5);
}

#[test]
fn daily_scrum_no_ends_the_workflow() {
    let mut f = Fixture::new();
    let id = daily_scrum(&mut f);
    let snapshot = stored(&f.run(id));
    let (report, _) = resume(
        &f,
        id,
        &snapshot,
        &[("attended", Answer::YesNo { value: false })],
    );
    assert_eq!(report.status, RunStatus::Succeeded);
    assert_eq!(status(&report, "attended"), NodeStatus::Succeeded);
    for node in ["project", "after_meeting", "done"] {
        assert_eq!(status(&report, node), NodeStatus::Skipped, "{node}");
    }
}

#[test]
fn project_questions_fall_back_to_their_own_options_without_projects() {
    let mut f = Fixture::new();
    f.profile.projects.clear();
    let id = daily_scrum(&mut f);
    assert!(WorkflowGraph::is_runnable(&f.issues(id)));
    let snapshot = stored(&f.run(id));
    let (report, _) = resume(
        &f,
        id,
        &snapshot,
        &[("attended", Answer::YesNo { value: true })],
    );
    let snapshot = stored(&report);
    let question = snapshot.interaction(&n("project")).unwrap();
    let accepted = question
        .accept(&Answer::Choice {
            selected: vec!["project_b".into()],
        })
        .unwrap();
    assert_eq!(accepted.outputs["label"], "Project B");
}

#[test]
fn an_answer_that_does_not_fit_keeps_the_node_waiting() {
    let mut f = Fixture::new();
    let id = daily_scrum(&mut f);
    let snapshot = stored(&f.run(id));
    let (report, _) = resume(&f, id, &snapshot, &[("attended", Answer::Confirm)]);
    let again = stored(&report);
    assert_eq!(waiting_at(&again), ["attended"]);
    // A missing answer too.
    let (report, _) = resume(&f, id, &snapshot, &[]);
    assert_eq!(waiting_at(&stored(&report)), ["attended"]);
}

fn question(id: &str, prompt: &str, answer: AnswerSpec) -> Node {
    node(
        id,
        NodeKind::Question(Question {
            required: true,
            default: None,
            visible_when: None,
            prompt: prompt.into(),
            description: String::new(),
            answer,
        }),
    )
}

fn options(keys: &[&str]) -> Vec<ChoiceOption> {
    keys.iter()
        .map(|k| ChoiceOption {
            key: (*k).into(),
            label: k.to_uppercase(),
        })
        .collect()
}

#[test]
fn a_branching_choice_continues_through_the_chosen_options_port() {
    let mut f = Fixture::new();
    let a = f.probe("a", &[]);
    let b = f.probe("b", &[]);
    let id = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            question(
                "pick",
                "Which?",
                AnswerSpec::Choice {
                    options: options(&["first", "second"]),
                    from_projects: false,
                    multiple: false,
                    min: None,
                    max: None,
                    branch: true,
                },
            ),
            action("run_a", a),
            action("run_b", b),
        ],
        vec![
            edge("start", Port::Out, "pick"),
            edge("pick", Port::Option(0), "run_a"),
            edge("pick", Port::Option(1), "run_b"),
        ],
    ));
    assert!(f.issues(id).is_empty(), "{:?}", f.issues(id));
    let snapshot = stored(&f.run(id));
    let (report, _) = resume(
        &f,
        id,
        &snapshot,
        &[(
            "pick",
            Answer::Choice {
                selected: vec!["second".into()],
            },
        )],
    );
    assert_eq!(report.status, RunStatus::Succeeded);
    assert_eq!(status(&report, "run_a"), NodeStatus::Skipped);
    assert_eq!(status(&report, "run_b"), NodeStatus::Succeeded);
    assert_eq!(f.ran(), ["b"]);
    // Ports are stored as strings.
    let stored = serde_json::to_value(&f.profile.workflow(id).unwrap().graph).unwrap();
    assert_eq!(stored["edges"][1]["port"], "option0");
    assert_eq!(Port::parse("option16"), None);
    assert_eq!(Port::parse("option01"), None);
}

#[test]
fn answers_are_validated_by_kind() {
    let interaction = |answer: AnswerSpec| Interaction {
        node: n("q"),
        label: String::new(),
        kind: InteractionKind::Question {
            optional: false,
            default: None,
            prompt: "?".into(),
            description: String::new(),
            answer,
        },
    };
    let text = interaction(AnswerSpec::Text {
        pattern: None,
        min_length: 3,
        max_length: Some(5),
        multiline: false,
        sensitive: false,
    });
    assert!(
        text.accept(&Answer::Text {
            value: " ab ".into()
        })
        .is_err()
    );
    assert!(
        text.accept(&Answer::Text {
            value: "abcdef".into()
        })
        .is_err()
    );
    assert_eq!(
        text.accept(&Answer::Text {
            value: "abcd".into()
        })
        .unwrap()
        .outputs["answer"],
        "abcd"
    );
    let number = interaction(AnswerSpec::Number {
        step: None,
        min: Some(1),
        max: Some(8),
    });
    assert!(number.accept(&Answer::Number { value: 0 }).is_err());
    assert!(number.accept(&Answer::Number { value: 9 }).is_err());
    assert_eq!(
        number.accept(&Answer::Number { value: 8 }).unwrap().port,
        Port::Out
    );
    let many = interaction(AnswerSpec::Choice {
        options: options(&["a", "b", "c"]),
        from_projects: false,
        multiple: true,
        min: Some(2),
        max: Some(2),
        branch: false,
    });
    let choose = |keys: &[&str]| Answer::Choice {
        selected: keys.iter().map(|k| (*k).to_owned()).collect(),
    };
    assert!(many.accept(&choose(&["a"])).is_err());
    assert!(many.accept(&choose(&["a", "b", "c"])).is_err());
    assert!(many.accept(&choose(&["a", "a"])).is_err());
    assert!(many.accept(&choose(&["a", "x"])).is_err());
    let accepted = many.accept(&choose(&["c", "a"])).unwrap();
    assert_eq!(
        accepted.outputs["answer"], "a,c",
        "in the order of the options"
    );
    assert_eq!(accepted.outputs["b"], "false");
    assert_eq!(accepted.outputs["count"], "2");
    let confirm = interaction(AnswerSpec::Confirm);
    assert_eq!(
        confirm.accept(&Answer::Confirm).unwrap().outputs["answer"],
        "true"
    );
    assert!(confirm.accept(&Answer::Continue).is_err());
}

#[test]
fn conditional_items_and_dynamic_labels_are_decided_when_the_checklist_is_reached() {
    let mut f = Fixture::new();
    let id = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            question("remote", "Remote today?", AnswerSpec::YesNo),
            node("join", NodeKind::Join),
            node(
                "list",
                NodeKind::Checklist(Checklist {
                    items_from: None,
                    deadline_minutes: None,
                    title: String::new(),
                    items: vec![
                        ChecklistItem {
                            key: "vpn".into(),
                            label: "Connect the VPN".into(),
                            optional: false,
                            condition: Some(Predicate::Equals {
                                reference: Reference::parse("steps.remote.output.answer").unwrap(),
                                value: "true".into(),
                            }),
                        },
                        ChecklistItem {
                            key: "coffee".into(),
                            label: "Coffee (remote: {{ steps.remote.output.answer }})".into(),
                            optional: true,
                            condition: None,
                        },
                    ],
                    completion: Completion::AllRequired,
                    auto_continue: false,
                }),
            ),
        ],
        vec![
            edge("start", Port::Out, "remote"),
            edge("remote", Port::True, "join"),
            edge("remote", Port::False, "join"),
            edge("join", Port::Out, "list"),
        ],
    ));
    assert!(
        WorkflowGraph::is_runnable(&f.issues(id)),
        "{:?}",
        f.issues(id)
    );
    let first = stored(&f.run(id));

    let (report, _) = resume(
        &f,
        id,
        &first,
        &[("remote", Answer::YesNo { value: false })],
    );
    let snapshot = stored(&report);
    let list = snapshot.interaction(&n("list")).unwrap();
    let InteractionKind::Checklist { items, .. } = &list.kind else {
        panic!()
    };
    assert_eq!(items.len(), 1, "the VPN item is not shown");
    assert_eq!(items[0].label, "Coffee (remote: false)");
    assert!(!items[0].required);
    // Only optional items: complete with nothing ticked, but it waits for
    // the user to continue (no auto-continue).
    assert_eq!(
        list.checklist_answer(),
        Some(Answer::Checklist { checked: vec![] })
    );
    assert!(!list.auto_continues());

    let (report, _) = resume(&f, id, &first, &[("remote", Answer::YesNo { value: true })]);
    let snapshot = stored(&report);
    let InteractionKind::Checklist { items, .. } = &snapshot.interaction(&n("list")).unwrap().kind
    else {
        panic!()
    };
    assert_eq!(items.len(), 2);
    assert!(items[0].required);
}

#[test]
fn parallel_branches_run_while_another_branch_waits() {
    let mut f = Fixture::new();
    let a = f.probe("a", &[]);
    let after = f.probe("after", &[]);
    let id = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("split", NodeKind::Parallel),
            action("work", a),
            question("ok", "Go on?", AnswerSpec::Confirm),
            node("join", NodeKind::Join),
            action("finish", after),
        ],
        vec![
            edge("start", Port::Out, "split"),
            edge("split", Port::Out, "work"),
            edge("split", Port::Out, "ok"),
            edge("work", Port::Out, "join"),
            edge("ok", Port::Out, "join"),
            edge("join", Port::Out, "finish"),
        ],
    ));
    let snapshot = stored(&f.run(id));
    assert_eq!(f.ran(), ["a"], "the other branch ran; the Join waits");
    assert_eq!(waiting_at(&snapshot), ["ok"]);
    let (report, _) = resume(&f, id, &snapshot, &[("ok", Answer::Confirm)]);
    assert_eq!(report.status, RunStatus::Succeeded);
    assert_eq!(f.ran(), ["a", "after"], "nothing ran twice");
}

#[test]
fn a_failure_elsewhere_ends_the_run_instead_of_waiting() {
    let mut f = Fixture::new();
    let fail = f.probe("fail", &[]);
    let id = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("split", NodeKind::Parallel),
            action("broken", fail),
            question("ok", "Go on?", AnswerSpec::Confirm),
        ],
        vec![
            edge("start", Port::Out, "split"),
            edge("split", Port::Out, "broken"),
            edge("split", Port::Out, "ok"),
        ],
    ));
    let report = f.run(id);
    assert_eq!(report.status, RunStatus::Failed);
    assert!(report.suspended.is_none());
    assert_eq!(status(&report, "ok"), NodeStatus::Skipped);
}

#[test]
fn waits_pause_the_run_with_their_duration() {
    let mut f = Fixture::new();
    let id = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node("pause", NodeKind::Wait { minutes: Some(30) }),
            node("done", NodeKind::stop()),
        ],
        vec![
            edge("start", Port::Out, "pause"),
            edge("pause", Port::Out, "done"),
        ],
    ));
    let snapshot = stored(&f.run(id));
    assert!(matches!(
        snapshot.interaction(&n("pause")).unwrap().kind,
        InteractionKind::Wait {
            minutes: 30,
            due_at: None
        }
    ));
    let (report, _) = resume(&f, id, &snapshot, &[("pause", Answer::Continue)]);
    assert_eq!(report.status, RunStatus::Succeeded);
}

#[test]
#[allow(clippy::too_many_lines)] // One scenario, step by step.
fn validation_of_interactive_nodes() {
    let mut f = Fixture::new();
    let messages =
        |f: &Fixture, id| -> Vec<String> { f.issues(id).into_iter().map(|i| i.message).collect() };
    // Empty prompt, reserved and duplicate keys, branching with several
    // answers, a wait that is too long, a checklist without items.
    let id = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            question(
                "q",
                " ",
                AnswerSpec::Choice {
                    options: options(&["answer", "x", "x"]),
                    from_projects: false,
                    multiple: true,
                    min: Some(5),
                    max: None,
                    branch: true,
                },
            ),
            node(
                "list",
                NodeKind::Checklist(Checklist {
                    items_from: None,
                    deadline_minutes: None,
                    title: "{{ steps.nowhere.output.x }}".into(),
                    items: vec![],
                    completion: Completion::AtLeast { count: 2 },
                    auto_continue: true,
                }),
            ),
            node(
                "pause",
                NodeKind::Wait {
                    minutes: Some(MAX_WAIT_MINUTES + 1),
                },
            ),
        ],
        vec![
            edge("start", Port::Out, "q"),
            edge("q", Port::Out, "list"),
            edge("list", Port::Out, "pause"),
        ],
    ));
    let found = messages(&f, id);
    for expected in [
        "the question is empty",
        "`answer` is used by the node itself; choose another option key",
        "the option key `x` is used twice",
        "a question with several answers cannot branch per option",
        "more choices are required than there are options",
        "a checklist has 1 to 32 items",
        "the checklist needs between 1 and all of its items ticked",
        "a wait lasts from 1 minute to 7 days",
    ] {
        assert!(
            found.iter().any(|m| m == expected),
            "missing “{expected}” in {found:?}"
        );
    }
    assert!(
        found.iter().any(|m| m.contains("nowhere")),
        "invalid references in texts: {found:?}"
    );

    // A yes/no question whose answers lead nowhere, and a branching choice
    // with an option left open, are warnings (an open answer ends there).
    let id = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            question("yn", "Sure?", AnswerSpec::YesNo),
        ],
        vec![edge("start", Port::Out, "yn")],
    ));
    let issues = f.issues(id);
    assert!(WorkflowGraph::is_runnable(&issues));
    assert!(issues.iter().any(|i| i.message.contains("neither answer")));

    // A workflow that asks cannot run as a sub-workflow or in a loop.
    let asking = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            question("ok", "Fine?", AnswerSpec::Confirm),
        ],
        vec![edge("start", Port::Out, "ok")],
    ));
    let caller = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node(
                "repeat",
                NodeKind::Loop {
                    workflow: asking,
                    times: 2,
                },
            ),
        ],
        vec![edge("start", Port::Out, "repeat")],
    ));
    assert!(
        messages(&f, caller)
            .iter()
            .any(|m| m.contains("cannot run inside another workflow"))
    );

    // References to a question's outputs are checked like any other.
    let id = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            question("yn", "Sure?", AnswerSpec::YesNo),
            node(
                "check",
                NodeKind::Condition {
                    predicate: Predicate::Equals {
                        reference: Reference::parse("steps.yn.output.missing").unwrap(),
                        value: "x".into(),
                    },
                },
            ),
        ],
        vec![
            edge("start", Port::Out, "yn"),
            edge("yn", Port::True, "check"),
        ],
    ));
    assert!(
        messages(&f, id)
            .iter()
            .any(|m| m.contains("provides no output `missing`"))
    );
}
