//! Interactive Decision Workflows, the model (graph format 2): the node
//! contracts as stored, the format version rule, validation codes, the
//! Dynamic Choice parser, the URL builder and business states. Fixture
//! data only; the base URL is `https://jira.example.test`.

use super::*;
use crate::graph::decision::{
    ChoiceError, ChoiceFormat, ChoiceMap, ChoiceSource, Delimiter, DynamicChoice, DynamicSource,
    read_options,
};
use crate::graph::interactive::{AnswerSpec, DateTimeMode, Interaction, InteractionKind};
use crate::graph::states::{BusinessState, StateMachine, StateTransition};

const DAILY_SCRUM: &str = include_str!("../../../../../docs/examples/daily-scrum.workflow.json");

/// The task list the owner's `bonprix tasks list` prints (fixture).
pub(super) const TASKS: &str = r#"{"tasks":[{"key":"BP-1255","summary":"Fix login"},{"key":"BP-1256","summary":"Export report"},{"key":"BP-1257","summary":"Update docs"}]}"#;

pub(super) fn tasks_source(reference: &str) -> DynamicSource {
    DynamicSource {
        source: ChoiceSource::Output {
            reference: Reference::parse(reference).unwrap(),
        },
        format: ChoiceFormat::Json {
            items: "/tasks".into(),
        },
        map: ChoiceMap {
            value: "/key".into(),
            label: "/summary".into(),
            description: None,
            group: None,
            metadata: BTreeMap::new(),
        },
    }
}

fn issue_codes(issues: &[GraphIssue]) -> Vec<String> {
    issues.iter().filter_map(|i| i.code.clone()).collect()
}

#[test]
fn v1_graph_saved_stays_v1() {
    let workflow: Workflow = serde_json::from_str(DAILY_SCRUM).unwrap();
    let mut graph = workflow.graph.clone().unwrap();
    assert_eq!(graph.version, GRAPH_VERSION_1);
    assert_eq!(graph.required_version(), GRAPH_VERSION_1);
    graph.normalize_version();
    assert_eq!(graph.version, GRAPH_VERSION_1);
    // Stored again, no new field appears, and it reads back the same.
    let stored = serde_json::to_string(&workflow).unwrap();
    for field in [
        "\"enabled\"",
        "\"icon\"",
        "\"states\"",
        "\"required\"",
        "\"confirm\"",
        "\"outcome\"",
    ] {
        assert!(!stored.contains(field), "{field}");
    }
    assert_eq!(serde_json::from_str::<Workflow>(&stored).unwrap(), workflow);
    // A Stop, a Wait with minutes and an Action without new fields are
    // version 1, as JSON too.
    let stop = serde_json::to_value(NodeKind::stop()).unwrap();
    assert_eq!(stop, serde_json::json!({"type": "stop"}));
    let wait: NodeKind =
        serde_json::from_value(serde_json::json!({"type": "wait", "minutes": 5})).unwrap();
    assert!(!wait.is_version_2());
}

#[test]
fn version_2_constructs_need_format_2() {
    let mut f = Fixture::new();
    let choice = NodeKind::DynamicChoice(DynamicChoice {
        prompt: "Which task?".into(),
        description: String::new(),
        options: tasks_source("steps.start.output.tasks"),
        multiple: false,
        min: None,
        max: None,
        shows_sensitive_source: false,
    });
    for kind in [
        choice.clone(),
        NodeKind::Wait { minutes: None },
        NodeKind::Stop {
            outcome: StopOutcome::Failed,
            message: "no".into(),
        },
        NodeKind::Transition { to: "done".into() },
        NodeKind::Condition {
            predicate: Predicate::Not {
                of: Box::new(Predicate::Succeeded { node: n("start") }),
            },
        },
    ] {
        assert!(kind.is_version_2(), "{}", kind.name());
    }
    let mut stored = graph(
        vec![node("start", NodeKind::Trigger), node("task", choice)],
        vec![edge("start", Port::Out, "task")],
    );
    assert_eq!(stored.required_version(), GRAPH_VERSION);
    stored.version = GRAPH_VERSION_1;
    let id = f.workflow(stored);
    assert!(issue_codes(&f.issues(id)).contains(&"graph-version-unsupported".to_owned()));
    // A newer format than this build knows is refused as a whole.
    let mut newer = graph(vec![node("start", NodeKind::Trigger)], vec![]);
    newer.version = GRAPH_VERSION + 1;
    let id = f.workflow(newer);
    let issues = f.issues(id);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].code.as_deref(), Some("graph-version-unsupported"));
    // Ports of version 2 make a graph version 2 too.
    assert!(Port::Empty.is_version_2() && Port::parse("skipped") == Some(Port::Skipped));
}

#[test]
fn decision_nodes_round_trip_as_stored() {
    let json = serde_json::json!({
        "version": 2,
        "nodes": [
            {"id": "start", "type": "trigger"},
            {"id": "list_tasks", "type": "command",
             "command": {"type": "template", "template": "bonprix\ntasks\nlist"},
             "timeoutSeconds": 30},
            {"id": "task", "type": "dynamicChoice", "prompt": "Which task?",
             "source": {"type": "output", "reference": {"node": "list_tasks", "output": "stdout"}},
             "format": {"type": "json", "items": "/tasks"},
             "map": {"value": "/key", "label": "/summary"},
             "showsSensitiveSource": true},
            {"id": "minutes", "type": "question", "prompt": "Minutes?",
             "answer": {"type": "number", "min": 0, "step": 5}, "required": false},
            {"id": "when", "type": "question", "prompt": "When?",
             "answer": {"type": "dateTime", "mode": "date"},
             "visibleWhen": {"type": "compare",
                "left": {"reference": "steps.minutes.output.answer"}, "op": "gt",
                "right": {"value": "0"}}},
            {"id": "url", "type": "buildUrl",
             "base": {"type": "template", "template": "{{ projects.current.jira_base_url }}"},
             "path": [{"type": "template", "template": "browse"},
                      {"type": "output", "reference": {"node": "task", "output": "value"}}]},
            {"id": "event", "type": "waitEvent", "source": "calls.meetingEnded",
             "match": {"meeting": "daily"}, "timeoutMinutes": 60},
            {"id": "progress", "type": "transition", "to": "in_progress"},
            {"id": "end", "type": "stop", "outcome": "failed", "message": "gave up"}
        ],
        "edges": [
            {"from": "start", "to": "list_tasks"},
            {"from": "list_tasks", "to": "task"},
            {"from": "task", "to": "minutes"},
            {"from": "minutes", "to": "when"},
            {"from": "when", "to": "url"},
            {"from": "url", "to": "event"},
            {"from": "event", "port": "timeout", "to": "end"},
            {"from": "event", "to": "progress"}
        ]
    });
    let graph: WorkflowGraph = serde_json::from_value(json).unwrap();
    let again: WorkflowGraph =
        serde_json::from_value(serde_json::to_value(&graph).unwrap()).unwrap();
    assert_eq!(again, graph);
    assert_eq!(graph.required_version(), GRAPH_VERSION);
    let NodeKind::Command(command) = &graph.node(&n("list_tasks")).unwrap().kind else {
        panic!("a command")
    };
    assert_eq!(command.timeout_seconds(), 30);
    assert!(command.accepts(0) && !command.accepts(1));
    assert!(graph.node(&n("task")).unwrap().kind.is_interactive());
    assert!(graph.node(&n("list_tasks")).unwrap().kind.may_pause());
}

/// Scenario F: every way the options can be wrong has a stable code, and
/// nothing partial is offered.
#[test]
fn choice_errors_have_codes() {
    let source = tasks_source("steps.list.output.stdout");
    let code = |text: &str| read_options(&source, text).unwrap_err().code();
    assert_eq!(code("{not json"), "choice-invalid-json");
    assert_eq!(code(r#"{"tasks": {"key": "BP-1"}}"#), "choice-not-array");
    assert_eq!(code(r#"{"other": []}"#), "choice-not-array");
    assert_eq!(code(r#"{"tasks": []}"#), "choice-empty");
    assert_eq!(
        code(r#"{"tasks": [{"key": "BP-1", "summary": "a"}, {"key": "BP-2"}]}"#),
        "choice-missing-field"
    );
    assert_eq!(
        code(r#"{"tasks": [{"key": "BP-1", "summary": "a"}, {"key": "BP-1", "summary": "b"}]}"#),
        "choice-duplicate-value"
    );
    let big = format!(r#"{{"tasks": [], "pad": "{}"}}"#, "x".repeat(300 * 1024));
    assert_eq!(code(&big), "choice-source-too-large");
    let many: Vec<String> = (0..=crate::graph::decision::MAX_DYNAMIC_OPTIONS)
        .map(|i| format!(r#"{{"key": "BP-{i}", "summary": "t"}}"#))
        .collect();
    assert_eq!(
        code(&format!(r#"{{"tasks": [{}]}}"#, many.join(","))),
        "choice-too-many"
    );
    // A missing field reports which, never the data.
    let error = read_options(&source, r#"{"tasks": [{"summary": "secret-ish"}]}"#).unwrap_err();
    assert_eq!(
        error,
        ChoiceError::MissingField {
            index: 0,
            field: "value".into()
        }
    );
    assert!(!error.to_string().contains("secret-ish"));
    let options = read_options(&source, TASKS).unwrap();
    let values: Vec<&str> = options.iter().map(|o| o.value.as_str()).collect();
    assert_eq!(values, ["BP-1255", "BP-1256", "BP-1257"]);
    assert_eq!(options[1].label, "Export report");
}

/// Scenario F: a value with a line break (it would become several items
/// of a command line) is refused; labels are plain one-line text.
#[test]
fn dynamic_choice_rejects_newline_value() {
    let source = tasks_source("steps.list.output.stdout");
    let error = read_options(
        &source,
        r#"{"tasks": [{"key": "BP-1\n--evil", "summary": "a"}]}"#,
    )
    .unwrap_err();
    assert_eq!(error.code(), "choice-invalid-value");
    let options = read_options(
        &source,
        r#"{"tasks": [{"key": 1255, "summary": "<b>bold</b>\nsecond line"}]}"#,
    )
    .unwrap();
    assert_eq!(options[0].value, "1255");
    // Plain text: markup stays text for the UI to show as such.
    assert_eq!(options[0].label, "<b>bold</b> second line");
}

#[test]
fn the_lines_format_reads_columns_without_patterns() {
    let source = |delimiter| DynamicSource {
        source: ChoiceSource::Output {
            reference: Reference::parse("steps.list.output.stdout").unwrap(),
        },
        format: ChoiceFormat::Lines {
            skip_lines: 1,
            delimiter,
            columns: vec!["key".into(), "status".into(), "summary".into()],
        },
        map: ChoiceMap {
            value: "/key".into(),
            label: "/summary".into(),
            description: Some("/status".into()),
            group: None,
            metadata: BTreeMap::new(),
        },
    };
    let text =
        "KEY  STATUS  SUMMARY\nBP-1255  open  Fix login page\n\nBP-1256  done  Export report\n";
    let options = read_options(&source(Delimiter::Whitespace), text).unwrap();
    assert_eq!(options.len(), 2);
    assert_eq!(
        options[0].label, "Fix login page",
        "the last column takes the rest"
    );
    assert_eq!(options[1].description, "done");
    let piped = "key|status|summary\nBP-1|open|A | B\n";
    let options = read_options(&source(Delimiter::Pipe), piped).unwrap();
    assert_eq!(options[0].label, "A | B");
    assert_eq!(
        read_options(&source(Delimiter::Tab), "header\n")
            .unwrap_err()
            .code(),
        "choice-empty"
    );
    assert_eq!(
        crate::graph::decision::configuration_problems(&source(Delimiter::Comma)),
        Vec::<String>::new()
    );
    let mut wrong = source(Delimiter::Comma);
    wrong.map.label = "/nope".into();
    assert_eq!(
        crate::graph::decision::configuration_problems(&wrong).len(),
        1
    );
}

/// Scenario F: data never changes where a URL goes.
#[test]
fn build_url_encodes_and_keeps_origin() {
    use crate::graph::url::{UrlError, build};
    let base = "https://jira.example.test";
    let path = |segments: &[&str]| {
        build(
            base,
            false,
            &segments.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
            &[],
            None,
        )
    };
    assert_eq!(
        path(&["browse", "BP-1256"]).unwrap(),
        "https://jira.example.test/browse/BP-1256"
    );
    for (value, expected) in [
        ("../admin", "https://jira.example.test/browse/..%2Fadmin"),
        (
            "@evil.example",
            "https://jira.example.test/browse/@evil.example",
        ),
        ("a%2Fb", "https://jira.example.test/browse/a%252Fb"),
        (
            "x#frag?q=1",
            "https://jira.example.test/browse/x%23frag%3Fq=1",
        ),
        (
            "żółw",
            "https://jira.example.test/browse/%C5%BC%C3%B3%C5%82w",
        ),
    ] {
        assert_eq!(path(&["browse", value]).unwrap(), expected, "{value}");
    }
    let with_query = build(
        "https://jira.example.test/issues/",
        false,
        &[],
        &[("jql".into(), "key = BP-1 & x=#".into())],
        Some("comments"),
    )
    .unwrap();
    assert_eq!(
        with_query,
        "https://jira.example.test/issues/?jql=key+%3D+BP-1+%26+x%3D%23#comments"
    );
    for (bad, error) in [
        ("javascript:alert(1)", UrlError::SchemeNotAllowed),
        ("file:///etc/passwd", UrlError::SchemeNotAllowed),
        ("http://jira.example.test", UrlError::SchemeNotAllowed),
        ("https://user:pw@jira.example.test", UrlError::Credentials),
        ("jira.example.test/browse", UrlError::InvalidBase),
        ("", UrlError::InvalidBase),
    ] {
        assert_eq!(build(bad, false, &[], &[], None), Err(error), "{bad}");
    }
    assert!(build("http://localhost:8080", true, &[], &[], None).is_ok());
    // `.` and `..` would move up a level, encoded or not.
    for dots in [".", ".."] {
        assert_eq!(path(&["browse", dots]), Err(UrlError::DotSegment));
    }
    assert_eq!(
        path(&["%2e%2e"]).unwrap(),
        "https://jira.example.test/%252e%252e"
    );
    let long = "x".repeat(crate::graph::url::MAX_URL_CHARS);
    assert_eq!(path(&[&long]), Err(UrlError::TooLong));
}

#[test]
fn states_are_declared_and_transitions_checked() {
    let state = |key: &str, terminal| BusinessState {
        key: key.into(),
        label: key.to_uppercase(),
        terminal,
    };
    let go = |from: &str, to: &str, reopen| StateTransition {
        from: from.into(),
        to: to.into(),
        when: None,
        reopen,
    };
    let machine = StateMachine {
        initial: "open".into(),
        states: vec![
            state("open", false),
            state("in_progress", false),
            state("done", true),
        ],
        transitions: vec![
            go("open", "in_progress", false),
            go("in_progress", "done", false),
            go("done", "in_progress", true),
        ],
        on_enter: BTreeMap::new(),
        on_exit: BTreeMap::new(),
    };
    assert!(machine.problems().is_empty(), "{:?}", machine.problems());
    assert_eq!(machine.unreachable(), Vec::<&str>::new());
    let mut broken = machine.clone();
    broken.transitions.push(go("done", "open", false));
    broken.transitions.push(go("open", "ghost", false));
    broken.initial = "nowhere".into();
    let codes: Vec<&str> = broken.problems().into_iter().map(|(c, _)| c).collect();
    assert!(codes.contains(&"transition-invalid"), "{codes:?}");
    assert!(codes.contains(&"state-unknown"), "{codes:?}");

    // A Transition node in a workflow with states.
    let mut f = Fixture::new();
    let id = f.workflow(graph(
        vec![
            node("start", NodeKind::Trigger),
            node(
                "work",
                NodeKind::Transition {
                    to: "in_progress".into(),
                },
            ),
            node("bad", NodeKind::Transition { to: "ghost".into() }),
        ],
        vec![
            edge("start", Port::Out, "work"),
            edge("work", Port::Out, "bad"),
        ],
    ));
    f.profile.workflows.last_mut().unwrap().states = Some(machine);
    let codes = issue_codes(&f.issues(id));
    assert!(codes.contains(&"state-unknown".to_owned()), "{codes:?}");
    assert!(
        codes.contains(&"branch-unconnected".to_owned()),
        "{codes:?}"
    );
}

/// Scenario F (graph part): what the editor can refuse before a run.
#[test]
fn validation_refuses_unsafe_decision_graphs() {
    let mut f = Fixture::new();
    let command = |template: &str| {
        NodeKind::Command(crate::graph::command::CommandNode {
            command: Mapping::Template {
                template: template.into(),
            },
            working_directory: None,
            timeout_seconds: None,
            max_output_kib: None,
            accept_exit_codes: Vec::new(),
            confirm: None,
            policy: ErrorPolicy::default(),
        })
    };
    let choice = NodeKind::DynamicChoice(DynamicChoice {
        prompt: "Which task?".into(),
        description: String::new(),
        options: tasks_source("steps.list.output.stdout"),
        multiple: false,
        min: None,
        max: None,
        shows_sensitive_source: false,
    });
    let codes_of = |f: &mut Fixture, kinds: Vec<(&str, NodeKind)>| {
        let mut nodes = vec![node("start", NodeKind::Trigger)];
        let mut edges = Vec::new();
        let mut previous = "start".to_owned();
        for (id, kind) in kinds {
            nodes.push(node(id, kind));
            edges.push(edge(&previous, Port::Out, id));
            previous = id.to_owned();
        }
        let workflow = f.workflow(graph(nodes, edges));
        issue_codes(&f.issues(workflow))
    };
    // Options from a command's output (sensitive) need the explicit flag.
    let codes = codes_of(
        &mut f,
        vec![("list", command("bonprix\ntasks\nlist")), ("task", choice)],
    );
    assert!(
        codes.contains(&"choice-sensitive-source".to_owned()),
        "{codes:?}"
    );
    assert!(
        codes.contains(&"branch-unconnected".to_owned()),
        "{codes:?}"
    );
    // A shell typed into the command never takes interpolated arguments.
    let codes = codes_of(
        &mut f,
        vec![("run", command("/bin/sh\n-c\n{{ steps.start.output.cmd }}"))],
    );
    assert!(
        codes.contains(&"command-shell-interpolation".to_owned()),
        "{codes:?}"
    );
    let codes = codes_of(&mut f, vec![("run", command("sudo\nrm"))]);
    assert!(
        codes.contains(&"command-denied-class".to_owned()),
        "{codes:?}"
    );
    // A typed base must be an https URL.
    let url = NodeKind::BuildUrl(crate::graph::url::BuildUrl {
        base: Mapping::Template {
            template: "ftp://jira.example.test".into(),
        },
        path: Vec::new(),
        query: Vec::new(),
        fragment: None,
        allow_http: false,
    });
    let codes = codes_of(&mut f, vec![("url", url)]);
    assert!(codes.contains(&"url-base-invalid".to_owned()), "{codes:?}");
    // A numeric comparison with a literal that is not a number.
    let compare = NodeKind::Condition {
        predicate: Predicate::Compare {
            left: Operand::Value { value: "3".into() },
            op: CompareOp::Gt,
            right: Operand::Value {
                value: "many".into(),
            },
        },
    };
    let codes = codes_of(&mut f, vec![("check", compare)]);
    assert!(codes.contains(&"condition-invalid".to_owned()), "{codes:?}");
    // A transition without declared states.
    let codes = codes_of(
        &mut f,
        vec![("go", NodeKind::Transition { to: "x".into() })],
    );
    assert!(codes.contains(&"state-unknown".to_owned()), "{codes:?}");
}

#[test]
fn question_extensions_check_answers() {
    let question = |answer, optional| Interaction {
        node: n("q"),
        label: String::new(),
        kind: InteractionKind::Question {
            prompt: "?".into(),
            description: String::new(),
            answer,
            optional,
            default: None,
        },
    };
    let date = question(
        AnswerSpec::DateTime {
            mode: DateTimeMode::Date,
            min: Some("2026-01-01".into()),
            max: None,
        },
        false,
    );
    let answer = |value: &str| Answer::DateTime {
        value: value.into(),
    };
    assert_eq!(
        date.accept(&answer("2026-12-01")).unwrap().outputs["answer"],
        "2026-12-01"
    );
    for bad in [
        "2026-02-30",
        "2026-13-01",
        "26-12-01",
        "2025-12-31",
        "2026-12-01T10:00",
    ] {
        assert!(date.accept(&answer(bad)).is_err(), "{bad}");
    }
    assert!(date.accept(&Answer::Skip).is_err(), "required");
    let time = question(
        AnswerSpec::DateTime {
            mode: DateTimeMode::Time,
            min: None,
            max: None,
        },
        true,
    );
    assert!(time.accept(&answer("23:59")).is_ok());
    assert!(time.accept(&answer("24:00")).is_err());
    let skipped = time.accept(&Answer::Skip).unwrap();
    assert_eq!(skipped.port, Port::Skipped);
    assert_eq!(skipped.outputs["skipped"], "true");
    assert!(
        DateTimeMode::DateTime.parses("2024-02-29T08:30")
            && !DateTimeMode::DateTime.parses("2023-02-29T08:30")
    );

    let text = question(
        AnswerSpec::Text {
            min_length: 0,
            max_length: None,
            multiline: false,
            sensitive: false,
            pattern: Some("BP-[0-9]+".into()),
        },
        false,
    );
    let text_answer = |value: &str| Answer::Text {
        value: value.into(),
    };
    assert!(text.accept(&text_answer("BP-1256")).is_ok());
    assert!(
        text.accept(&text_answer("xBP-1256")).is_err(),
        "whole answer"
    );
    let number = question(
        AnswerSpec::Number {
            min: Some(0),
            max: None,
            step: Some(15),
        },
        false,
    );
    assert!(number.accept(&Answer::Number { value: 30 }).is_ok());
    assert!(number.accept(&Answer::Number { value: 20 }).is_err());
}
