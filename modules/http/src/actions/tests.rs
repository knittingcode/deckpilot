//! Requests go to a small server on 127.0.0.1 started by the test; no
//! other host is contacted.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deckpilot_core::{
    ActionParameters, CancellationToken, CredentialId, ExecutionContext, ExecutionControl,
    MachineConfig, MemoryCredentials, Os, ParameterValue, Profile, Progress, Secret,
};

use super::*;

/// Request heads the server received.
type Seen = Arc<Mutex<Vec<String>>>;

struct Server {
    port: u16,
    seen: Seen,
    /// Stops the server when the test ends.
    _acceptor: local::Acceptor,
}

fn respond(mut stream: TcpStream, seen: &Seen, port: u16) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        head.push_str(&line);
    }
    let length = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    head.push_str(&String::from_utf8_lossy(&body));
    seen.lock().unwrap().push(head.clone());
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let path = path.split('?').next().unwrap_or("/").to_owned();
    let (status, headers, body): (&str, Vec<String>, Vec<u8>) = match path.as_str() {
        "/json" => (
            "200 OK",
            vec![
                "Content-Type: application/json".into(),
                "Set-Cookie: session=abc123".into(),
            ],
            br#"{"data":[{"id":7,"name":"Shop"}]}"#.to_vec(),
        ),
        "/health" => (
            "200 OK",
            vec!["Content-Type: text/plain".into()],
            b"status: ok".to_vec(),
        ),
        "/fail" => ("500 Internal Server Error", Vec::new(), b"boom".to_vec()),
        "/same" => ("302 Found", vec!["Location: /json".into()], Vec::new()),
        "/other" => (
            "302 Found",
            vec![format!("Location: http://localhost:{port}/json")],
            Vec::new(),
        ),
        "/loop" => ("302 Found", vec!["Location: /loop".into()], Vec::new()),
        "/signed" => (
            "302 Found",
            vec![
                "Location: /next?code=SYNTH-SECRET-CODE".into(),
                "Content-Location: https://cdn.example.test/SYNTH-SECRET-PRESIGNED?sig=x".into(),
                "Link: <https://cdn.example.test/SYNTH-SECRET-LINK>; rel=\"next\", </SYNTH-SECRET-REL>; rel=\"prev\"".into(),
                "Refresh: 0; url=https://cdn.example.test/SYNTH-SECRET-REFRESH".into(),
                "X-Request-Id: 42".into(),
                "X-Redirect-To: /after?code=SYNTH-SECRET-XREDIRECT".into(),
                "X-Upstream: via https://up.example.test:8443/SYNTH-SECRET-UPSTREAM?t=1 (cached)"
                    .into(),
                "X-Original-URL: https://cdn.example.test/SYNTH-SECRET-ORIGINAL".into(),
                "Server: example/1.0 (+/docs)".into(),
            ],
            Vec::new(),
        ),
        "/big" => (
            "200 OK",
            vec!["Content-Type: text/plain".into()],
            vec![b'x'; 2 * 1024 * 1024],
        ),
        "/slow" => {
            std::thread::sleep(Duration::from_secs(5));
            ("200 OK", Vec::new(), b"late".to_vec())
        }
        _ => ("404 Not Found", Vec::new(), b"missing".to_vec()),
    };
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for header in headers {
        response.push_str(&header);
        response.push_str("\r\n");
    }
    response.push_str("\r\n");
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(&body);
}

/// Local stand-in servers that stop with the test: the listener is closed
/// when the [`local::Acceptor`] is dropped, at most a few connections are
/// served at once, and binding retries the short-lived errors of a busy
/// machine (Windows runs out of ephemeral ports or socket buffers for a
/// moment: WSAENOBUFS, WSAEADDRINUSE).
mod local {
    use std::io;
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread::JoinHandle;
    use std::time::Duration;

    /// Connections served at the same time; more wait to be accepted.
    const MAX_CONNECTIONS: usize = 16;
    /// How often the accept loop looks for a connection or the stop.
    const POLL: Duration = Duration::from_millis(2);
    const BIND_ATTEMPTS: u32 = 8;

    /// An error that goes away once ports or buffers are freed again.
    fn transient(error: &io::Error) -> bool {
        const NO_BUFFERS: i32 = if cfg!(windows) {
            10_055 // WSAENOBUFS
        } else if cfg!(target_os = "linux") {
            105 // ENOBUFS
        } else {
            55 // ENOBUFS (macOS, BSD)
        };
        matches!(
            error.kind(),
            io::ErrorKind::AddrInUse | io::ErrorKind::AddrNotAvailable
        ) || error.raw_os_error() == Some(NO_BUFFERS)
    }

    /// A listener on a free port of 127.0.0.1, retrying transient errors
    /// with a growing pause.
    pub fn bind() -> TcpListener {
        let mut pause = Duration::from_millis(50);
        for _ in 1..BIND_ATTEMPTS {
            match TcpListener::bind("127.0.0.1:0") {
                Ok(listener) => return listener,
                Err(error) if transient(&error) => {
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(Duration::from_secs(1));
                }
                Err(error) => panic!("binding 127.0.0.1 failed: {error}"),
            }
        }
        TcpListener::bind("127.0.0.1:0").expect("binding 127.0.0.1")
    }

    /// Accepts connections on its own thread and serves each with
    /// `serve` (given the port) on a thread of its own until dropped.
    pub struct Acceptor {
        pub port: u16,
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Acceptor {
        pub fn start(serve: impl Fn(TcpStream, u16) + Send + Sync + 'static) -> Self {
            let listener = bind();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let flag = stop.clone();
            let serve = Arc::new(serve);
            let thread = std::thread::spawn(move || {
                let active = Arc::new(AtomicUsize::new(0));
                while !flag.load(Ordering::SeqCst) {
                    let Ok((stream, _)) = listener.accept() else {
                        // Nothing waiting, or a failed accept.
                        std::thread::sleep(POLL);
                        continue;
                    };
                    // Accepted sockets may inherit non-blocking mode.
                    let _ = stream.set_nonblocking(false);
                    while active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                        std::thread::sleep(POLL);
                    }
                    active.fetch_add(1, Ordering::SeqCst);
                    let done = Done(active.clone());
                    let serve = serve.clone();
                    std::thread::spawn(move || {
                        let _done = done;
                        serve(stream, port);
                    });
                }
                // The listener closes here.
            });
            Self {
                port,
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for Acceptor {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// Counts a connection as finished, even when serving it panicked.
    struct Done(Arc<AtomicUsize>);

    impl Drop for Done {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

fn server() -> Server {
    let seen: Seen = Arc::default();
    let shared = seen.clone();
    let acceptor = local::Acceptor::start(move |stream, port| respond(stream, &shared, port));
    Server {
        port: acceptor.port,
        seen,
        _acceptor: acceptor,
    }
}

impl Server {
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

struct Fixture {
    profile: Profile,
    machine: MachineConfig,
    credentials: MemoryCredentials,
}

fn fixture() -> Fixture {
    Fixture {
        profile: Profile::new("Work"),
        machine: MachineConfig::new(Os::current()),
        credentials: MemoryCredentials::new()
            .with(
                CredentialId::new("api.token").unwrap(),
                Secret::new("s3cret-token"),
            )
            .with(
                CredentialId::new("api.basic").unwrap(),
                Secret::new("bob:pa55"),
            ),
    }
}

impl Fixture {
    fn context(&self) -> ExecutionContext<'_> {
        ExecutionContext::new(&self.profile, None, &self.machine)
            .with_credentials(&self.credentials)
    }
}

fn local_settings(hosts: &[&str]) -> Arc<HttpSettings> {
    Arc::new(crate::settings(&ActionParameters::new().with(
        crate::PRIVATE_HOSTS,
        ParameterValue::Text(hosts.join("\n")),
    )))
}

fn handler(kind: &str, settings: &Arc<HttpSettings>) -> Box<dyn ActionHandler> {
    handlers(settings)
        .into_iter()
        .find(|h| h.definition().id.as_str() == kind)
        .unwrap()
}

fn run_with(
    kind: &str,
    settings: &Arc<HttpSettings>,
    parameters: &ActionParameters,
    context: &ExecutionContext<'_>,
) -> ActionResult {
    let handler = handler(kind, settings);
    let normalized = handler.definition().normalize(parameters).unwrap();
    handler.execute(&normalized, context)
}

fn get(url: &str) -> ActionParameters {
    ActionParameters::new().with("url", ParameterValue::Text(url.into()))
}

fn text(value: &str) -> ParameterValue {
    ParameterValue::Text(value.into())
}

#[test]
fn the_contract_of_both_actions() {
    let settings = local_settings(&[]);
    let request = handler(REQUEST, &settings);
    let node = &request.definition().node;
    assert_eq!(node.effect, ActionEffect::Modifies);
    assert!(node.cancellable && !node.retry_safe);
    let sensitive: Vec<_> = node
        .outputs
        .iter()
        .filter(|o| o.sensitive)
        .map(|o| o.key.as_str())
        .collect();
    assert_eq!(sensitive, ["body", "value"]);
    let health = handler(HEALTH_CHECK, &settings);
    assert_eq!(health.definition().node.effect, ActionEffect::ReadOnly);
    assert!(health.definition().node.retry_safe);
}

#[test]
fn private_addresses_are_refused_unless_allowed() {
    let server = server();
    let fixture = fixture();
    let strict = Arc::new(crate::settings(&ActionParameters::new()));
    let refused = run_with(
        REQUEST,
        &strict,
        &get(&server.url("/json")),
        &fixture.context(),
    );
    assert_eq!(
        refused.code.as_deref(),
        Some(codes::BLOCKED_ADDRESS),
        "{}",
        refused.message
    );
    for host in ["localhost", "169.254.169.254", "[::1]", "10.0.0.1"] {
        let url = format!("http://{host}:{}/json", server.port);
        let result = run_with(REQUEST, &strict, &get(&url), &fixture.context());
        assert_eq!(
            result.code.as_deref(),
            Some(codes::BLOCKED_ADDRESS),
            "{host}: {}",
            result.message
        );
    }
    assert_eq!(
        server.seen(),
        Vec::<String>::new(),
        "nothing reached the server"
    );

    let allowed = run_with(
        REQUEST,
        &local_settings(&["127.0.0.1"]),
        &get(&server.url("/json")),
        &fixture.context(),
    );
    assert!(allowed.is_success(), "{}", allowed.message);
}

#[test]
fn json_responses_with_typed_outputs() {
    let server = server();
    let fixture = fixture();
    let result = run_with(
        REQUEST,
        &local_settings(&["127.0.0.1"]),
        &get(&server.url("/json"))
            .with("query", text("page=2\nq=a b&c"))
            .with("headers", text("Accept: application/json"))
            .with("extract", text("/data/0/name")),
        &fixture.context(),
    );
    assert!(result.is_success(), "{}", result.message);
    assert_eq!(result.data["status"], "200");
    assert_eq!(result.data["ok"], "true");
    assert_eq!(result.data["contentType"], "application/json");
    assert_eq!(result.data["value"], "Shop");
    assert!(result.data["body"].contains("\"id\":7"));
    // Cookies are never shown.
    assert!(
        result.data["headers"].contains("set-cookie: [redacted]"),
        "{}",
        result.data["headers"]
    );
    assert!(!result.data["headers"].contains("abc123"));
    let request = server.seen().pop().unwrap();
    assert!(
        request.starts_with("GET /json?page=2&q=a+b%26c "),
        "{request}"
    );
    assert!(request.to_lowercase().contains("accept: application/json"));
    // Neither the path nor the query is part of what is kept: the output
    // is the final origin, a URL a later node can still use.
    assert_eq!(result.data["url"], server.url(""));
    assert!(!result.message.contains("page=2"));
}

#[test]
fn bodies_methods_and_status_codes() {
    let server = server();
    let fixture = fixture();
    let settings = local_settings(&["127.0.0.1"]);
    let posted = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/json"))
            .with("method", ParameterValue::Choice("POST".into()))
            .with("body", text(r#"{"name":"x"}"#)),
        &fixture.context(),
    );
    assert!(posted.is_success(), "{}", posted.message);
    let request = server.seen().pop().unwrap();
    assert!(request.starts_with("POST /json"));
    assert!(
        request
            .to_lowercase()
            .contains("content-type: application/json")
    );
    assert!(request.ends_with(r#"{"name":"x"}"#));

    let invalid = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/json")).with("body", text("{nope")),
        &fixture.context(),
    );
    assert_eq!(invalid.code.as_deref(), Some(codes::INVALID_BODY));
    for method in ["PUT", "PATCH", "DELETE"] {
        let result = run_with(
            REQUEST,
            &settings,
            &get(&server.url("/json")).with("method", ParameterValue::Choice(method.into())),
            &fixture.context(),
        );
        assert!(result.is_success(), "{method}");
        assert!(server.seen().pop().unwrap().starts_with(method));
    }

    let failed = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/fail")),
        &fixture.context(),
    );
    assert_eq!(failed.code.as_deref(), Some(codes::HTTP_STATUS));
    let tolerated = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/fail")).with("failOnHttpError", ParameterValue::Boolean(false)),
        &fixture.context(),
    );
    assert!(tolerated.is_success());
    assert_eq!(tolerated.data["ok"], "false");
}

#[test]
fn credentials_are_sent_but_never_shown() {
    let server = server();
    let fixture = fixture();
    let settings = local_settings(&["127.0.0.1"]);
    let bearer = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/json")).with("credential", text("api.token")),
        &fixture.context(),
    );
    assert!(bearer.is_success(), "{}", bearer.message);
    assert!(
        server
            .seen()
            .pop()
            .unwrap()
            .contains("authorization: Bearer s3cret-token")
    );
    let header = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/json"))
            .with("credential", text("api.token"))
            .with("authScheme", ParameterValue::Choice("header".into())),
        &fixture.context(),
    );
    assert!(header.is_success());
    assert!(
        server
            .seen()
            .pop()
            .unwrap()
            .to_lowercase()
            .contains("x-api-key: s3cret-token")
    );
    let basic = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/json"))
            .with("credential", text("api.basic"))
            .with("authScheme", ParameterValue::Choice("basic".into())),
        &fixture.context(),
    );
    assert!(basic.is_success());
    // base64("bob:pa55")
    assert!(server.seen().pop().unwrap().contains("Basic Ym9iOnBhNTU="));
    let query = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/json"))
            .with("credential", text("api.token"))
            .with("authScheme", ParameterValue::Choice("query".into())),
        &fixture.context(),
    );
    assert!(
        server
            .seen()
            .pop()
            .unwrap()
            .contains("api_key=s3cret-token")
    );
    for result in [&bearer, &header, &basic, &query] {
        let shown = serde_json::to_string(result).unwrap();
        assert!(
            !shown.contains("s3cret-token") && !shown.contains("pa55"),
            "{shown}"
        );
    }

    let missing = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/json")).with("credential", text("unknown")),
        &fixture.context(),
    );
    assert_eq!(missing.code.as_deref(), Some("credential-missing"));

    // Secrets cannot be written into the workflow itself.
    let handler = handler(REQUEST, &settings);
    let written = get(&server.url("/json")).with("headers", text("Authorization: Bearer abc"));
    assert_eq!(handler.check(&written, &fixture.profile).len(), 1);
    // The schema refuses it when the action is saved...
    let refused = handler.definition().normalize(&written).unwrap_err();
    assert!(
        refused[0].to_string().contains("stored credential"),
        "{refused:?}"
    );
    // ...and the action refuses it at run time should it get there anyway.
    let result = handler.execute(&written, &fixture.context());
    assert_eq!(result.code.as_deref(), Some(codes::SENSITIVE_HEADER));
    let in_url = get(&format!("http://bob:pw@127.0.0.1:{}/json", server.port));
    assert_eq!(
        run_with(REQUEST, &settings, &in_url, &fixture.context())
            .code
            .as_deref(),
        Some(codes::CREDENTIALS_IN_URL)
    );
}

/// A secret pasted where a credential's name, a query line or a header
/// name belongs is refused without being repeated (#636), when saved and
/// when run.
#[test]
fn a_pasted_secret_is_refused_without_being_repeated() {
    let server = server();
    let fixture = fixture();
    let settings = local_settings(&["127.0.0.1"]);
    let handler = handler(REQUEST, &settings);
    for written in [
        get(&server.url("/json")).with("credential", text("ghp_hunter2 pasted")),
        get(&server.url("/json")).with("query", text("a=1\ntoken hunter2")),
        get(&server.url("/json")).with("headers", text("X-Api-Key-hunter2: 1")),
    ] {
        let problems = handler.check(&written, &fixture.profile);
        assert!(!problems.is_empty(), "{written:?}");
        let result = handler.execute(&written, &fixture.context());
        assert!(!result.is_success(), "{result:?}");
        let shown = format!("{problems:?} {result:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
    }
}

#[test]
fn redirects_are_checked_at_every_hop() {
    let server = server();
    let fixture = fixture();
    let settings = local_settings(&["127.0.0.1"]);
    let same = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/same")).with("credential", text("api.token")),
        &fixture.context(),
    );
    assert!(same.is_success(), "{}", same.message);
    assert_eq!(same.data["redirects"], "1");
    assert!(
        server.seen().pop().unwrap().contains("Bearer s3cret-token"),
        "same origin keeps it"
    );

    // Another host: not on the allowed list, so it is refused.
    let other = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/other")),
        &fixture.context(),
    );
    assert_eq!(
        other.code.as_deref(),
        Some(codes::BLOCKED_ADDRESS),
        "{}",
        other.message
    );
    // Allowed, but the credential stays with its origin.
    let both = local_settings(&["127.0.0.1", "localhost"]);
    let other = run_with(
        REQUEST,
        &both,
        &get(&server.url("/other")).with("credential", text("api.token")),
        &fixture.context(),
    );
    assert!(other.is_success(), "{}", other.message);
    let followed = server.seen().pop().unwrap();
    assert!(
        followed.to_lowercase().contains("host: localhost"),
        "{followed}"
    );
    assert!(!followed.contains("s3cret-token"), "{followed}");

    let looping = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/loop")),
        &fixture.context(),
    );
    assert_eq!(looping.code.as_deref(), Some(codes::TOO_MANY_REDIRECTS));
    let unfollowed = run_with(
        REQUEST,
        &settings,
        &get(&server.url("/same")).with("followRedirects", ParameterValue::Boolean(false)),
        &fixture.context(),
    );
    assert_eq!(unfollowed.data["status"], "302");
}

#[test]
fn responses_are_bounded_and_requests_timed() {
    let server = server();
    let fixture = fixture();
    let small = Arc::new(crate::settings(
        &ActionParameters::new()
            .with(crate::PRIVATE_HOSTS, text("127.0.0.1"))
            .with(crate::MAX_RESPONSE_KB, ParameterValue::Integer(1)),
    ));
    let big = run_with(
        REQUEST,
        &small,
        &get(&server.url("/big")),
        &fixture.context(),
    );
    assert!(big.is_success(), "{}", big.message);
    assert_eq!(big.data["size"], "1024");
    assert_eq!(big.data["truncated"], "true");

    let begun = Instant::now();
    let slow = run_with(
        REQUEST,
        &small,
        &get(&server.url("/slow")).with("timeoutSeconds", ParameterValue::Integer(1)),
        &fixture.context(),
    );
    assert_eq!(slow.code.as_deref(), Some("timed-out"), "{}", slow.message);
    assert!(begun.elapsed() < Duration::from_secs(4));

    let token = CancellationToken::new();
    let progress = |_: Progress| {};
    let control = ExecutionControl::new(&token, &progress);
    let context = fixture.context().with_control(&control);
    let canceller = {
        let token = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            token.cancel();
        })
    };
    let begun = Instant::now();
    let stopped = run_with(REQUEST, &small, &get(&server.url("/slow")), &context);
    canceller.join().unwrap();
    assert_eq!(
        stopped.code.as_deref(),
        Some("cancelled"),
        "{}",
        stopped.message
    );
    assert!(begun.elapsed() < Duration::from_secs(3));
}

#[test]
fn health_checks() {
    let server = server();
    let fixture = fixture();
    let settings = local_settings(&["127.0.0.1"]);
    let healthy = run_with(
        HEALTH_CHECK,
        &settings,
        &get(&server.url("/health")).with("contains", text("ok")),
        &fixture.context(),
    );
    assert!(healthy.is_success(), "{}", healthy.message);
    assert_eq!(healthy.data["healthy"], "true");
    assert_eq!(healthy.data["status"], "200");

    let wrong = run_with(
        HEALTH_CHECK,
        &settings,
        &get(&server.url("/fail")),
        &fixture.context(),
    );
    assert_eq!(wrong.code.as_deref(), Some(codes::UNHEALTHY));
    let reported = run_with(
        HEALTH_CHECK,
        &settings,
        &get(&server.url("/health"))
            .with("contains", text("degraded"))
            .with("failWhenUnhealthy", ParameterValue::Boolean(false)),
        &fixture.context(),
    );
    assert!(reported.is_success());
    assert_eq!(reported.data["healthy"], "false");
    assert!(reported.data["reason"].contains("degraded"));

    // Nothing listens on port 9 of this computer.
    let down = run_with(
        HEALTH_CHECK,
        &settings,
        &get("http://127.0.0.1:9/").with("failWhenUnhealthy", ParameterValue::Boolean(false)),
        &fixture.context(),
    );
    assert_eq!(down.data["healthy"], "false", "{}", down.message);

    assert_eq!(status_matches("2xx", 204), Some(true));
    assert_eq!(status_matches("200,204", 204), Some(true));
    assert_eq!(status_matches("300-399", 301), Some(true));
    assert_eq!(status_matches("200", 500), Some(false));
    assert_eq!(status_matches("ok", 200), None);
}

#[test]
fn the_network_capability_is_required() {
    let server = server();
    let fixture = fixture();
    let granted = std::collections::BTreeSet::from([Capability::Credentials]);
    let context = fixture.context().restricted(&granted);
    let denied = run_with(
        REQUEST,
        &local_settings(&["127.0.0.1"]),
        &get(&server.url("/json")),
        &context,
    );
    assert_eq!(denied.code.as_deref(), Some("not-permitted"));
    let none = std::collections::BTreeSet::from([Capability::Network]);
    let context = fixture.context().restricted(&none);
    let no_credentials = run_with(
        REQUEST,
        &local_settings(&["127.0.0.1"]),
        &get(&server.url("/json")).with("credential", text("api.token")),
        &context,
    );
    assert_eq!(no_credentials.code.as_deref(), Some("not-permitted"));
}

/// A webhook carries its token in the path: the message, the `url`
/// output, a health check's message and a refusal name only the scheme,
/// host and port (#661). The request still goes to the whole URL.
#[test]
fn path_secrets_are_sent_but_never_shown() {
    let server = server();
    let fixture = fixture();
    let settings = local_settings(&["127.0.0.1"]);
    let path = "/services/T000/B000/SYNTH-SECRET-WEBHOOK-TOKEN";
    let shown = format!("http://127.0.0.1:{}/…", server.port);
    let leaks = |result: &ActionResult| {
        format!("{} {:?}", result.message, result.data).contains("SYNTH-SECRET")
    };

    let posted = run_with(
        REQUEST,
        &settings,
        &get(&server.url(&format!("{path}?k=SYNTH-SECRET-QUERY")))
            .with("method", ParameterValue::Choice("POST".into())),
        &fixture.context(),
    );
    assert_eq!(posted.code.as_deref(), Some(codes::HTTP_STATUS));
    assert!(!leaks(&posted), "{} {:?}", posted.message, posted.data);
    assert!(
        posted.message.starts_with(&format!("POST {shown}: 404")),
        "{}",
        posted.message
    );
    assert_eq!(posted.data["url"], server.url(""));
    let request = server.seen().pop().unwrap();
    assert!(
        request.starts_with(&format!("POST {path}?k=SYNTH-SECRET-QUERY ")),
        "{request}"
    );

    let health = run_with(
        HEALTH_CHECK,
        &settings,
        &get(&server.url(path)),
        &fixture.context(),
    );
    assert_eq!(health.code.as_deref(), Some(codes::UNHEALTHY));
    // The check still asked for the whole path.
    let request = server.seen().pop().unwrap();
    assert!(request.starts_with(&format!("GET {path} ")), "{request}");
    assert!(!leaks(&health), "{} {:?}", health.message, health.data);
    assert!(
        health
            .message
            .starts_with(&format!("{shown} is not healthy")),
        "{}",
        health.message
    );

    // Credentials over plain http to another computer are refused, the
    // URL named without its path.
    let insecure = run_with(
        REQUEST,
        &local_settings(&["10.255.255.1"]),
        &get(&format!("http://10.255.255.1{path}")).with("credential", text("api.token")),
        &fixture.context(),
    );
    assert_eq!(insecure.code.as_deref(), Some(codes::INSECURE_CREDENTIALS));
    assert!(!leaks(&insecure), "{}", insecure.message);
}

/// URL-valued response headers (`Location`, `Content-Location`, `Link`,
/// `Refresh`) are kept like any URL shown: scheme, host and port only. A
/// presigned link or an OAuth code travels in them (#661). So are a
/// relative URL in another header named as one (`X-Redirect-To`) and an
/// absolute URL in any header (#692).
#[test]
fn url_headers_are_kept_without_path_or_query() {
    let server = server();
    let fixture = fixture();
    let result = run_with(
        REQUEST,
        &local_settings(&["127.0.0.1"]),
        &get(&server.url("/signed")).with("followRedirects", ParameterValue::Boolean(false)),
        &fixture.context(),
    );
    assert!(result.is_success(), "{}", result.message);
    let headers = &result.data["headers"];
    assert!(!headers.contains("SYNTH-SECRET"), "{headers}");
    let local = server.url("/…");
    for line in [
        format!("location: {local}"),
        "content-location: https://cdn.example.test/…".to_owned(),
        format!("link: <https://cdn.example.test/…>; rel=\"next\", <{local}>; rel=\"prev\""),
        "refresh: 0; url=https://cdn.example.test/…".to_owned(),
        "x-request-id: 42".to_owned(),
        // #692: a relative URL in a header named as one, and an absolute
        // URL in any header; other values as they are.
        format!("x-redirect-to: {local}"),
        "x-upstream: via https://up.example.test:8443/… (cached)".to_owned(),
        "x-original-url: https://cdn.example.test/…".to_owned(),
        "server: example/1.0 (+/docs)".to_owned(),
    ] {
        assert!(headers.lines().any(|l| l == line), "{line} in {headers}");
    }
}

/// Absolute URLs anywhere in a header's value are shown by scheme, host
/// and port; one that does not parse is redacted; text that only looks
/// like a scheme is left alone (#692).
#[test]
fn absolute_urls_in_any_header_are_shown_by_their_site() {
    for (value, shown) in [
        ("plain value", "plain value"),
        (
            "a https://h.example.test/SYNTH-SECRET-A?x=1 b",
            "a https://h.example.test/… b",
        ),
        (
            "<https://h.example.test/SYNTH-SECRET-B>, \"http://127.0.0.1:81/SYNTH-SECRET-C\"",
            "<https://h.example.test/…>, \"http://127.0.0.1:81/…\"",
        ),
        ("x https://[bad/SYNTH-SECRET-D", "x [redacted]"),
        ("1://not-a-scheme", "1://not-a-scheme"),
        // Characters of more than one byte before and around a URL.
        (
            "ż→https://h.example.test/SYNTH-SECRET-E ö",
            "ż→https://h.example.test/… ö",
        ),
        (
            "żhttps://h.example.test/SYNTH-SECRET-F",
            "żhttps://h.example.test/…",
        ),
    ] {
        assert_eq!(absolute_urls_shown(value), shown, "{value}");
    }
    // A header named as a URL: a relative reference, with or without a
    // leading `/`, is resolved and shown by its site; a count is not.
    let base = reqwest::Url::parse("https://api.example.test/v1/items").unwrap();
    for (name, value, shown) in [
        (
            "X-Redirect-To",
            "next?code=SYNTH-SECRET-G",
            "https://api.example.test/…",
        ),
        (
            "X-Next-Url",
            "../page#SYNTH-SECRET-H",
            "https://api.example.test/…",
        ),
        ("X-Link-Count", "3", "3"),
        ("X-Request-Id", "abc/SYNTH-def", "abc/SYNTH-def"),
    ] {
        assert_eq!(shown_header(name, value, &base), shown, "{name}: {value}");
    }
}
