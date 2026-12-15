//! Nested Loop and Sub-workflow runs share the node threads of the run that
//! started them (`docs/workflow-graphs.md` "Concurrency and resource
//! safety"): a run never has more than `max_parallel` nodes on their own
//! threads, however deeply its workflows nest, and a nested node never
//! waits for a thread its own ancestors hold.
//!
//! The probes do not meet here: a rendezvous of more than four would never
//! complete under the bound. They sleep instead, so that probes allowed to
//! run together overlap, and the fixture records the most that did.

use super::*;

/// Long enough that probes started together overlap.
const HOLD_MS: i64 = 100;

/// A workflow `start → fork → p0..p{width-1} → join` of probes that sleep.
fn fan_out(f: &mut Fixture, name: &str, width: usize, hold_ms: i64) -> WorkflowId {
    let mut nodes = vec![
        node("start", NodeKind::Trigger),
        node("fork", NodeKind::Parallel),
        node("join", NodeKind::Join),
    ];
    let mut edges = vec![edge("start", Port::Out, "fork")];
    for index in 0..width {
        let id = format!("p{index}");
        let probe = f.probe(name, &[("sleep_ms", ParameterValue::Integer(hold_ms))]);
        nodes.push(action(&id, probe));
        edges.push(edge("fork", Port::Out, &id));
        edges.push(edge(&id, Port::Out, "join"));
    }
    f.workflow(graph(nodes, edges))
}

/// A workflow `start → fork → (one node per kind) → join`.
fn fork_of(f: &mut Fixture, kinds: Vec<(&str, NodeKind)>) -> WorkflowId {
    let mut nodes = vec![
        node("start", NodeKind::Trigger),
        node("fork", NodeKind::Parallel),
        node("join", NodeKind::Join),
    ];
    let mut edges = vec![edge("start", Port::Out, "fork")];
    for (id, kind) in kinds {
        nodes.push(node(id, kind));
        edges.push(edge("fork", Port::Out, id));
        edges.push(edge(id, Port::Out, "join"));
    }
    f.workflow(graph(nodes, edges))
}

fn call(workflow: WorkflowId) -> NodeKind {
    NodeKind::Call {
        workflow,
        inputs: BTreeMap::new(),
        policy: ErrorPolicy::default(),
    }
}

/// Runs `workflow`, aborting the test process when it does not finish
/// within a minute: a deadlocked run would otherwise hang the suite.
fn run_or_abort(f: &Fixture, workflow: WorkflowId) -> GraphReport {
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watched = finished.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(60));
        if !watched.load(Ordering::SeqCst) {
            eprintln!("the nested run did not finish within a minute: deadlock");
            std::process::abort();
        }
    });
    let report = f.run(workflow);
    finished.store(true, Ordering::SeqCst);
    report
}

fn assert_runs_within_the_bound(f: &Fixture, workflow: WorkflowId, probes: usize) {
    let issues = f.issues(workflow);
    assert!(
        issues.iter().all(|i| i.severity != IssueSeverity::Error),
        "{issues:?}"
    );
    let report = run_or_abort(f, workflow);
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    // Every probe ran, and never more than `max_parallel` at once.
    assert_eq!(f.ran().len(), probes);
    let limit = ExecutionLimits::default().max_parallel;
    assert!(
        f.most_at_once() <= limit,
        "{} probes ran at once across nested runs; the run's bound is {limit}",
        f.most_at_once()
    );
    // Nested runs still run their branches in parallel.
    assert!(f.most_at_once() >= 2, "most at once: {}", f.most_at_once());
}

#[test]
fn nested_calls_share_the_runs_four_node_threads() {
    let mut f = Fixture::new();
    let inner = fan_out(&mut f, "inner", 4, HOLD_MS);
    let outer = fork_of(&mut f, vec![("a", call(inner)), ("b", call(inner))]);
    assert_runs_within_the_bound(&f, outer, 8);
}

#[test]
fn parallel_loops_share_the_runs_four_node_threads() {
    let mut f = Fixture::new();
    let body = fan_out(&mut f, "body", 4, HOLD_MS);
    let repeat = || NodeKind::Loop {
        workflow: body,
        times: 2,
    };
    let outer = fork_of(&mut f, vec![("a", repeat()), ("b", repeat())]);
    assert_runs_within_the_bound(&f, outer, 16);
}

#[test]
fn deeply_nested_parallel_runs_finish_while_every_thread_is_taken() {
    // Four calls take every thread of the run; each calls two workflows
    // that fan out to four probes. Nothing nested can get a thread of its
    // own, and none waits for one: it runs on its parent's thread.
    let mut f = Fixture::new();
    let leaf = fan_out(&mut f, "leaf", 4, 10);
    let middle = fork_of(&mut f, vec![("x", call(leaf)), ("y", call(leaf))]);
    let outer = fork_of(
        &mut f,
        vec![
            ("a", call(middle)),
            ("b", call(middle)),
            ("c", call(middle)),
            ("d", call(middle)),
        ],
    );
    assert_runs_within_the_bound(&f, outer, 4 * 2 * 4);
}

/// A probe node that sleeps `hold_ms`.
fn sleeper(f: &mut Fixture, id: &str, hold_ms: i64) -> NodeKind {
    let probe = f.probe(id, &[("sleep_ms", ParameterValue::Integer(hold_ms))]);
    action(id, probe).kind
}

/// A probe node that waits until four probes met at `meeting`.
fn meeter(f: &mut Fixture, id: &str, meeting: &str) -> NodeKind {
    let probe = f.probe(
        id,
        &[
            ("meet", ParameterValue::Text(meeting.into())),
            ("meet_count", ParameterValue::Integer(4)),
        ],
    );
    action(id, probe).kind
}

#[test]
fn nested_ready_nodes_use_the_parent_thread_while_one_runs_long() {
    // `b` and `c` take two node threads and `z` a third (ties start by node
    // id, so `z` starts last); inside `z`, `long` takes the fourth. `short`
    // finds none free while `long` runs, and runs on `z`'s thread, which
    // holds one: all four meet. Waiting for `long` instead would keep them
    // from meeting.
    let mut f = Fixture::new();
    let long = meeter(&mut f, "long", "four");
    let short = meeter(&mut f, "short", "four");
    let inner = fork_of(&mut f, vec![("long", long), ("short", short)]);
    let b = meeter(&mut f, "b", "four");
    let c = meeter(&mut f, "c", "four");
    let outer = fork_of(&mut f, vec![("b", b), ("c", c), ("z", call(inner))]);
    let issues = f.issues(outer);
    assert!(
        issues.iter().all(|i| i.severity != IssueSeverity::Error),
        "{issues:?}"
    );
    let report = run_or_abort(&f, outer);
    assert_eq!(report.status, RunStatus::Succeeded, "{:#?}", report.nodes);
    assert_eq!(f.most_at_once(), ExecutionLimits::default().max_parallel);
}

#[test]
fn a_nested_run_uses_its_parent_thread_within_the_call_timeout() {
    // `b` and `c` hold two threads for 1.5 s, `z` a third, and `long` the
    // fourth for 1 s. The three short nodes run one after another on `z`'s
    // thread meanwhile (0.75 s), so the call ends after about 1 s, within
    // its 1.4 s. Had they waited for a free thread, it would take 1.75 s.
    //
    // What still runs one after another: when the run's other threads are
    // all held for longer than the call may take, a nested run has only its
    // parent's thread, and its branches together count against the Call
    // timeout.
    let mut f = Fixture::new();
    let mut inner_nodes = vec![("long", sleeper(&mut f, "long", 1000))];
    for id in ["s0", "s1", "s2"] {
        inner_nodes.push((id, sleeper(&mut f, id, 250)));
    }
    let inner = fork_of(&mut f, inner_nodes);
    let z = NodeKind::Call {
        workflow: inner,
        inputs: BTreeMap::new(),
        policy: ErrorPolicy {
            timeout_ms: Some(1400),
            ..ErrorPolicy::default()
        },
    };
    let b = sleeper(&mut f, "b", 1500);
    let c = sleeper(&mut f, "c", 1500);
    let outer = fork_of(&mut f, vec![("b", b), ("c", c), ("z", z)]);
    assert_runs_within_the_bound(&f, outer, 6);
    assert_eq!(f.most_at_once(), ExecutionLimits::default().max_parallel);
}
