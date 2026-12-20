use std::collections::BTreeSet;

use deckpilot_core::notify::RecordingNotifier;
use deckpilot_core::{
    CancellationToken, ExecutionControl, MachineConfig, Os, Profile, Progress, Workflow,
};

use super::*;

fn handlers_with(config: &ActionParameters) -> Vec<Box<dyn ActionHandler>> {
    NotificationsModule::new().action_handlers(config)
}

fn handler(kind: &str, config: &ActionParameters) -> Box<dyn ActionHandler> {
    handlers_with(config)
        .into_iter()
        .find(|h| h.definition().id.as_str() == kind)
        .unwrap()
}

fn run(
    kind: &str,
    config: &ActionParameters,
    parameters: &ActionParameters,
    context: &ExecutionContext<'_>,
) -> ActionResult {
    let handler = handler(kind, config);
    let normalized = handler.definition().normalize(parameters).unwrap();
    handler.execute(&normalized, context)
}

fn text(value: &str) -> ParameterValue {
    ParameterValue::Text(value.into())
}

fn show(title: &str) -> ActionParameters {
    ActionParameters::new().with("title", text(title))
}

#[test]
fn shows_plain_text_with_the_module_preferences() {
    let profile = Profile::new("Work");
    let machine = MachineConfig::new(Os::current());
    let notifier = RecordingNotifier::new();
    let context = ExecutionContext::new(&profile, None, &machine).with_notifier(&notifier);
    let result = run(
        SHOW,
        &ActionParameters::new().with(DESKTOP, ParameterValue::Boolean(false)),
        &show("Deploy\u{7} done")
            .with("body", text("<b>main</b> is green"))
            .with("severity", ParameterValue::Choice("success".into())),
        &context,
    );
    assert!(result.is_success(), "{}", result.message);
    assert_eq!(result.data["shown"], "true");
    let shown = notifier.shown();
    assert_eq!(shown[0].title, "Deploy done");
    // Markup is text; the desktop adapter escapes it where needed.
    assert_eq!(shown[0].body, "<b>main</b> is green");
    assert_eq!(shown[0].severity, Severity::Success);
    assert!(!shown[0].desktop && shown[0].status_bar);
    // The body is not repeated in the node's message (history).
    assert!(!result.message.contains("green"));
}

#[test]
fn failures_do_not_stop_the_workflow_unless_critical() {
    let profile = Profile::new("Work");
    let machine = MachineConfig::new(Os::current());
    let denied = RecordingNotifier::failing();
    let context = ExecutionContext::new(&profile, None, &machine).with_notifier(&denied);
    let quiet = run(SHOW, &ActionParameters::new(), &show("Hello"), &context);
    assert!(quiet.is_success());
    assert_eq!(quiet.data["shown"], "false");
    assert!(quiet.data["reason"].contains("turned off"));
    let critical = run(
        SHOW,
        &ActionParameters::new(),
        &show("Hello").with("critical", ParameterValue::Boolean(true)),
        &context,
    );
    assert_eq!(critical.code.as_deref(), Some(codes::NOT_SHOWN));

    // No notifier at all, and a module without the capability.
    let bare = ExecutionContext::new(&profile, None, &machine);
    assert_eq!(
        run(SHOW, &ActionParameters::new(), &show("x"), &bare).data["shown"],
        "false"
    );
    let notifier = RecordingNotifier::new();
    let granted = BTreeSet::from([Capability::ProfileRead]);
    let restricted = ExecutionContext::new(&profile, None, &machine)
        .with_notifier(&notifier)
        .restricted(&granted);
    let refused = run(SHOW, &ActionParameters::new(), &show("x"), &restricted);
    assert_eq!(refused.data["shown"], "false");
    assert_eq!(notifier.shown(), []);
}

#[test]
fn less_important_notifications_are_filtered() {
    let profile = Profile::new("Work");
    let machine = MachineConfig::new(Os::current());
    let notifier = RecordingNotifier::new();
    let context = ExecutionContext::new(&profile, None, &machine).with_notifier(&notifier);
    let config =
        ActionParameters::new().with(MINIMUM_SEVERITY, ParameterValue::Choice("warning".into()));
    let info = run(SHOW, &config, &show("FYI"), &context);
    assert!(info.is_success());
    assert_eq!(info.data["shown"], "false");
    let error = run(
        SHOW,
        &config,
        &show("Broken").with("severity", ParameterValue::Choice("error".into())),
        &context,
    );
    assert_eq!(error.data["shown"], "true");
    assert_eq!(notifier.shown().len(), 1);
    let off = ActionParameters::new()
        .with(DESKTOP, ParameterValue::Boolean(false))
        .with(STATUS_BAR, ParameterValue::Boolean(false));
    assert_eq!(run(SHOW, &off, &show("x"), &context).data["shown"], "false");
}

#[test]
fn summaries_report_the_run_without_messages() {
    let mut profile = Profile::new("Work");
    let workflow = Workflow::new("Start work");
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    let machine = MachineConfig::new(Os::current());
    let notifier = RecordingNotifier::new();
    let token = CancellationToken::new();
    let progress = |_: Progress| {};
    let control = ExecutionControl::new(&token, &progress).with_summary(RunSummary {
        workflow: Some(workflow_id),
        workflow_name: None,
        elapsed_ms: 12_300,
        succeeded: 3,
        failed: 1,
        skipped: 2,
        cancelled: 0,
        failed_nodes: vec!["compose".into()],
    });
    let context = ExecutionContext::new(&profile, None, &machine)
        .with_notifier(&notifier)
        .with_control(&control);
    let result = run(
        WORKFLOW_SUMMARY,
        &ActionParameters::new(),
        &ActionParameters::new().with("details", text("Branch: main")),
        &context,
    );
    assert!(result.is_success(), "{}", result.message);
    assert_eq!(
        result.data["summary"],
        "3 succeeded, 1 failed (compose), 2 skipped · 12.3 s"
    );
    let shown = &notifier.shown()[0];
    assert_eq!(shown.title, "Start work");
    assert_eq!(shown.severity, Severity::Error);
    assert_eq!(
        shown.body,
        "3 succeeded, 1 failed (compose), 2 skipped · 12.3 s\nBranch: main"
    );

    // Only on failure: a clean run shows nothing.
    let clean = ExecutionControl::new(&token, &progress).with_summary(RunSummary {
        workflow: Some(workflow_id),
        succeeded: 4,
        ..RunSummary::default()
    });
    let context = ExecutionContext::new(&profile, None, &machine)
        .with_notifier(&notifier)
        .with_control(&clean);
    let skipped = run(
        WORKFLOW_SUMMARY,
        &ActionParameters::new(),
        &ActionParameters::new().with("onlyOnFailure", ParameterValue::Boolean(true)),
        &context,
    );
    assert_eq!(skipped.data["shown"], "false");
    assert_eq!(notifier.shown().len(), 1);
    assert_eq!(
        describe(&RunSummary {
            elapsed_ms: 75_000,
            succeeded: 1,
            ..RunSummary::default()
        }),
        "1 succeeded · 1 min 15 s"
    );
}

#[test]
fn the_node_contract() {
    for handler in handlers_with(&ActionParameters::new()) {
        let node = &handler.definition().node;
        assert_eq!(node.effect, deckpilot_core::graph::ActionEffect::Opens);
        assert!(node.retry_safe && !node.idempotent);
        assert!(node.outputs.iter().any(|o| o.key == "shown"));
        assert!(node.outputs.iter().all(|o| !o.sensitive));
    }
}

/// A sensitive value in a notification's title or text is refused with
/// `notification-sensitive-value`, by both actions; nothing is shown and
/// the refusal does not repeat the value. A value from an earlier node
/// that is not sensitive is shown as before (#692).
#[test]
fn sensitive_values_are_never_shown() {
    use deckpilot_core::resolution::{Interpolation, Provenance, Provenances};
    let profile = Profile::new("Work");
    let machine = MachineConfig::new(Os::current());
    let notifier = RecordingNotifier::new();
    let secret = "SYNTH-SECRET-BODY";
    for (kind, key) in [
        (SHOW, "title"),
        (SHOW, "body"),
        (WORKFLOW_SUMMARY, "title"),
        (WORKFLOW_SUMMARY, "details"),
    ] {
        let provenance = Provenances::from_entries([(key.to_owned(), Provenance::Template)])
            .with_interpolation(
                key,
                Interpolation {
                    sensitive: true,
                    node_output: true,
                    ..Interpolation::default()
                },
            );
        let context = ExecutionContext::new(&profile, None, &machine)
            .with_notifier(&notifier)
            .with_provenance(&provenance);
        let result = run(
            kind,
            &ActionParameters::new(),
            &show("Deploy").with(key, text(secret)),
            &context,
        );
        assert_eq!(
            result.code.as_deref(),
            Some(codes::SENSITIVE_VALUE),
            "{kind} {key}: {}",
            result.message
        );
        assert!(!format!("{result:?}").contains(secret), "{result:?}");
    }
    assert!(notifier.shown().is_empty(), "{:?}", notifier.shown());

    // An earlier node's output that is not sensitive.
    let provenance = Provenances::from_entries([("body".to_owned(), Provenance::Template)])
        .with_interpolation(
            "body",
            Interpolation {
                node_output: true,
                ..Interpolation::default()
            },
        );
    let context = ExecutionContext::new(&profile, None, &machine)
        .with_notifier(&notifier)
        .with_provenance(&provenance);
    let shown = run(
        SHOW,
        &ActionParameters::new(),
        &show("Deploy").with("body", text("status 200")),
        &context,
    );
    assert!(shown.is_success(), "{}", shown.message);
    assert_eq!(notifier.shown()[0].body, "status 200");

    // A summary that shows nothing (only on failure, nothing failed) is
    // not refused: nothing of the value is shown.
    let provenance = Provenances::from_entries([("details".to_owned(), Provenance::Template)])
        .with_interpolation(
            "details",
            Interpolation {
                sensitive: true,
                ..Interpolation::default()
            },
        );
    let token = CancellationToken::new();
    let progress = |_: Progress| {};
    let control = ExecutionControl::new(&token, &progress).with_summary(RunSummary {
        succeeded: 2,
        ..RunSummary::default()
    });
    let context = ExecutionContext::new(&profile, None, &machine)
        .with_notifier(&notifier)
        .with_control(&control)
        .with_provenance(&provenance);
    let quiet = run(
        WORKFLOW_SUMMARY,
        &ActionParameters::new(),
        &ActionParameters::new()
            .with("details", text(secret))
            .with("onlyOnFailure", ParameterValue::Boolean(true)),
        &context,
    );
    assert!(quiet.is_success(), "{}", quiet.message);
    assert_eq!(quiet.data["shown"], "false");
    assert_eq!(notifier.shown().len(), 1);
}

/// An action with a private-data output (like an HTTP response `body` or
/// the Website action's `fullUrl`) and one that is not sensitive.
#[derive(Debug)]
struct Fetch(ActionType);

impl ActionHandler for Fetch {
    fn definition(&self) -> &ActionType {
        &self.0
    }

    fn execute(&self, _: &ActionParameters, _: &ExecutionContext<'_>) -> ActionResult {
        ActionResult::success("fetched")
            .with_data("body", "SYNTH-SECRET-RESPONSE")
            .with_data("status", "200")
    }
}

fn fetch_type() -> ActionType {
    ActionType {
        editor_navigation: None,
        title: None,
        id: id("test.fetch"),
        name: "Fetch".into(),
        description: String::new(),
        category: "Test".into(),
        parameters: Vec::new(),
        requires_project: false,
        deprecated: false,
        controls: None,
        contexts: None,
        node: NodeSpec {
            outputs: vec![
                OutputSpec::new("body", "Body", ValueKind::Text).private_data(),
                OutputSpec::new("status", "Status", ValueKind::Text),
            ],
            effect: ActionEffect::ReadOnly,
            ..NodeSpec::default()
        },
    }
}

/// In a workflow: a node that maps private data into a notification fails
/// with `notification-sensitive-value` and shows nothing, and history and
/// live events never carry the value; a node mapping a value that is not
/// sensitive shows it (#692).
#[test]
#[allow(clippy::too_many_lines)] // The workflow is built in place.
fn a_workflow_never_shows_private_data_in_a_notification() {
    use deckpilot_core::graph::RunStatus;
    use deckpilot_core::graph::{
        Edge, ErrorPolicy, GRAPH_VERSION, Mapping, Node, NodeId, NodeKind, Port, Position,
        WorkflowGraph,
    };
    use deckpilot_core::{ActionRegistry, ActiveProjectContext, Engine};

    let mut registry = ActionRegistry::default();
    registry.register(Box::new(Fetch(fetch_type()))).unwrap();
    for handler in handlers_with(&ActionParameters::new()) {
        registry.register(handler).unwrap();
    }
    let mut profile = Profile::new("Work");
    let mut instance = |name: &str, kind: &str, parameters: ActionParameters| {
        let instance = registry
            .create_instance(name, id(kind), &parameters)
            .unwrap();
        let id = instance.id;
        profile.actions.push(instance);
        id
    };
    let fetch = instance("Fetch", "test.fetch", ActionParameters::new());
    let leak = instance("Leak", SHOW, show("Fetched"));
    let fine = instance("Fine", SHOW, show("Fetched"));
    let node_id = |text: &str| NodeId::new(text).unwrap();
    let action = |name: &str, action, mappings| Node {
        id: node_id(name),
        kind: NodeKind::Action {
            confirm: None,
            action,
            overrides: ActionParameters::new(),
            mappings,
            policy: ErrorPolicy::default(),
        },
        label: String::new(),
        position: Position::default(),
    };
    let body = |template: &str| {
        BTreeMap::from([(
            "body".to_owned(),
            Mapping::Template {
                template: template.into(),
            },
        )])
    };
    let mut workflow = Workflow::new("Fetch and tell");
    workflow.graph = Some(WorkflowGraph {
        version: GRAPH_VERSION,
        nodes: vec![
            Node {
                id: node_id("start"),
                kind: NodeKind::Trigger,
                label: String::new(),
                position: Position::default(),
            },
            action("fetch", fetch, BTreeMap::new()),
            action("leak", leak, body("Got: {{ steps.fetch.output.body }}")),
            action("fine", fine, body("Status {{ steps.fetch.output.status }}")),
        ],
        edges: vec![
            Edge {
                from: node_id("start"),
                port: Port::Out,
                to: node_id("fetch"),
            },
            Edge {
                from: node_id("fetch"),
                port: Port::Out,
                to: node_id("fine"),
            },
            Edge {
                from: node_id("fine"),
                port: Port::Out,
                to: node_id("leak"),
            },
        ],
    });
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    let notifier = std::sync::Arc::new(RecordingNotifier::new());
    let engine = Engine::new(registry).with_notifier(notifier.clone());
    let events = std::sync::Mutex::new(Vec::new());
    let mut context = ActiveProjectContext::new(&profile);
    let report = engine
        .run_graph(
            &profile,
            &MachineConfig::new(Os::current()),
            &mut context,
            workflow_id,
            &CancellationToken::new(),
            &|event| events.lock().unwrap().push(event),
        )
        .unwrap();

    assert_eq!(report.status, RunStatus::Failed, "{report:?}");
    let leaked = report.node(&node_id("leak")).unwrap();
    assert_eq!(
        leaked.error.as_ref().and_then(|e| e.action_code.as_deref()),
        Some(codes::SENSITIVE_VALUE),
        "{leaked:?}"
    );
    let shown = notifier.shown();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].body, "Status 200");
    assert!(!format!("{shown:?}").contains("SYNTH-SECRET"));
    let safe: Vec<_> = report
        .nodes
        .iter()
        .map(|node| deckpilot_core::safe_report(node, &profile, engine.registry()))
        .collect();
    assert!(!format!("{safe:?}").contains("SYNTH-SECRET"), "{safe:?}");
    for event in events.into_inner().unwrap() {
        let live = format!(
            "{:?}",
            deckpilot_core::safe_event(event, &profile, engine.registry())
        );
        assert!(!live.contains("SYNTH-SECRET"), "{live}");
    }
}
