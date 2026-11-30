//! Agent lifecycle: starting over what a crashed agent left behind, a
//! restart that begins before the previous agent has fully stopped, and two
//! agents started at once over a killed agent's leftovers.

mod support;

use std::time::{Duration, Instant};

use deckpilot_agent::InstanceLock;
use deckpilot_device::mock::MockBackend;
use deckpilot_ipc::framing::{read_message, write_message};
use deckpilot_ipc::{
    AgentClient, AgentPaths, ClientError, ClientKind, ClientMessage, ErrorCode, PROTOCOL_VERSION,
    ServerMessage, SharedStream, token,
};
use support::{TempDir, TestAgent, create_database};
use tokio::io::BufReader;

fn data_dir(dir: &TempDir) -> AgentPaths {
    let paths = AgentPaths::in_dir(dir.path().join("data"));
    paths.create_dirs().unwrap();
    paths
}

/// Sends a `hello` with `secret` and returns the agent's answer.
async fn hello(paths: &AgentPaths, secret: &str) -> ServerMessage {
    let stream = SharedStream::new(paths.endpoint().connect().await.unwrap());
    let mut reader = BufReader::new(stream.clone());
    let mut writer = stream;
    write_message(
        &mut writer,
        &ClientMessage::Hello {
            protocol: PROTOCOL_VERSION,
            token: secret.to_owned(),
            client: ClientKind::Other,
        },
    )
    .await
    .unwrap();
    read_message::<_, ServerMessage>(&mut reader)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_starts_over_the_leftovers_of_a_crashed_one() {
    let dir = TempDir::new("deckpilot-lifecycle-crash");
    let paths = data_dir(&dir);
    let key = create_database(&paths);

    // What a killed agent leaves: its token, the lock file (the OS lock went
    // with the process) and, on Unix, a socket file nobody listens on.
    let stale = token::create(&paths.token_file).unwrap();
    std::fs::write(&paths.lock_file, b"").unwrap();
    #[cfg(unix)]
    {
        drop(paths.endpoint().listen().unwrap());
        let socket = std::os::unix::net::UnixListener::bind(paths.endpoint().display()).unwrap();
        drop(socket);
        assert!(std::path::Path::new(&paths.endpoint().display()).exists());
    }
    // Clients see no agent rather than an error.
    assert!(matches!(
        AgentClient::connect(&paths, ClientKind::Desktop).await,
        Err(ClientError::NotRunning)
    ));

    let agent = TestAgent::start(&paths, &key, &MockBackend::new(), None);
    let status = agent.status().await;
    assert_eq!(status.version, env!("CARGO_PKG_VERSION"));
    let fresh = token::read(&paths.token_file).unwrap();
    assert_ne!(fresh, stale, "a new token replaces the stale one");
    // The token of the crashed agent no longer grants access.
    match hello(&paths, &stale).await {
        ServerMessage::Error { error, .. } => assert_eq!(error.code, ErrorCode::Unauthorized),
        other => panic!("stale token accepted: {other:?}"),
    }
    assert!(matches!(
        hello(&paths, &fresh).await,
        ServerMessage::Welcome { .. }
    ));
    agent.shutdown().await;
    assert!(!paths.token_file.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_waits_for_the_previous_agent_to_finish_stopping() {
    let dir = TempDir::new("deckpilot-lifecycle-restart");
    let paths = data_dir(&dir);
    let key = create_database(&paths);
    let agent = TestAgent::start(&paths, &key, &MockBackend::new(), None);
    agent.shutdown().await;

    // The previous agent's endpoint is closed, but it still holds the lock
    // for a moment while it finishes. Taken waiting, not with `acquire`: the
    // test agent's lock is released when `shutdown` returns, but another
    // test of this binary that spawns an agent process at that moment
    // briefly shares every open descriptor, the lock's among them (between
    // fork and exec), and a flock lasts until its last descriptor closes.
    let stopping =
        InstanceLock::acquire_waiting(&paths.lock_file, deckpilot_agent::STARTUP_LOCK_WAIT)
            .expect("the test agent has let go of the lock");
    assert!(matches!(
        AgentClient::connect(&paths, ClientKind::Desktop).await,
        Err(ClientError::NotRunning)
    ));
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        drop(stopping);
    });
    let started = Instant::now();
    let lock = InstanceLock::acquire_waiting(&paths.lock_file, deckpilot_agent::STARTUP_LOCK_WAIT)
        .expect("the next agent starts once the previous one has stopped");
    assert!(started.elapsed() >= Duration::from_millis(300));
    release.join().unwrap();
    drop(lock);

    let agent = TestAgent::start(&paths, &key, &MockBackend::new(), None);
    agent.status().await;
    agent.shutdown().await;
}

/// The real agent executable, headless with a simulated MK.2, no USB and no
/// plugins, on the data directory of `paths`.
fn spawn_agent(dir: &TempDir, paths: &AgentPaths) -> std::process::Child {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.path().join("stderr.log"))
        .unwrap();
    std::process::Command::new(env!("CARGO_BIN_EXE_deckpilot-agent"))
        .args([
            "--headless",
            "--no-usb",
            "--mock-devices",
            "mk2",
            "--disable-plugins",
        ])
        .env("DECKPILOT_DATA_DIR", &paths.data_dir)
        .env_remove("DECKPILOT_TEST_AGENT_ARGS")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log)
        .spawn()
        .expect("the agent starts")
}

/// The pid of the agent that answers, once one does.
async fn answering_pid(paths: &AgentPaths) -> u32 {
    let deadline = Instant::now() + support::TIMEOUT;
    loop {
        if let Ok(mut client) = AgentClient::connect(paths, ClientKind::Other).await
            && let Ok(deckpilot_ipc::Response::Status { status }) =
                client.request(deckpilot_ipc::Request::GetStatus).await
        {
            return status.pid;
        }
        assert!(Instant::now() < deadline, "no agent answered");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn wait_for_exit(child: &mut std::process::Child) -> std::process::ExitStatus {
    let deadline = Instant::now() + support::TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "the agent did not exit");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// What the configuration app's restart of a crashed agent relies on
/// (`apps/desktop/src-tauri/src/supervisor.rs`): an agent killed without
/// warning leaves a lock file, its socket file (Unix) and its token, but
/// the OS lock went with it, so the dead owner is detected at once; and two
/// agents started over those leftovers at the same time (a restart racing
/// an autostart, say) make exactly one running agent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_killed_agents_leftovers_let_exactly_one_next_agent_run() {
    let dir = TempDir::new("deckpilot-lifecycle-killed");
    let paths = data_dir(&dir);
    // Password-protected: the agents stay locked and never ask the system's
    // credential store for a key.
    create_database(&paths);

    let mut first = spawn_agent(&dir, &paths);
    assert_eq!(answering_pid(&paths).await, first.id());
    let stale = token::read(&paths.token_file).unwrap();
    // SIGKILL on Unix, TerminateProcess on Windows: no clean-up at all.
    first.kill().unwrap();
    let killed = wait_for_exit(&mut first);
    assert!(!killed.success(), "{killed:?}");

    // The leftovers are there, and the dead owner is detected: the lock is
    // free, and nobody answers on the stale endpoint.
    assert!(paths.lock_file.exists());
    assert!(paths.token_file.exists());
    #[cfg(unix)]
    assert!(std::path::Path::new(&paths.endpoint().display()).exists());
    assert!(InstanceLock::is_free(&paths.lock_file).unwrap());
    assert!(matches!(
        AgentClient::connect(&paths, ClientKind::Desktop).await,
        Err(ClientError::NotRunning)
    ));

    // Two agents at once: one takes the lock and replaces the stale socket
    // and token, the other finds it running and leaves with exit code 0.
    let a = spawn_agent(&dir, &paths);
    let b = spawn_agent(&dir, &paths);
    let running = answering_pid(&paths).await;
    let (mut survivor, mut other) = if running == a.id() {
        (a, b)
    } else {
        assert_eq!(running, b.id(), "the agent that answers is one of the two");
        (b, a)
    };
    let left = wait_for_exit(&mut other);
    assert_eq!(left.code(), Some(0), "the second agent leaves: {left:?}");
    assert_eq!(
        survivor.try_wait().unwrap(),
        None,
        "one agent keeps running"
    );
    assert!(!InstanceLock::is_free(&paths.lock_file).unwrap());
    assert_ne!(token::read(&paths.token_file).unwrap(), stale);
    match hello(&paths, &stale).await {
        ServerMessage::Error { error, .. } => assert_eq!(error.code, ErrorCode::Unauthorized),
        other => panic!("the killed agent's token was accepted: {other:?}"),
    }

    let mut client = AgentClient::connect(&paths, ClientKind::Other)
        .await
        .unwrap();
    client
        .request(deckpilot_ipc::Request::Shutdown)
        .await
        .unwrap();
    drop(client);
    let stopped = wait_for_exit(&mut survivor);
    assert_eq!(stopped.code(), Some(0), "{stopped:?}");
    assert!(InstanceLock::is_free(&paths.lock_file).unwrap());
}

/// The tray status (DP-TRAY-01, protocol 22): an agent without a tray (as
/// a library here, as with `--headless`) says so, and what the tray
/// reports reaches `getStatus` and a `state` event.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_status_says_whether_the_tray_is_shown() {
    use deckpilot_agent::TrayCommand;
    use deckpilot_ipc::{AgentEvent, TrayState};

    let dir = TempDir::new("deckpilot-lifecycle-tray");
    let paths = data_dir(&dir);
    let key = create_database(&paths);
    let agent = TestAgent::start(&paths, &key, &MockBackend::new(), None);
    assert_eq!(agent.status().await.tray, Some(TrayState::Disabled));

    let mut events = agent.events().await;
    for state in [TrayState::NoHost, TrayState::Shown] {
        agent.handle.tray(TrayCommand::Presence(state));
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, events.next_event()).await {
                Ok(Ok(AgentEvent::State { status })) if status.tray == Some(state) => break,
                Ok(Ok(_)) => {}
                other => panic!("no state event with the tray {state:?}: {other:?}"),
            }
        }
        assert_eq!(agent.status().await.tray, Some(state));
    }
}
