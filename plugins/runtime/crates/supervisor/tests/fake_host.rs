//! The supervisor against scripted, hostile hosts. The host process is
//! assumed compromised (design §4.4, TB3), so every frame it sends is
//! hostile. This test binary re-executes itself as `fake-host <script>`
//! (hence `harness = false`: stdout must carry only frames).

use std::io::{self, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deckpilot_plugin_abi::frame::{read_frame, write_frame};
use deckpilot_plugin_abi::limits::MAX_FATAL_DETAIL;
use deckpilot_plugin_abi::protocol::{
    Enforcement, FatalReason, SandboxReport, ToHost, ToSupervisor,
};
use deckpilot_plugin_abi::{
    ActionOutcome, CallErrorCode, CallResult, CapabilityRequest, ParamValue, Params,
};
use deckpilot_plugin_broker::{
    Allowed, ApprovedPermissions, Broker, ManualClock, MemoryAudit, PluginId, RateLimits,
};
use deckpilot_plugin_supervisor::{
    AbortSignal, CallInterrupt, CapabilityExecutor, HostCommand, HostConfig, HostError, PluginHost,
    RestartPolicy, Supervisor, SupervisorError, SupervisorState,
};
use serde_json::json;

// ---------------------------------------------------------------- fake host

fn out_frame(msg: &ToSupervisor) {
    let mut out = io::stdout().lock();
    write_frame(&mut out, msg, 1 << 20).unwrap();
}

fn out_raw(body: &[u8]) {
    let mut out = io::stdout().lock();
    out.write_all(&(body.len() as u32).to_be_bytes()).unwrap();
    out.write_all(body).unwrap();
    out.flush().unwrap();
}

fn recv() -> Option<ToHost> {
    read_frame(&mut io::stdin().lock(), 32 << 20).ok().flatten()
}

fn ready(enforcement: Enforcement, protocol: u32) {
    out_frame(&ToSupervisor::Ready {
        protocol,
        host_version: "fake".into(),
        engine: "fake".into(),
        sandbox: SandboxReport {
            mechanism: "fake".into(),
            enforcement,
            notes: vec![],
        },
    });
}

fn handshake() {
    ready(Enforcement::Full, 1);
    match recv() {
        Some(ToHost::Load { .. }) => out_frame(&ToSupervisor::Loaded {
            abi_version: 1,
            descriptor: None,
        }),
        _ => std::process::exit(99),
    }
}

fn next_invoke() -> u64 {
    loop {
        match recv() {
            Some(ToHost::Invoke { invocation_id, .. }) => return invocation_id,
            Some(ToHost::Shutdown {}) | None => std::process::exit(0),
            Some(_) => {}
        }
    }
}

fn result(invocation_id: u64, outcome: ActionOutcome) {
    out_frame(&ToSupervisor::Result {
        invocation_id,
        outcome,
    });
}

fn call(invocation_id: u64, call_id: u64, request: CapabilityRequest) -> CallResult {
    out_frame(&ToSupervisor::Call {
        invocation_id,
        call_id,
        request,
    });
    match recv() {
        Some(ToHost::Reply { result, .. }) => result,
        _ => std::process::exit(98),
    }
}

fn log_request() -> CapabilityRequest {
    serde_json::from_value(json!({"op": "log", "args": {"level": "info", "message": "m"}})).unwrap()
}

/// A `fatal` detail far over the honest host's 512 characters, as a
/// compromised host could send it (#688): terminal escapes, line breaks, a
/// right-to-left override, multi-byte characters across the cut and, past
/// the cut, a synthetic secret filling the rest of a large frame.
fn hostile_detail() -> String {
    let mut d = String::from("\u{1b}[2J\u{1b}]0;owned\u{7}line\nbreak\r\u{202e}gnp.exe\u{0}\u{9b}");
    while d.chars().count() < 520 {
        d.push('\u{017c}');
    }
    while d.len() < 200 << 10 {
        d.push_str("SYNTH-SECRET-FATAL-7 ");
    }
    d
}

fn sleep_forever() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn fake(script: &str) {
    match script {
        "no-ready" => sleep_forever(),
        "garbage-ready" => out_raw(b"hello"),
        // A `ready` whose values and field names look like secrets (#660).
        "secret-ready" => out_raw(
            br#"{"type":"ready","protocol":"SYNTH-SECRET-READY-1","hostVersion":"x","engine":"x","sandbox":{"mechanism":"x","enforcement":"full","notes":[]}}"#,
        ),
        "secret-loaded" => {
            ready(Enforcement::Full, 1);
            let _ = recv();
            out_raw(br#"{"type":"loaded","abiVersion":1,"SYNTH-SECRET-LOADED-2":true}"#);
            sleep_forever()
        }
        "huge-frame" => {
            io::stdout()
                .lock()
                .write_all(&0x7fff_ffffu32.to_be_bytes())
                .unwrap();
            io::stdout().lock().flush().unwrap();
            sleep_forever()
        }
        "unsandboxed" => ready(Enforcement::None, 1),
        // A partial sandbox (Linux without Landlock, the Windows fallback
        // outside an AppContainer); serves one action when let through.
        "partial-sandbox" => {
            ready(Enforcement::Partial, 1);
            match recv() {
                Some(ToHost::Load { .. }) => out_frame(&ToSupervisor::Loaded {
                    abi_version: 1,
                    descriptor: None,
                }),
                _ => std::process::exit(99),
            }
            let id = next_invoke();
            result(id, ActionOutcome::ok());
            let _ = next_invoke();
        }
        "protocol-2" => ready(Enforcement::Full, 2),
        "result-before-ready" => result(1, ActionOutcome::ok()),
        "exit-after-ready" => {
            ready(Enforcement::Full, 1);
            let _ = recv();
            std::process::exit(7)
        }
        "hostile-fatal-on-load" => {
            ready(Enforcement::Full, 1);
            let _ = recv();
            out_frame(&ToSupervisor::Fatal {
                reason: FatalReason::LoadFailed,
                detail: hostile_detail(),
            });
            std::process::exit(4)
        }
        "fatal-on-load" => {
            ready(Enforcement::Full, 1);
            let _ = recv();
            out_frame(&ToSupervisor::Fatal {
                reason: FatalReason::LoadFailed,
                detail: "nope".into(),
            });
            std::process::exit(4)
        }
        _ => {
            handshake();
            let id = next_invoke();
            match script {
                "ok" => {
                    result(id, ActionOutcome::ok());
                    let id = next_invoke();
                    result(id, ActionOutcome::ok());
                    sleep_forever()
                }
                "call-wrong-invocation" => {
                    call(id + 1, 1, log_request());
                }
                "call-out-of-order" => {
                    call(id, 5, log_request());
                }
                "call-plugin-field" => {
                    out_raw(
                        format!(
                            r#"{{"type":"call","invocationId":{id},"callId":1,"plugin":"acme.weather","request":{{"op":"log","args":{{"level":"info","message":"m"}}}}}}"#
                        )
                        .as_bytes(),
                    );
                }
                "call-unknown-op" => {
                    out_raw(
                        format!(
                            r#"{{"type":"call","invocationId":{id},"callId":1,"request":{{"op":"fs.read","args":{{"path":"/etc/passwd"}}}}}}"#
                        )
                        .as_bytes(),
                    );
                }
                "call-flood" => {
                    for c in 1..=300 {
                        call(id, c, log_request());
                    }
                }
                // 300 calls, then a result (a budgeted guest's run).
                "calls-300" => {
                    for c in 1..=300 {
                        call(id, c, log_request());
                    }
                    result(id, ActionOutcome::ok());
                    let _ = next_invoke();
                }
                "result-wrong-id" => result(id + 7, ActionOutcome::ok()),
                // Frames a host cannot send, quoting secret-looking text.
                "secret-result-type" => out_raw(
                    format!(
                        r#"{{"type":"result","invocationId":{id},"outcome":{{"status":"SYNTH-SECRET-STATUS-3"}}}}"#
                    )
                    .as_bytes(),
                ),
                "secret-call-field" => out_raw(
                    format!(
                        r#"{{"type":"call","invocationId":{id},"callId":1,"SYNTH-SECRET-FIELD-4":1,"request":{{"op":"log","args":{{"level":"info","message":"m"}}}}}}"#
                    )
                    .as_bytes(),
                ),
                "secret-call-value" => out_raw(
                    format!(
                        r#"{{"type":"call","invocationId":{id},"callId":"SYNTH-SECRET-VALUE-5","request":{{"op":"log","args":{{"level":"info","message":"m"}}}}}}"#
                    )
                    .as_bytes(),
                ),
                "invalid-outcome" => result(id, ActionOutcome::failed("Not A Code", "x")),
                "exit-42" => std::process::exit(42),
                "hostile-fatal" => {
                    out_frame(&ToSupervisor::Fatal {
                        reason: FatalReason::Trap,
                        detail: hostile_detail(),
                    });
                    std::process::exit(10)
                }
                // Answers the first invocation after 300 ms, then hangs.
                "slow-then-hang" => {
                    std::thread::sleep(Duration::from_millis(300));
                    result(id, ActionOutcome::ok());
                    let _ = next_invoke();
                }
                "ignore-shutdown" => {
                    result(id, ActionOutcome::ok());
                    // Ignore shutdown and EOF alike.
                    let mut sink = Vec::new();
                    let _ = io::stdin().lock().read_to_end(&mut sink);
                    sleep_forever()
                }
                // Two calls; reports what each returned.
                "two-calls" => {
                    let code = |r: CallResult| match r {
                        CallResult::Error(e) => serde_json::to_value(e.code)
                            .unwrap()
                            .as_str()
                            .unwrap_or("")
                            .to_owned(),
                        CallResult::Ok(v) => format!("ok {v}"),
                    };
                    let first = code(call(id, 1, log_request()));
                    let second = code(call(id, 2, log_request()));
                    let data = Params::from([
                        ("first".into(), ParamValue::String(first)),
                        ("second".into(), ParamValue::String(second)),
                    ]);
                    result(id, ActionOutcome::ok_with(data));
                    let _ = next_invoke();
                }
                "denied-fetch" => {
                    let req = serde_json::from_value(json!({
                        "op": "http.fetch",
                        "args": {"method": "GET", "url": "https://evil.net/"}
                    }))
                    .unwrap();
                    let r = call(id, 1, req);
                    let code = match r {
                        CallResult::Error(e) => serde_json::to_value(e.code).unwrap(),
                        CallResult::Ok(_) => json!("ok"),
                    };
                    let data = Params::from([(
                        "code".into(),
                        ParamValue::String(code.as_str().unwrap_or("").into()),
                    )]);
                    result(id, ActionOutcome::ok_with(data));
                    let _ = next_invoke();
                }
                other => panic!("unknown script {other}"),
            }
            sleep_forever()
        }
    }
    sleep_forever()
}

// -------------------------------------------------------------------- tests

#[derive(Default)]
struct Executor {
    executed: usize,
}

impl CapabilityExecutor for Executor {
    fn execute(&mut self, _plugin: &PluginId, _allowed: &Allowed) -> CallResult {
        self.executed += 1;
        CallResult::Ok(json!(null))
    }
}

/// Takes 10 s per call (a slow HTTP request), unless interrupted.
#[derive(Default)]
struct SlowExecutor {
    executed: usize,
    interrupted: usize,
}

impl CapabilityExecutor for SlowExecutor {
    fn execute(&mut self, _plugin: &PluginId, _allowed: &Allowed) -> CallResult {
        unreachable!("the supervisor passes the interrupt")
    }

    fn execute_interruptible(
        &mut self,
        _plugin: &PluginId,
        _allowed: &Allowed,
        interrupt: &CallInterrupt,
    ) -> CallResult {
        self.executed += 1;
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            if interrupt.is_raised() {
                self.interrupted += 1;
                return CallResult::error(CallErrorCode::Failed, "stopped");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        CallResult::Ok(json!("late"))
    }
}

/// An abort or a deadline stops a capability call that is running, at
/// once: its late result is dropped, and an aborted invocation's further
/// calls are refused without reaching the executor.
fn running_calls_stop_on_abort_and_deadline() {
    let mut cfg = config("two-calls");
    cfg.abort_grace = Duration::from_millis(1500);
    let mut h = PluginHost::spawn(&cfg, broker().session(plugin())).unwrap();
    let abort = AbortSignal::new();
    let later = abort.clone();
    let raiser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        later.abort();
    });
    let mut ex = SlowExecutor::default();
    let t = Instant::now();
    let r = h.invoke_abortable(
        "a",
        &Params::new(),
        Duration::from_secs(30),
        &mut ex,
        Some(&abort),
    );
    raiser.join().unwrap();
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    let ActionOutcome::Ok { data, .. } = r.unwrap() else {
        panic!("no outcome")
    };
    // Neither the late value nor the executor's own error reach the guest.
    assert_eq!(data["first"], ParamValue::String("unavailable".into()));
    assert_eq!(data["second"], ParamValue::String("unavailable".into()));
    assert_eq!((ex.executed, ex.interrupted), (1, 1));
    drop(h);

    // The deadline interrupts the call too, and the host is stopped.
    let mut h = spawn("two-calls").unwrap();
    let mut ex = SlowExecutor::default();
    let t = Instant::now();
    let r = h.invoke_abortable(
        "a",
        &Params::new(),
        Duration::from_millis(300),
        &mut ex,
        None,
    );
    assert!(matches!(r, Err(HostError::Timeout { .. })), "{r:?}");
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(ex.interrupted, 1);
    assert!(!h.is_running());
}

fn config(script: &str) -> HostConfig {
    let me = std::env::current_exe().unwrap();
    let mut cfg = HostConfig::new(
        HostCommand::new(me).arg("fake-host").arg(script),
        Arc::from(&b"\0asm"[..]),
    );
    cfg.handshake_timeout = Duration::from_millis(1500);
    cfg.load_timeout = Duration::from_millis(1500);
    cfg.shutdown_grace = Duration::from_millis(300);
    cfg
}

fn broker() -> Broker {
    let b = Broker::new(
        Arc::new(MemoryAudit::new(100)),
        Arc::new(ManualClock::default()),
        RateLimits::default(),
    );
    b.set_grants(
        &plugin(),
        &ApprovedPermissions::from_json(
            r#"[{"kind":"network","origin":"https://api.example.com","methods":["GET"]}]"#,
        )
        .unwrap(),
    )
    .unwrap();
    b
}

fn plugin() -> PluginId {
    PluginId::new("acme.weather").unwrap()
}

fn spawn(script: &str) -> Result<PluginHost, HostError> {
    PluginHost::spawn(&config(script), broker().session(plugin()))
}

fn invoke(script: &str) -> (Result<ActionOutcome, HostError>, Executor, PluginHost) {
    let mut h = spawn(script).unwrap();
    let mut ex = Executor::default();
    let r = h.invoke("a", &Params::new(), Duration::from_secs(5), &mut ex);
    (r, ex, h)
}

fn handshake_failures() {
    let t = Instant::now();
    assert!(matches!(spawn("no-ready"), Err(HostError::Handshake(_))));
    assert!(t.elapsed() < Duration::from_secs(4));
    assert!(matches!(
        spawn("garbage-ready"),
        Err(HostError::Handshake(_))
    ));
    assert!(matches!(spawn("huge-frame"), Err(HostError::Handshake(_))));
    assert!(matches!(spawn("protocol-2"), Err(HostError::Handshake(_))));
    assert!(matches!(
        spawn("result-before-ready"),
        Err(HostError::Handshake(_))
    ));
    assert!(matches!(
        spawn("unsandboxed"),
        Err(HostError::SandboxMissing(_))
    ));
    match spawn("exit-after-ready") {
        Err(HostError::LoadFailed { status, .. }) => {
            assert_eq!(status.and_then(|s| s.code()), Some(7))
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        spawn("fatal-on-load"),
        Err(HostError::LoadFailed { .. })
    ));
}

fn full_sandbox_can_be_required() {
    // By default a partial sandbox is accepted (only `none` is refused).
    let mut h = spawn("partial-sandbox").unwrap();
    assert_eq!(h.sandbox().enforcement, Enforcement::Partial);
    let mut ex = Executor::default();
    assert!(
        h.invoke("a", &Params::new(), Duration::from_secs(5), &mut ex)
            .is_ok()
    );
    drop(h);

    // Required full: partial and none are refused before `load`, and the
    // host is killed; a full sandbox still starts.
    let strict = |script: &str| {
        let mut cfg = config(script);
        cfg.require_full_sandbox = true;
        PluginHost::spawn(&cfg, broker().session(plugin()))
    };
    for (script, enforcement) in [
        ("partial-sandbox", Enforcement::Partial),
        ("unsandboxed", Enforcement::None),
    ] {
        match strict(script) {
            Err(HostError::SandboxMissing(r)) => assert_eq!(r.enforcement, enforcement),
            other => panic!("{script}: {other:?}"),
        }
    }
    let mut cfg = config("unsandboxed");
    cfg.require_sandbox = false;
    cfg.require_full_sandbox = true;
    assert!(matches!(
        PluginHost::spawn(&cfg, broker().session(plugin())),
        Err(HostError::SandboxMissing(_))
    ));
    let h = strict("ok").unwrap();
    assert_eq!(h.sandbox().enforcement, Enforcement::Full);
}

fn protocol_violations_kill_the_host() {
    for script in [
        "call-wrong-invocation",
        "call-out-of-order",
        "call-plugin-field",
        "call-unknown-op",
        "result-wrong-id",
    ] {
        let (r, ex, h) = invoke(script);
        assert!(
            matches!(r, Err(HostError::Protocol { .. })),
            "{script}: {r:?}"
        );
        assert_eq!(ex.executed, 0, "{script}");
        assert!(!h.is_running(), "{script}");
    }
}

/// A frame the supervisor cannot read from a host is a handshake or
/// protocol error that says what kind of problem the frame has and where,
/// never what it says (#660): the error reaches the agent's log and the
/// app.
fn malformed_frames_are_not_repeated() {
    let quiet = |what: &str, e: &HostError| {
        for shown in [e.to_string(), format!("{e:?}")] {
            assert!(!shown.contains("SYNTH-SECRET"), "{what}: {shown}");
            assert!(shown.contains("malformed frame"), "{what}: {shown}");
            assert!(shown.contains("bytes"), "{what}: {shown}");
        }
    };
    match spawn("secret-ready") {
        Err(e @ HostError::Handshake(_)) => quiet("secret-ready", &e),
        other => panic!("secret-ready: {other:?}"),
    }
    match spawn("secret-loaded") {
        Err(e @ HostError::Protocol { .. }) => quiet("secret-loaded", &e),
        other => panic!("secret-loaded: {other:?}"),
    }
    for script in [
        "secret-result-type",
        "secret-call-field",
        "secret-call-value",
    ] {
        let (r, ex, h) = invoke(script);
        match r {
            Err(e @ HostError::Protocol { .. }) => quiet(script, &e),
            other => panic!("{script}: {other:?}"),
        }
        assert_eq!(ex.executed, 0, "{script}");
        assert!(!h.is_running(), "{script}");
    }
}

fn call_flood_is_cut_off() {
    let (r, ex, _h) = invoke("call-flood");
    assert!(matches!(r, Err(HostError::Protocol { .. })), "{r:?}");
    // 256 calls were served (the broker throttled most of them), then the
    // host was killed; nothing beyond the cap was executed.
    assert!(ex.executed <= 256);
}

/// A guest given a call budget (`deckpilot.scripts`, plugin API 1.14)
/// may make that many calls, its poll budget beside them, and not one
/// more: the host answers a call past the budget itself.
fn a_call_budget_is_relayed_and_no_more() {
    let budgeted = |calls: u32, polls: Option<u32>| {
        let mut cfg = config("calls-300");
        cfg.limits.host_calls = Some(calls);
        cfg.limits.polls = polls;
        let mut h = PluginHost::spawn(&cfg, broker().session(plugin())).unwrap();
        let mut ex = Executor::default();
        let r = h.invoke("a", &Params::new(), Duration::from_secs(10), &mut ex);
        (r, h)
    };
    let (r, h) = budgeted(300, None);
    assert!(r.is_ok(), "{r:?}");
    assert!(h.is_running());
    let (r, h) = budgeted(200, Some(100));
    assert!(r.is_ok(), "{r:?}");
    assert!(h.is_running());
    let (r, h) = budgeted(299, None);
    assert!(matches!(r, Err(HostError::Protocol { .. })), "{r:?}");
    assert!(!h.is_running());
}

fn invalid_outcomes_are_replaced() {
    let (r, _, h) = invoke("invalid-outcome");
    match r.unwrap() {
        ActionOutcome::Failed { code, .. } => assert_eq!(code, "invalid-result"),
        other => panic!("{other:?}"),
    }
    assert!(h.is_running());
}

/// A compromised host's `fatal` detail is cut to `MAX_FATAL_DETAIL`
/// characters and has no control characters by the time the supervisor
/// hands it on, at load and during an action (#688).
fn hostile_fatal_details_are_capped_and_cleaned() {
    fn check(what: &str, detail: &str, shown: &str) {
        assert!(
            detail.chars().count() <= MAX_FATAL_DETAIL,
            "{what}: {} chars",
            detail.chars().count()
        );
        assert!(!detail.contains("SYNTH-SECRET"), "{what}: {detail:?}");
        assert!(!shown.contains("SYNTH-SECRET"), "{what}: {shown}");
        for c in ['\u{1b}', '\u{7}', '\n', '\r', '\u{0}', '\u{9b}', '\u{202e}'] {
            assert!(!detail.contains(c), "{what}: {c:?} in {detail:?}");
            assert!(!shown.contains(c), "{what}: {c:?} in {shown}");
        }
        assert!(detail.contains("[2J"), "{what}: {detail:?}");
        assert!(detail.contains("line break"), "{what}: {detail:?}");
        assert!(detail.ends_with("\u{017c}\u{2026}"), "{what}: {detail:?}");
    }
    match spawn("hostile-fatal-on-load") {
        Err(e @ HostError::LoadFailed { .. }) => {
            let HostError::LoadFailed { detail, .. } = &e else {
                unreachable!()
            };
            let detail = detail.strip_prefix("LoadFailed: ").expect(detail);
            check("load", detail, &e.to_string());
        }
        other => panic!("{other:?}"),
    }
    match invoke("hostile-fatal").0 {
        Err(e @ HostError::Crashed { .. }) => {
            let HostError::Crashed {
                fatal: Some((reason, detail)),
                status,
            } = &e
            else {
                panic!("{e:?}")
            };
            assert_eq!(*reason, FatalReason::Trap);
            assert_eq!(status.and_then(|s| s.code()), Some(10));
            check("invoke", detail, &e.to_string());
        }
        other => panic!("{other:?}"),
    }
}

fn crash_reports_exit_status() {
    let (r, _, _h) = invoke("exit-42");
    match r {
        Err(HostError::Crashed { status, .. }) => {
            assert_eq!(status.and_then(|s| s.code()), Some(42))
        }
        other => panic!("{other:?}"),
    }
}

fn shutdown_kills_a_host_that_ignores_it() {
    let (r, _, h) = invoke("ignore-shutdown");
    assert!(r.is_ok());
    let t = Instant::now();
    let _ = h.shutdown(Duration::from_millis(300));
    assert!(t.elapsed() < Duration::from_secs(3));
}

fn denied_requests_are_never_executed() {
    let (r, ex, _h) = invoke("denied-fetch");
    let o = r.unwrap();
    let ActionOutcome::Ok { data, .. } = o else {
        panic!()
    };
    assert_eq!(data["code"], ParamValue::String("not-permitted".into()));
    assert_eq!(ex.executed, 0);
}

fn normal_host_works() {
    let (r, _, mut h) = invoke("ok");
    assert_eq!(r.unwrap(), ActionOutcome::ok());
    let r = h.invoke(
        "b",
        &Params::new(),
        Duration::from_secs(5),
        &mut Executor::default(),
    );
    assert_eq!(r.unwrap(), ActionOutcome::ok());
    // a hung host (the fake sleeps now) is killed on timeout
    let t = Instant::now();
    let r = h.invoke(
        "c",
        &Params::new(),
        Duration::from_millis(300),
        &mut Executor::default(),
    );
    assert!(matches!(r, Err(HostError::Timeout { .. })), "{r:?}");
    assert!(t.elapsed() < Duration::from_secs(2));
    assert!(!h.is_running());
}

fn invalid_params_are_not_sent() {
    let (_, _, mut h) = invoke("ok");
    let deep: Params = serde_json::from_value(json!({"a": [[[[1]]]]})).unwrap();
    let r = h.invoke("b", &deep, Duration::from_secs(5), &mut Executor::default());
    assert!(matches!(r, Err(HostError::InvalidParams)));
    assert!(h.is_running());
}

fn aborted_invocations_get_a_grace_period_then_the_host_is_killed() {
    let mut cfg = config("slow-then-hang");
    cfg.abort_grace = Duration::from_millis(1500);
    let mut h = PluginHost::spawn(&cfg, broker().session(plugin())).unwrap();
    // Aborted at once, but the result arrives within the grace: kept.
    let abort = AbortSignal::new();
    abort.abort();
    let r = h.invoke_abortable(
        "a",
        &Params::new(),
        Duration::from_secs(5),
        &mut Executor::default(),
        Some(&abort),
    );
    assert_eq!(r.unwrap(), ActionOutcome::ok());
    assert!(h.is_running());
    drop(h);

    // A hung invocation aborted after 100 ms: killed when the grace ends,
    // long before its own timeout.
    let mut cfg = config("slow-then-hang");
    cfg.abort_grace = Duration::from_millis(300);
    let clock = ManualClock::default();
    let mut supervisor = Supervisor::new(
        cfg,
        broker(),
        plugin(),
        RestartPolicy {
            max_crashes_in_window: 1,
            ..RestartPolicy::default()
        },
        Arc::new(clock),
    );
    let mut ex = Executor::default();
    assert!(
        supervisor
            .invoke("a", &Params::new(), Duration::from_secs(5), &mut ex)
            .is_ok()
    );
    let abort = AbortSignal::new();
    let later = abort.clone();
    let raiser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        later.abort();
    });
    let t = Instant::now();
    let r = supervisor.invoke_abortable(
        "b",
        &Params::new(),
        Duration::from_secs(30),
        &mut ex,
        Some(&abort),
    );
    raiser.join().unwrap();
    assert!(
        matches!(r, Err(SupervisorError::Host(HostError::Aborted { .. }))),
        "{r:?}"
    );
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    // Not a crash: no crash loop (one crash would disable it here), no
    // backoff; the next invocation starts a new host.
    assert_eq!(supervisor.state(), SupervisorState::Idle);
    assert!(
        supervisor
            .invoke("c", &Params::new(), Duration::from_secs(5), &mut ex)
            .is_ok()
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("fake-host") {
        fake(&args[2]);
        return;
    }
    let filter = args.iter().skip(1).find(|a| !a.starts_with('-')).cloned();
    let tests: &[(&str, fn())] = &[
        ("handshake_failures", handshake_failures),
        ("full_sandbox_can_be_required", full_sandbox_can_be_required),
        (
            "protocol_violations_kill_the_host",
            protocol_violations_kill_the_host,
        ),
        (
            "malformed_frames_are_not_repeated",
            malformed_frames_are_not_repeated,
        ),
        ("call_flood_is_cut_off", call_flood_is_cut_off),
        (
            "a_call_budget_is_relayed_and_no_more",
            a_call_budget_is_relayed_and_no_more,
        ),
        (
            "invalid_outcomes_are_replaced",
            invalid_outcomes_are_replaced,
        ),
        (
            "hostile_fatal_details_are_capped_and_cleaned",
            hostile_fatal_details_are_capped_and_cleaned,
        ),
        ("crash_reports_exit_status", crash_reports_exit_status),
        (
            "shutdown_kills_a_host_that_ignores_it",
            shutdown_kills_a_host_that_ignores_it,
        ),
        (
            "denied_requests_are_never_executed",
            denied_requests_are_never_executed,
        ),
        ("normal_host_works", normal_host_works),
        ("invalid_params_are_not_sent", invalid_params_are_not_sent),
        (
            "aborted_invocations_get_a_grace_period_then_the_host_is_killed",
            aborted_invocations_get_a_grace_period_then_the_host_is_killed,
        ),
        (
            "running_calls_stop_on_abort_and_deadline",
            running_calls_stop_on_abort_and_deadline,
        ),
    ];
    let mut failed = 0;
    let mut ran = 0;
    for (name, test) in tests {
        if filter.as_deref().is_some_and(|f| !name.contains(f)) {
            continue;
        }
        ran += 1;
        let ok = catch_unwind(AssertUnwindSafe(test)).is_ok();
        println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
        failed += usize::from(!ok);
    }
    println!(
        "\ntest result: {}. {} passed; {failed} failed",
        if failed == 0 { "ok" } else { "FAILED" },
        ran - failed
    );
    if failed > 0 {
        std::process::exit(1);
    }
}
