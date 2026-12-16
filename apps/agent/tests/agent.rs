//! End-to-end tests of the agent with simulated devices and real IPC.
//!
//! The built-in Projects and Git modules are gone (`docs/marketplace/
//! module-migration.md` §11 D1): without the Projects plugin (every build
//! without the `plugins` feature, as here) nothing provides the project
//! context, so switching projects is refused (`projectsOff`) while the
//! profile's projects and the stored selection stay, and a run starts with
//! the stored active project. The plugins' behaviour is tested in
//! `plugins_projects.rs` and `plugins_git.rs`.

use std::time::Duration;

/// The local mock server's helpers; only `bind_local` is used here.
#[allow(dead_code)]
#[path = "support/http.rs"]
mod http_support;

use deckpilot_agent::{
    Agent, AgentError, AgentHandle, AgentOptions, Clock, InstanceLock, LockError, TrayCommand,
};
use deckpilot_core::{
    ActionParameters, ActionRegistry, ActionStatus, CycleDirection, DeviceLayout, LayoutStatus,
    ModuleSettings, Os, Profile, ProfileId, Project, ProjectCatalog, ProjectKey,
};
use deckpilot_device::mock::MockBackend;
use deckpilot_device::{ConnectionState, ControlId, ControlInput, DeviceId, models};
use deckpilot_ipc::framing::{read_message, write_message};
use deckpilot_ipc::{
    AgentClient, AgentEvent, AgentPaths, AgentStatus, ClientError, ClientKind, ErrorCode,
    KeyMaterial, LockReason, PROTOCOL_VERSION, ProtectionMode, Request, Response, SecurityState,
    ServerMessage, SharedStream, ShutdownReason,
};
use deckpilot_keystore::MemoryKeyStore;
use deckpilot_modules::general;
use deckpilot_presence::{ScreenLockMonitor, ScriptedScreenLock};
use deckpilot_storage::crypto::Password;
use deckpilot_storage::vault::Vault;
use deckpilot_storage::{ConfigStore, DatabaseKey, Encryption, SqliteStore};
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use watchdog::{Watchdog, within};

#[path = "support/watchdog.rs"]
mod watchdog;

#[path = "support/agent_log.rs"]
mod agent_log;

/// Upper bound for conditions to be reached; generous for slow CI runners
/// (passing tests continue as soon as the condition holds).
const TIMEOUT: Duration = Duration::from_secs(20);
/// A single request in a polling loop: one that gets no answer is given
/// up and tried again instead of blocking the loop.
const ATTEMPT: Duration = Duration::from_secs(5);
/// Lifecycle tests (start, stop, restart) that take longer than this hang:
/// the test binary is ended with a message.
const HANG: Duration = Duration::from_secs(120);
/// Like the agent binary, a test agent waits briefly for the lock of one
/// that is still stopping.
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// Upper bound for one [`wait_for`] to see a status. Starting the agent
/// opens (and may first encrypt, migrate or unlock) the database, which
/// takes several seconds on a loaded CI runner (`opening the database took
/// long ... total_ms=7553` was seen) while other tests of this binary run,
/// so [`TIMEOUT`] is too tight here. Passing tests continue as soon as the
/// condition holds. A test may wait several times under one [`watch`], so
/// each wait is also cut to what is left of the test's [`HANG`] budget
/// (less [`REPORT_MARGIN`]): a wait that never succeeds fails with the last
/// status instead of the watchdog ending the binary.
const STATUS_WAIT: Duration = Duration::from_secs(75);
/// What a failing [`wait_for`] leaves of the [`HANG`] budget: its last
/// status request may run [`ATTEMPT`] past the deadline, then it panics
/// and the test unwinds.
const REPORT_MARGIN: Duration = Duration::from_secs(15);

thread_local! {
    /// When the watchdog of the test running on this thread ends the
    /// binary; set by [`watch`], cleared when its [`Watched`] is dropped.
    /// A `#[tokio::test]` polls the test's future on this thread.
    static HANG_AT: std::cell::Cell<Option<std::time::Instant>> =
        const { std::cell::Cell::new(None) };
}

/// How long a [`wait_for`] starting now may wait.
fn status_wait() -> Duration {
    HANG_AT
        .with(std::cell::Cell::get)
        .map_or(STATUS_WAIT, |hang_at| {
            let left = hang_at.saturating_duration_since(std::time::Instant::now());
            STATUS_WAIT.min(left.saturating_sub(REPORT_MARGIN))
        })
}

/// The agent task and the sender that stops it.
type Running = (JoinHandle<Result<(), AgentError>>, oneshot::Sender<()>);

struct TestAgent {
    paths: AgentPaths,
    mock: MockBackend,
    device: DeviceId,
    work: Profile,
    key: DatabaseKey,
    task: Option<JoinHandle<Result<(), AgentError>>>,
    stop: Option<oneshot::Sender<()>>,
    /// Ends the test binary if the test hangs.
    watchdog: Watched,
}

/// A test's [`Watchdog`], and its [`HANG`] deadline for [`wait_for`].
struct Watched(Watchdog);

impl std::ops::Deref for Watched {
    type Target = Watchdog;
    fn deref(&self) -> &Watchdog {
        &self.0
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        HANG_AT.with(|hang_at| hang_at.set(None));
    }
}

/// A watchdog for the running test (libtest names its thread after it).
fn watch() -> Watched {
    HANG_AT.with(|hang_at| hang_at.set(Some(std::time::Instant::now() + HANG)));
    Watched(Watchdog::new(
        std::thread::current().name().unwrap_or("a test"),
        HANG,
    ))
}

impl Drop for TestAgent {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

fn temp_paths() -> AgentPaths {
    let dir = std::env::temp_dir().join(format!("deckpilot-agent-test-{}", ProfileId::new()));
    let paths = AgentPaths::in_dir(dir);
    paths.create_dirs().unwrap();
    paths
}

/// An encrypted database as the configuration app creates it on first run.
fn create_database(paths: &AgentPaths) -> (SqliteStore, DatabaseKey) {
    let key = Vault::new(&paths.database)
        .with_test_cost()
        .initialize(&Password::new("test password"))
        .unwrap();
    let store = SqliteStore::open(&paths.database, &Encryption::Key(key.clone())).unwrap();
    (store, key)
}

/// Unlocks a running agent the way the configuration app does.
async fn unlock_agent(paths: &AgentPaths, key: &DatabaseKey) {
    within("unlocking the agent", TIMEOUT, async {
        let mut client = AgentClient::connect(paths, ClientKind::Desktop)
            .await
            .unwrap();
        client
            .request(Request::Unlock {
                key: KeyMaterial::new(key.to_hex()),
            })
            .await
            .unwrap();
    })
    .await;
}

/// A profile with SHOP, CMR and CMS (CMR stored as the active project), a
/// log action ("Ping", message `ping`) on key 0, a log action announcing
/// the run's project ("Announce") on key 1 and a generated MK.2 layout.
fn seed(paths: &AgentPaths) -> (Profile, DatabaseKey) {
    let (store, key) = create_database(paths);
    let registry = registry();
    let mut profile = Profile::new("Work");
    for key in ["SHOP", "CMR", "CMS"] {
        profile
            .add_project(Project::new(ProjectKey::new(key).unwrap(), key))
            .unwrap();
    }
    profile.actions.push(
        registry
            .create_instance(
                "Ping",
                general::log_id(),
                &ActionParameters::new().with(
                    "message",
                    deckpilot_core::ParameterValue::Text("ping".into()),
                ),
            )
            .unwrap(),
    );
    profile.actions.push(
        registry
            .create_instance(
                "Announce",
                general::log_id(),
                &ActionParameters::new().with(
                    "message",
                    deckpilot_core::ParameterValue::Text("{project.key}".into()),
                ),
            )
            .unwrap(),
    );
    let layout = DeviceLayout::generate("Main", &models::stream_deck_mk2(), &profile);
    profile.layouts.push(layout);
    store.save_profile(&profile).unwrap();
    store.set_active_profile(Some(profile.id)).unwrap();
    store
        .set_active_project(profile.id, Some(profile.projects[1].id))
        .unwrap();
    (profile, key)
}

fn registry() -> ActionRegistry {
    deckpilot_modules::builtin(Os::current()).action_registry()
}

fn start_agent(paths: AgentPaths, mock: MockBackend) -> Result<Running, AgentError> {
    start_agent_with(paths, mock, Extras::default())
}

/// Optional test doubles. Without `keys` the agent has no credential store.
#[derive(Default)]
struct Extras {
    opened: Option<Opened>,
    keys: Option<MemoryKeyStore>,
    /// A credential store other than `keys` (takes precedence).
    key_store: Option<std::sync::Arc<dyn deckpilot_keystore::KeyStore>>,
    clock: Option<Clock>,
    screen: Option<std::sync::Arc<ScriptedScreenLock>>,
    /// Native notifications; never real ones in tests.
    notifier: Option<std::sync::Arc<deckpilot_core::notify::RecordingNotifier>>,
    /// How long a cancelled run may take to stop (default 10 s).
    cancel_grace: Option<Duration>,
}

/// Windows the agent asked to open by starting the app.
type Opened = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

fn start_agent_with(
    paths: AgentPaths,
    mock: MockBackend,
    extras: Extras,
) -> Result<Running, AgentError> {
    start_agent_with_handle(paths, mock, extras).map(|(running, _)| running)
}

/// [`start_agent_with`], also returning the agent's handle (what the tray
/// uses).
fn start_agent_with_handle(
    paths: AgentPaths,
    mock: MockBackend,
    extras: Extras,
) -> Result<(Running, AgentHandle), AgentError> {
    let Extras {
        opened,
        keys,
        key_store,
        clock,
        screen,
        notifier,
        cancel_grace,
    } = extras;
    let lock = InstanceLock::acquire_waiting(&paths.lock_file, LOCK_WAIT)?;
    endpoint_released(&paths);
    let options = AgentOptions {
        paths,
        backend: Box::new(mock.clone()),
        mock: Some(mock),
        rescan_interval: Duration::from_millis(50),
        autostart: None,
        open_desktop: None,
        open_window: opened.map(|opened| -> deckpilot_agent::WindowOpener {
            Box::new(move |id: &str| {
                opened.lock().unwrap().push(id.to_owned());
                Ok(())
            })
        }),
        key_store: key_store.or_else(|| {
            keys.map(|keys| -> std::sync::Arc<dyn deckpilot_keystore::KeyStore> {
                std::sync::Arc::new(keys)
            })
        }),
        auto_lock_check: Duration::from_millis(50),
        cancel_grace: cancel_grace.unwrap_or(Duration::from_secs(10)),
        clock: clock.unwrap_or_else(deckpilot_agent::system_clock),
        notifier: notifier.map(|n| -> std::sync::Arc<dyn deckpilot_core::notify::Notifier> { n }),
        screen_lock: screen.map(|screen| -> std::sync::Arc<dyn ScreenLockMonitor> { screen }),
    };
    let agent = Agent::start(options, lock)?;
    let handle = agent.handle();
    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(agent.run(async move {
        let _ = stopped.await;
    }));
    Ok(((task, stop), handle))
}

async fn setup() -> TestAgent {
    setup_with(Extras::default()).await
}

async fn setup_with(extras: Extras) -> TestAgent {
    let watchdog = watch();
    let paths = temp_paths();
    let (work, key) = seed(&paths);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "TEST-0001");
    let (task, stop) = start_agent_with(paths.clone(), mock.clone(), extras).unwrap();
    unlock_agent(&paths, &key).await;
    let agent = TestAgent {
        paths,
        mock,
        device,
        work,
        key,
        task: Some(task),
        stop: Some(stop),
        watchdog,
    };
    agent
        .wait_for_status(|s| {
            s.devices
                .iter()
                .any(|d| d.state == ConnectionState::Connected)
        })
        .await;
    agent
}

impl TestAgent {
    async fn client(&self) -> AgentClient {
        within(
            "connecting to the agent",
            TIMEOUT,
            AgentClient::connect(&self.paths, ClientKind::Other),
        )
        .await
        .unwrap()
    }

    async fn status(&self) -> AgentStatus {
        let mut client = self.client().await;
        match within(
            "the status request",
            TIMEOUT,
            client.request(Request::GetStatus),
        )
        .await
        .unwrap()
        {
            Response::Status { status } => *status,
            other => panic!("unexpected {other:?}"),
        }
    }

    async fn wait_for_status(&self, predicate: impl Fn(&AgentStatus) -> bool) -> AgentStatus {
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            // Each attempt is bounded: a connection that is never answered
            // must not keep the loop from reaching its deadline.
            let attempt = tokio::time::timeout(ATTEMPT, async {
                let mut client = AgentClient::connect(&self.paths, ClientKind::Other)
                    .await
                    .ok()?;
                match client.request(Request::GetStatus).await {
                    Ok(Response::Status { status }) => Some(status),
                    _ => None,
                }
            });
            if let Ok(Some(status)) = attempt.await
                && predicate(&status)
            {
                return *status;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "condition not reached in time"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn store(&self) -> SqliteStore {
        SqliteStore::open(&self.paths.database, &Encryption::Key(self.key.clone())).unwrap()
    }

    /// The profile's layout is on the device (the "Locked" notice before the
    /// unlock uses a single key).
    fn frames_shown(&self) -> bool {
        self.mock
            .wait_for(&self.device, TIMEOUT, |frames, _| frames.len() > 1)
    }

    async fn shutdown(mut self) {
        let mut client = self.client().await;
        within(
            "the shutdown request",
            TIMEOUT,
            client.request(Request::Shutdown),
        )
        .await
        .unwrap();
        let task = self.task.take().unwrap();
        tokio::time::timeout(TIMEOUT, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn renders_layout_and_reports_status() {
    let agent = setup().await;
    assert!(agent.frames_shown(), "layout should be rendered on connect");
    let frames = agent.mock.frames(&agent.device);
    // Key 0 (ping) and key 1 (announce) are bound; the rest are blank.
    assert!(frames.contains_key(&ControlId::Key { index: 0 }));
    assert!(frames.contains_key(&ControlId::Key { index: 1 }));
    assert!(!frames.contains_key(&ControlId::Key { index: 2 }));
    assert_eq!(frames[&ControlId::Key { index: 0 }].width(), 72);

    let status = agent.status().await;
    assert_eq!(
        status.active_profile.as_ref().map(|p| p.name.as_str()),
        Some("Work")
    );
    // No Projects plugin: no project is shown, the stored one is kept.
    assert_eq!(status.active_project, None);
    assert_eq!(
        agent.store().active_project(agent.work.id).unwrap(),
        Some(agent.work.projects[1].id)
    );
    assert_eq!(status.backend, "mock");
    assert_eq!(status.protocol, PROTOCOL_VERSION);
    // The build's distribution record, for the app's channel check (R6).
    let record = status.distribution.as_ref().expect("distribution record");
    let own = deckpilot_distribution::current();
    assert_eq!(record.channel(), Some(own.distribution_channel()));
    assert_eq!(record.application_version, status.version);
    assert_eq!(record.platform, own.platform().name());
    let device = &status.devices[0];
    assert_eq!(device.model_name, "Stream Deck MK.2");
    assert!(matches!(device.layout, LayoutStatus::Compatible { .. }));
    assert_eq!(device.page.as_deref(), Some("Home"));
    agent.shutdown().await;
}

/// Waits for the next `ActionCompleted` event and returns its name and
/// status.
async fn next_completed(subscriber: &mut AgentClient) -> (String, ActionStatus) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let event = tokio::time::timeout_at(deadline, subscriber.next_event())
            .await
            .expect("no action completed in time")
            .unwrap();
        if let AgentEvent::ActionCompleted { name, status, .. } = event {
            return (name, status);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn button_press_runs_its_action_and_notifies() {
    let agent = setup().await;
    assert!(agent.frames_shown());
    let mut subscriber = agent.client().await;
    subscriber.subscribe().await.unwrap();
    let before = agent.mock.frames(&agent.device);

    // A tap is a press and a release; only the press is bound: one run
    // per tap.
    for _ in 0..3 {
        agent.mock.tap(&agent.device, ControlId::Key { index: 0 });
        assert_eq!(
            next_completed(&mut subscriber).await,
            ("Ping".to_owned(), ActionStatus::Succeeded)
        );
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let extra = tokio::time::timeout(Duration::from_millis(100), async {
        loop {
            if let Ok(AgentEvent::ActionCompleted { name, .. }) = subscriber.next_event().await {
                return name;
            }
        }
    })
    .await;
    assert!(extra.is_err(), "an extra run: {extra:?}");

    // The keys look as before, and the stored project is untouched.
    assert!(
        agent
            .mock
            .wait_for(&agent.device, TIMEOUT, |frames, _| *frames == before)
    );
    let stored = agent.store().active_project(agent.work.id).unwrap();
    assert_eq!(stored, Some(agent.work.projects[1].id));
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switches_profiles_without_restart() {
    let agent = setup().await;
    assert!(agent.frames_shown());
    let home = Profile::new("Home");
    agent.store().save_profile(&home).unwrap();

    let mut client = agent.client().await;
    let Response::Profiles { profiles, active } =
        client.request(Request::ListProfiles).await.unwrap()
    else {
        panic!("expected profiles")
    };
    assert_eq!(profiles.len(), 2);
    assert_eq!(active, Some(agent.work.id));

    let response = client
        .request(Request::SetActiveProfile { profile: home.id })
        .await
        .unwrap();
    assert!(matches!(response, Response::ActiveProfile { profile: Some(p) } if p.id == home.id));
    assert_eq!(agent.store().active_profile().unwrap(), Some(home.id));

    // Home has no layout: the device shows the fallback notice only.
    assert!(
        agent
            .mock
            .wait_for(&agent.device, TIMEOUT, |frames, _| frames.len() == 1)
    );
    let status = agent.status().await;
    assert_eq!(status.devices[0].layout, LayoutStatus::Missing);
    assert_eq!(status.active_project, None);

    let missing = client
        .request(Request::SetActiveProfile {
            profile: ProfileId::new(),
        })
        .await;
    assert!(matches!(missing, Err(ClientError::Agent(e)) if e.code == ErrorCode::NotFound));

    client
        .request(Request::SetActiveProfile {
            profile: agent.work.id,
        })
        .await
        .unwrap();
    assert!(
        agent
            .mock
            .wait_for(&agent.device, TIMEOUT, |frames, _| frames.len() == 2)
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn action_requests_and_simulated_input() {
    let agent = setup().await;
    let mut subscriber = agent.client().await;
    subscriber.subscribe().await.unwrap();
    let mut client = agent.client().await;

    // A run starts with the stored active project.
    let announce = agent.work.actions[1].id;
    let Response::ActionResult { result } = client
        .request(Request::RunAction { action: announce })
        .await
        .unwrap()
    else {
        panic!("expected action result")
    };
    assert_eq!(result.message, "CMR");

    // Simulated input goes through the same path as hardware input.
    client
        .request(Request::SimulateInput {
            device: agent.device.clone(),
            control: ControlId::Key { index: 0 },
            input: ControlInput::Press,
        })
        .await
        .unwrap();
    let (name, status) = loop {
        let completed = next_completed(&mut subscriber).await;
        if completed.0 == "Ping" {
            break completed;
        }
    };
    assert_eq!((name.as_str(), status), ("Ping", ActionStatus::Succeeded));

    let autostart = client.request(Request::GetAutostart).await;
    assert!(matches!(autostart, Err(ClientError::Agent(e)) if e.code == ErrorCode::Unsupported));
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovers_from_unplug_and_replug() {
    let agent = setup().await;
    assert!(agent.frames_shown());
    agent.mock.unplug(&agent.device);
    let status = agent
        .wait_for_status(|s| {
            s.devices
                .iter()
                .any(|d| d.state == ConnectionState::Disconnected)
        })
        .await;
    assert_eq!(status.devices[0].page, None);

    // Plugging resets the simulated display; the agent must redraw it.
    agent
        .mock
        .plug(&models::stream_deck_mk2(), &agent.device.serial);
    agent
        .wait_for_status(|s| {
            s.devices
                .iter()
                .any(|d| d.state == ConnectionState::Connected)
        })
        .await;
    assert!(agent.frames_shown(), "layout restored after reconnect");

    // Input works again on the new connection.
    let mut subscriber = agent.client().await;
    subscriber.subscribe().await.unwrap();
    agent.mock.tap(&agent.device, ControlId::Key { index: 0 });
    assert_eq!(
        next_completed(&mut subscriber).await,
        ("Ping".to_owned(), ActionStatus::Succeeded)
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn brightness_is_applied_and_validated() {
    let agent = setup().await;
    let mut client = agent.client().await;
    client
        .request(Request::SetBrightness { percent: 30 })
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + TIMEOUT;
    while agent.mock.brightness(&agent.device) != Some(30) {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(agent.store().device_brightness().unwrap(), Some(30));
    let invalid = client
        .request(Request::SetBrightness { percent: 101 })
        .await;
    assert!(matches!(invalid, Err(ClientError::Agent(e)) if e.code == ErrorCode::InvalidRequest));
    agent.shutdown().await;
}

/// Sends raw JSON lines and returns the replies, bypassing the typed client.
struct RawConnection {
    reader: BufReader<SharedStream>,
    writer: SharedStream,
}

impl RawConnection {
    async fn open(paths: &AgentPaths) -> Self {
        let stream = SharedStream::new(paths.endpoint().connect().await.unwrap());
        Self {
            reader: BufReader::new(stream.clone()),
            writer: stream,
        }
    }

    async fn send(&mut self, value: &Value) {
        write_message(&mut self.writer, value).await.unwrap();
    }

    async fn send_line(&mut self, line: &str) {
        use tokio::io::AsyncWriteExt;
        self.writer
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn receive(&mut self) -> Option<ServerMessage> {
        tokio::time::timeout(TIMEOUT, read_message(&mut self.reader))
            .await
            .unwrap()
            .ok()
            .flatten()
    }

    fn error_code(message: Option<ServerMessage>) -> ErrorCode {
        match message {
            Some(ServerMessage::Error { error, .. }) => error.code,
            other => panic!("expected an error, got {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_unauthenticated_and_invalid_messages() {
    let agent = setup().await;
    let token = std::fs::read_to_string(&agent.paths.token_file).unwrap();

    let mut wrong_token = RawConnection::open(&agent.paths).await;
    wrong_token
        .send(&json!({"type":"hello","protocol":PROTOCOL_VERSION,"token":"nope","client":"other"}))
        .await;
    assert_eq!(
        RawConnection::error_code(wrong_token.receive().await),
        ErrorCode::Unauthorized
    );
    assert!(
        wrong_token.receive().await.is_none(),
        "connection must be closed"
    );

    let mut old_protocol = RawConnection::open(&agent.paths).await;
    old_protocol
        .send(&json!({"type":"hello","protocol":0,"token":token,"client":"other"}))
        .await;
    assert_eq!(
        RawConnection::error_code(old_protocol.receive().await),
        ErrorCode::UnsupportedProtocol
    );

    let mut no_hello = RawConnection::open(&agent.paths).await;
    no_hello
        .send(&json!({"type":"request","id":1,"request":{"type":"getStatus"}}))
        .await;
    assert_eq!(
        RawConnection::error_code(no_hello.receive().await),
        ErrorCode::Unauthorized
    );

    let mut client = RawConnection::open(&agent.paths).await;
    client
        .send(&json!({"type":"hello","protocol":PROTOCOL_VERSION,"token":token,"client":"other"}))
        .await;
    assert!(matches!(
        client.receive().await,
        Some(ServerMessage::Welcome { .. })
    ));

    client.send_line("this is not json").await;
    assert_eq!(
        RawConnection::error_code(client.receive().await),
        ErrorCode::InvalidRequest
    );
    client
        .send(&json!({"type":"request","id":2,"request":{"type":"formatDisk"}}))
        .await;
    let reply = client.receive().await;
    assert!(
        matches!(&reply, Some(ServerMessage::Error { id: Some(2), .. })),
        "{reply:?}"
    );
    client
        .send(&json!({"type":"request","id":3,"request":{"type":"setBrightness","percent":101}}))
        .await;
    assert_eq!(
        RawConnection::error_code(client.receive().await),
        ErrorCode::InvalidRequest
    );

    // The connection stays usable after rejected requests.
    client
        .send(&json!({"type":"request","id":4,"request":{"type":"getActiveProfile"}}))
        .await;
    assert!(matches!(
        client.receive().await,
        Some(ServerMessage::Response { id: 4, .. })
    ));

    // Oversized messages close the connection.
    client
        .send_line(&"x".repeat(deckpilot_ipc::framing::MAX_MESSAGE_BYTES + 1))
        .await;
    assert_eq!(
        RawConnection::error_code(client.receive().await),
        ErrorCode::InvalidRequest
    );
    assert!(client.receive().await.is_none());
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn single_instance_shutdown_and_client_reconnect() {
    let mut agent = setup().await;
    let paths = agent.paths.clone();
    agent.watchdog.step("a second instance is refused");
    assert!(matches!(
        InstanceLock::acquire(&paths.lock_file),
        Err(LockError::AlreadyRunning)
    ));
    assert!(matches!(
        start_agent(paths.clone(), MockBackend::new()),
        Err(AgentError::Lock(LockError::AlreadyRunning))
    ));

    agent.watchdog.step("subscribing");
    let mut subscriber = agent.client().await;
    within("subscribing", TIMEOUT, subscriber.subscribe())
        .await
        .unwrap();
    assert!(agent.frames_shown());

    agent.watchdog.step("the shutdown request");
    let mut client = agent.client().await;
    within(
        "the shutdown request",
        TIMEOUT,
        client.request(Request::Shutdown),
    )
    .await
    .unwrap();
    drop(client);
    agent.watchdog.step("waiting for the agent task to end");
    let task = agent.task.take().unwrap();
    within("the agent task after shutdown", TIMEOUT, task)
        .await
        .unwrap()
        .unwrap();

    // Subscribers are told before the connection closes.
    agent.watchdog.step("the subscriber's shutdown event");
    let mut saw_shutdown = false;
    while let Ok(Ok(event)) = tokio::time::timeout(TIMEOUT, subscriber.next_event()).await {
        if let AgentEvent::ShuttingDown { reason } = event {
            // A client asked: the configuration app stays open.
            assert_eq!(reason, Some(ShutdownReason::Requested));
            saw_shutdown = true;
            break;
        }
    }
    assert!(saw_shutdown);
    // A client that has seen the shutdown lets go of its connection, as the
    // app does. On Windows a connection that is still open keeps the old
    // pipe instance, and with it the name, from being reused.
    drop(subscriber);
    assert!(!paths.token_file.exists(), "token is removed on shutdown");
    agent.watchdog.step("keys blanked after shutdown");
    assert!(
        agent
            .mock
            .wait_for(&agent.device, TIMEOUT, |frames, _| frames.is_empty()),
        "keys are blanked"
    );
    agent.watchdog.step("connecting to the stopped agent");
    let stopped = within(
        "connecting to the stopped agent",
        TIMEOUT,
        AgentClient::connect(&paths, ClientKind::Other),
    )
    .await;
    assert!(
        matches!(stopped, Err(ClientError::NotRunning)),
        "connecting to the stopped agent: {:?}",
        stopped.map(|_| "connected")
    );

    // A restarted agent accepts clients again and restores the selection.
    // It starts locked, like after a reboot, until the app unlocks it.
    agent.watchdog.step("restarting the agent");
    let (task, stop) = start_agent(paths.clone(), agent.mock.clone()).unwrap();
    agent.task = Some(task);
    agent.stop = Some(stop);
    agent.watchdog.step("the restarted agent's status");
    let locked = agent.wait_for_status(|s| !s.devices.is_empty()).await;
    assert_eq!(locked.security, SecurityState::Locked);
    agent.watchdog.step("unlocking the restarted agent");
    unlock_agent(&paths, &agent.key).await;
    let status = agent
        .wait_for_status(|s| s.security == SecurityState::Unlocked)
        .await;
    assert_eq!(status.active_profile.unwrap().id, agent.work.id);
    agent.watchdog.step("stopping the restarted agent");
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_workflows_over_ipc() {
    let agent = setup().await;
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let workflow = deckpilot_core::Workflow::new("Ping and announce")
        .step(profile.actions[0].id, deckpilot_core::OnFailure::Stop)
        .step(profile.actions[1].id, deckpilot_core::OnFailure::Stop);
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    agent.store().save_profile(&profile).unwrap();

    let mut client = agent.client().await;
    client.request(Request::ReloadConfiguration).await.unwrap();
    let Response::WorkflowReport { report } = client
        .request(Request::RunWorkflow {
            workflow: workflow_id,
        })
        .await
        .unwrap()
    else {
        panic!("expected a workflow report")
    };
    assert_eq!(report.status, ActionStatus::Succeeded);
    assert_eq!(report.steps[0].result.message, "ping");
    // The run's project is the stored active project.
    assert_eq!(report.steps[1].result.message, "CMR");
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn configuration_reload_updates_the_device_without_restart() {
    let agent = setup().await;
    assert!(agent.frames_shown());
    let before = agent.mock.frames(&agent.device);

    // Rebind key 5 to the log action, as the layout designer would.
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let action = profile.actions[1].id;
    profile.layouts[0].pages[0]
        .bindings
        .push(deckpilot_core::ControlBinding {
            control: ControlId::Key { index: 5 },
            trigger: deckpilot_core::Trigger::Press,
            target: deckpilot_core::BindingTarget::action(action),
            label: Some("{project.name}".into()),
            appearance: None,
        });
    agent.store().save_profile(&profile).unwrap();
    agent
        .client()
        .await
        .request(Request::ReloadConfiguration)
        .await
        .unwrap();

    let key = ControlId::Key { index: 5 };
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        frames.contains_key(&key)
    }));
    let after = agent.mock.frames(&agent.device);
    // Keys 0 and 1 are unchanged and were not redrawn.
    assert_eq!(
        after[&ControlId::Key { index: 0 }],
        before[&ControlId::Key { index: 0 }]
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn renders_simulated_xl_and_plus_devices() {
    let paths = temp_paths();
    let (store, key) = create_database(&paths);
    let registry = registry();
    let mut profile = Profile::new("Studio");
    for _ in 0..3 {
        profile.actions.push(
            registry
                .create_instance(
                    "Ping",
                    general::log_id(),
                    &ActionParameters::new().with(
                        "message",
                        deckpilot_core::ParameterValue::Text("ping".into()),
                    ),
                )
                .unwrap(),
        );
    }
    profile.layouts.push(DeviceLayout::generate(
        "XL",
        &models::stream_deck_xl(),
        &profile,
    ));
    profile.layouts.push(DeviceLayout::generate(
        "Plus",
        &models::stream_deck_plus(),
        &profile,
    ));
    store.save_profile(&profile).unwrap();
    store.set_active_profile(Some(profile.id)).unwrap();
    drop(store);

    let mock = MockBackend::new();
    let xl = mock.plug(&models::stream_deck_xl(), "SIM-XL");
    let plus = mock.plug(&models::stream_deck_plus(), "SIM-PLUS");
    let (task, stop) = start_agent(paths.clone(), mock.clone()).unwrap();
    unlock_agent(&paths, &key).await;
    assert!(mock.wait_for(&xl, TIMEOUT, |frames, _| frames.len() == 3));
    assert!(mock.wait_for(&plus, TIMEOUT, |frames, _| frames.len() == 3));
    assert_eq!(mock.frames(&xl)[&ControlId::Key { index: 0 }].width(), 96);
    assert_eq!(
        mock.frames(&plus)[&ControlId::Key { index: 0 }].width(),
        120
    );

    let mut client = AgentClient::connect(&paths, ClientKind::Other)
        .await
        .unwrap();
    let Response::Devices { devices } = client.request(Request::ListDevices).await.unwrap() else {
        panic!("expected devices")
    };
    assert!(devices.iter().all(|d| d.source == "mock"));
    assert!(
        devices
            .iter()
            .all(|d| matches!(d.layout, LayoutStatus::Compatible { .. }))
    );
    client.request(Request::Shutdown).await.unwrap();
    tokio::time::timeout(TIMEOUT, task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(stop);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn previous_protocol_clients_can_stop_the_agent_for_an_update() {
    let mut agent = setup().await;
    assert!(agent.frames_shown());
    // A client from the previous release speaks protocol 1.
    let mut old = AgentClient::connect_with_protocol(&agent.paths, ClientKind::Desktop, 1)
        .await
        .unwrap();
    assert!(matches!(
        old.request(Request::GetStatus).await.unwrap(),
        Response::Status { .. }
    ));

    let mut client = agent.client().await;
    client.request(Request::PrepareForUpdate).await.unwrap();
    let task = agent.task.take().unwrap();
    tokio::time::timeout(TIMEOUT, task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        agent
            .mock
            .wait_for(&agent.device, TIMEOUT, |frames, _| frames.is_empty())
    );
    assert!(matches!(
        AgentClient::connect(&agent.paths, ClientKind::Other).await,
        Err(ClientError::NotRunning)
    ));
}

async fn run_action(
    client: &mut AgentClient,
    action: deckpilot_core::ActionInstanceId,
) -> deckpilot_core::ActionResult {
    match client.request(Request::RunAction { action }).await.unwrap() {
        Response::ActionResult { result } => result,
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabled_modules_stop_their_actions_without_losing_them() {
    let agent = setup().await;
    let mut client = agent.client().await;
    let ping = agent.work.actions[0].id;
    assert!(run_action(&mut client, ping).await.is_success());

    // The configuration app disables the module and asks for a reload.
    let disable = |enabled| {
        agent
            .store()
            .set_module_state(
                &general::module_id(),
                &ModuleSettings {
                    enabled,
                    config: ActionParameters::new(),
                },
            )
            .unwrap();
    };
    disable(false);
    client.request(Request::ReloadConfiguration).await.unwrap();
    let result = run_action(&mut client, ping).await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.message,
        "this action is unavailable: the General module is disabled"
    );
    // The stored actions and the stored selection are untouched.
    let stored = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    assert_eq!(stored.actions, agent.work.actions);
    assert_eq!(
        agent.store().active_project(agent.work.id).unwrap(),
        Some(agent.work.projects[1].id)
    );

    disable(true);
    client.request(Request::ReloadConfiguration).await.unwrap();
    let result = run_action(&mut client, ping).await;
    assert!(result.is_success(), "{}", result.message);
    assert_eq!(result.message, "ping");
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_project_context_provider_project_requests_are_refused_and_workflows_run() {
    let agent = setup().await;
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let workflow = waiting_workflow(&profile, 10);
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    profile.layouts[0].pages[0]
        .bindings
        .push(deckpilot_core::ControlBinding {
            control: ControlId::Key { index: 5 },
            trigger: deckpilot_core::Trigger::Press,
            target: deckpilot_core::BindingTarget::Workflow {
                workflow: workflow_id,
            },
            label: None,
            appearance: None,
        });
    // A key the built-in Projects module used to run, as 0.9 stored it.
    let legacy = deckpilot_core::ActionInstance {
        id: deckpilot_core::ActionInstanceId::new(),
        name: "Next project".into(),
        action_type: deckpilot_core::ActionTypeId::new("projects.next").unwrap(),
        parameters: ActionParameters::new(),
        description: String::new(),
        icon: None,
        label: None,
    };
    let legacy_id = legacy.id;
    profile.actions.push(legacy);
    agent.store().save_profile(&profile).unwrap();
    // No Projects plugin: nothing provides the project context.
    let mut events = agent.client().await;
    events.subscribe().await.unwrap();
    let mut client = agent.client().await;
    client.request(Request::ReloadConfiguration).await.unwrap();
    let cms = agent.work.projects[2].id;
    for request in [
        Request::GetActiveProject,
        Request::SelectProject { project: cms },
        Request::CycleProject {
            direction: CycleDirection::Next,
        },
    ] {
        let refused = client.request(request).await;
        assert!(
            matches!(&refused, Err(ClientError::Agent(e))
                if e.reason.as_deref() == Some("projectsOff")
                    && e.message.contains("the Projects plugin is not active")),
            "{refused:?}"
        );
    }
    assert_eq!(agent.status().await.active_project, None);
    // The legacy key is unavailable with the reason, not an unknown type.
    let result = run_action(&mut client, legacy_id).await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result
            .message
            .contains("`projects.next` now comes from `deckpilot.projects`")
            && result.message.contains("install it from the Marketplace"),
        "{}",
        result.message
    );
    // Nothing was deleted: the projects, the legacy key and the selection
    // stay stored.
    let stored = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    assert_eq!(stored.projects, agent.work.projects);
    assert!(stored.actions.iter().any(|a| a.id == legacy_id));
    assert_eq!(
        agent.store().active_project(agent.work.id).unwrap(),
        Some(agent.work.projects[1].id)
    );
    // A key that runs a workflow still runs it.
    client
        .request(Request::SimulateInput {
            device: agent.device.clone(),
            control: ControlId::Key { index: 5 },
            input: ControlInput::Press,
        })
        .await
        .unwrap();
    let started = loop {
        if let AgentEvent::ExecutionStarted { execution } =
            tokio::time::timeout(TIMEOUT, events.next_event())
                .await
                .unwrap()
                .unwrap()
        {
            break execution;
        }
    };
    assert_eq!(started.workflow, workflow_id);
    let (_, finished) = execution_events(&mut events, started.id).await;
    assert_eq!(finished.state, deckpilot_core::ExecutionState::Succeeded);
    agent.shutdown().await;
}

/// An "Announce" log action of `profile`: a run's message is its
/// project's key.
fn announce_action(name: &str) -> deckpilot_core::ActionInstance {
    registry()
        .create_instance(
            name,
            general::log_id(),
            &ActionParameters::new().with(
                "message",
                deckpilot_core::ParameterValue::Text("{project.key}".into()),
            ),
        )
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profiles_keep_their_own_projects_and_selection() {
    let agent = setup().await;
    let mut home = Profile::new("Home");
    for key in ["BLOG", "GARDEN"] {
        home.add_project(Project::new(ProjectKey::new(key).unwrap(), key))
            .unwrap();
    }
    let announce_home = announce_action("Announce at home");
    let announce_home_id = announce_home.id;
    home.actions.push(announce_home);
    agent.store().save_profile(&home).unwrap();
    agent
        .store()
        .set_active_project(home.id, Some(home.projects[1].id))
        .unwrap();
    let mut client = agent.client().await;
    let refused = |response: &Result<Response, ClientError>| matches!(response, Err(ClientError::Agent(e)) if e.reason.as_deref() == Some("projectsOff"));
    // Without the Projects plugin no profile switches its project.
    let cms = agent.work.projects[2].id;
    let select = client
        .request(Request::SelectProject { project: cms })
        .await;
    assert!(refused(&select), "{select:?}");

    client
        .request(Request::SetActiveProfile { profile: home.id })
        .await
        .unwrap();
    assert_eq!(agent.status().await.active_project, None);
    let select = client
        .request(Request::SelectProject {
            project: home.projects[0].id,
        })
        .await;
    assert!(refused(&select), "{select:?}");
    // Each profile's runs start with its own stored project.
    assert_eq!(
        run_action(&mut client, announce_home_id).await.message,
        "GARDEN"
    );

    client
        .request(Request::SetActiveProfile {
            profile: agent.work.id,
        })
        .await
        .unwrap();
    assert_eq!(
        run_action(&mut client, agent.work.actions[1].id)
            .await
            .message,
        "CMR"
    );
    assert_eq!(
        agent.store().active_project(agent.work.id).unwrap(),
        Some(agent.work.projects[1].id)
    );
    assert_eq!(
        agent.store().active_project(home.id).unwrap(),
        Some(home.projects[1].id)
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starts_locked_and_unlocks_only_with_the_right_key() {
    let _watchdog = watch();
    let paths = temp_paths();
    let (work, key) = seed(&paths);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "TEST-0001");
    let (task, stop) = start_agent(paths.clone(), mock.clone()).unwrap();
    let mut client = AgentClient::connect(&paths, ClientKind::Desktop)
        .await
        .unwrap();
    let status = |response: Response| match response {
        Response::Status { status } => *status,
        other => panic!("unexpected {other:?}"),
    };

    // Locked: no profile, no configuration requests, devices say so.
    let locked = status(client.request(Request::GetStatus).await.unwrap());
    assert_eq!(locked.security, SecurityState::Locked);
    assert!(locked.profiles.is_empty() && locked.active_profile.is_none());
    for request in [
        Request::ListProfiles,
        Request::RunAction {
            action: work.actions[0].id,
        },
        Request::ReloadConfiguration,
        Request::GetDatabaseKey,
        Request::SetActiveProfile { profile: work.id },
    ] {
        let refused = client.request(request).await;
        assert!(
            matches!(refused, Err(ClientError::Agent(ref e)) if e.code == ErrorCode::Locked),
            "{refused:?}"
        );
    }
    assert!(mock.wait_for(&device, TIMEOUT, |frames, _| !frames.is_empty()));

    // A wrong key changes nothing.
    let wrong = DatabaseKey::random().unwrap();
    let rejected = client
        .request(Request::Unlock {
            key: KeyMaterial::new(wrong.to_hex()),
        })
        .await;
    assert!(matches!(rejected, Err(ClientError::Agent(e)) if e.code == ErrorCode::Unauthorized));
    let malformed = client
        .request(Request::Unlock {
            key: KeyMaterial::new(zeroize::Zeroizing::new("xyz".into())),
        })
        .await;
    assert!(matches!(malformed, Err(ClientError::Agent(e)) if e.code == ErrorCode::InvalidRequest));
    assert_eq!(
        status(client.request(Request::GetStatus).await.unwrap()).security,
        SecurityState::Locked
    );

    // The right key unlocks; the app can then fetch it instead of asking
    // for the password again.
    client
        .request(Request::Unlock {
            key: KeyMaterial::new(key.to_hex()),
        })
        .await
        .unwrap();
    let unlocked = status(client.request(Request::GetStatus).await.unwrap());
    assert_eq!(unlocked.security, SecurityState::Unlocked);
    assert_eq!(unlocked.active_profile.unwrap().name, "Work");
    let Response::DatabaseKey { key: fetched } =
        client.request(Request::GetDatabaseKey).await.unwrap()
    else {
        panic!("expected the key")
    };
    assert_eq!(fetched.expose(), key.to_hex().as_str());
    assert_eq!(format!("{fetched:?}"), "KeyMaterial(<redacted>)");

    // Locking forgets the key again.
    client.request(Request::Lock).await.unwrap();
    let relocked = status(client.request(Request::GetStatus).await.unwrap());
    assert_eq!(relocked.security, SecurityState::Locked);
    assert!(relocked.active_profile.is_none());
    assert!(client.request(Request::GetDatabaseKey).await.is_err());

    client.request(Request::Shutdown).await.unwrap();
    tokio::time::timeout(TIMEOUT, task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(stop);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_missing_and_legacy_databases_without_opening_them() {
    for legacy in [false, true] {
        let paths = temp_paths();
        if legacy {
            // A database written by DeckPilot 0.3, unencrypted.
            SqliteStore::open(&paths.database, &Encryption::None).unwrap();
        }
        let (task, stop) = start_agent(paths.clone(), MockBackend::new()).unwrap();
        let mut client = AgentClient::connect(&paths, ClientKind::Desktop)
            .await
            .unwrap();
        let Response::Status { status } = client.request(Request::GetStatus).await.unwrap() else {
            panic!("expected status")
        };
        let expected = if legacy {
            SecurityState::LegacyPlaintext
        } else {
            SecurityState::Uninitialized
        };
        assert_eq!(status.security, expected);
        assert!(client.request(Request::ListProfiles).await.is_err());
        client.request(Request::Shutdown).await.unwrap();
        tokio::time::timeout(TIMEOUT, task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drop(stop);
        // The agent created no database.
        assert_eq!(paths.database.exists(), legacy);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_windows_from_the_app_instead_of_drawing_them() {
    let _watchdog = watch();
    let paths = temp_paths();
    let (work, key) = seed(&paths);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "TEST-0001");
    let opened = Opened::default();
    let (task, stop) = start_agent_with(
        paths.clone(),
        mock.clone(),
        Extras {
            opened: Some(opened.clone()),
            ..Extras::default()
        },
    )
    .unwrap();
    let mut client = AgentClient::connect(&paths, ClientKind::Other)
        .await
        .unwrap();
    let press = Request::SimulateInput {
        device: device.clone(),
        control: ControlId::Key { index: 0 },
        input: ControlInput::Press,
    };

    // Locked, no app running: a key press starts the app for the unlock
    // window only; repeated presses do not open it again and again.
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while client.request(press.clone()).await.is_err() {
        assert!(tokio::time::Instant::now() < deadline, "device not ready");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while opened.lock().unwrap().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no unlock window requested"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    client.request(press.clone()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(*opened.lock().unwrap(), ["security.unlock"]);
    // The report of the last workflow needs the configuration.
    assert!(matches!(
        client.request(Request::GetLastWorkflowReport).await,
        Err(ClientError::Agent(e)) if e.code == ErrorCode::Locked
    ));

    // Identifiers are validated; nothing else can be sent.
    let invalid = client
        .request(Request::RequestWindow {
            window: "../../etc/passwd".into(),
        })
        .await;
    assert!(matches!(invalid, Err(ClientError::Agent(e)) if e.code == ErrorCode::InvalidRequest));

    // With the app connected, the request becomes an event for it.
    let mut app = AgentClient::connect(&paths, ClientKind::Desktop)
        .await
        .unwrap();
    app.subscribe().await.unwrap();
    client
        .request(Request::RequestWindow {
            window: "workflows.execution-summary".into(),
        })
        .await
        .unwrap();
    let event = tokio::time::timeout(TIMEOUT, async {
        loop {
            if let AgentEvent::OpenWindow { window } = app.next_event().await.unwrap() {
                return window;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(event, "workflows.execution-summary");
    assert_eq!(opened.lock().unwrap().len(), 1, "no second app was started");

    // After unlocking, the last workflow report is available.
    client
        .request(Request::Unlock {
            key: KeyMaterial::new(key.to_hex()),
        })
        .await
        .unwrap();
    let Response::LastWorkflow { report } = client
        .request(Request::GetLastWorkflowReport)
        .await
        .unwrap()
    else {
        panic!("expected the last workflow")
    };
    assert_eq!(report, None);
    let _ = work;
    client.request(Request::Shutdown).await.unwrap();
    tokio::time::timeout(TIMEOUT, task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(stop);
}

// System-managed keys. An in-memory credential store stands in for the
// Keychain, Credential Manager or Secret Service; no real store is touched.

async fn agent_status(paths: &AgentPaths) -> Option<AgentStatus> {
    let mut client = AgentClient::connect(paths, ClientKind::Other).await.ok()?;
    match client.request(Request::GetStatus).await.ok()? {
        Response::Status { status } => Some(*status),
        _ => None,
    }
}

async fn wait_for(paths: &AgentPaths, predicate: impl Fn(&AgentStatus) -> bool) -> AgentStatus {
    let deadline = tokio::time::Instant::now() + status_wait();
    let mut last = None;
    loop {
        // One status request that gets no answer must not keep the loop
        // past its deadline.
        let status = tokio::time::timeout(ATTEMPT, agent_status(paths))
            .await
            .ok()
            .flatten();
        if let Some(status) = status {
            if predicate(&status) {
                return status;
            }
            last = Some(status);
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "condition not reached in time; the last status: {}\nthe agents' log:\n{}",
            last.as_ref()
                .map_or_else(|| "none (no answer)".to_owned(), describe),
            agent_log::test_log()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// What a failed wait shows of the agent's status.
fn describe(status: &AgentStatus) -> String {
    format!(
        "security {:?}, lock reason {:?}, problem {:?}, protection {:?}, {} profile(s), {} device(s)",
        status.security,
        status.lock_reason,
        status.security_problem,
        status.protection,
        status.profiles.len(),
        status.devices.len()
    )
}

async fn request(paths: &AgentPaths, request: Request) -> Result<Response, ClientError> {
    let what = format!("the {} request", request.name());
    within(&what, TIMEOUT, async {
        AgentClient::connect(paths, ClientKind::Desktop)
            .await
            .unwrap()
            .request(request)
            .await
    })
    .await
}

async fn stop_agent(paths: &AgentPaths, (task, stop): Running) {
    request(paths, Request::Shutdown).await.unwrap();
    tokio::time::timeout(TIMEOUT, task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drop(stop);
}

/// Waits until the endpoint of an agent stopped on these paths is gone, so
/// that the next agent creates it at once instead of depending on its 5 s
/// retry (on Windows the stopped agent's pipe closes a moment after it
/// stopped, later on a loaded runner; issue #730).
fn endpoint_released(paths: &AgentPaths) {
    assert!(
        paths.endpoint().wait_released(TIMEOUT),
        "the endpoint of the agent stopped before is still there after {TIMEOUT:?}"
    );
}

async fn agent_key(paths: &AgentPaths) -> DatabaseKey {
    match request(paths, Request::GetDatabaseKey).await.unwrap() {
        Response::DatabaseKey { key } => DatabaseKey::from_hex(key.expose()).unwrap(),
        other => panic!("unexpected {other:?}"),
    }
}

fn with_keys(keys: &MemoryKeyStore) -> Extras {
    Extras {
        keys: Some(keys.clone()),
        ..Extras::default()
    }
}

fn unlocked(status: &AgentStatus) -> bool {
    status.security == SecurityState::Unlocked
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_install_opens_without_a_password_and_after_restarts() {
    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    let status = wait_for(&paths, unlocked).await;
    assert_eq!(status.protection, Some(ProtectionMode::SystemManaged));
    assert_eq!(status.lock_reason, None);
    assert_eq!(keys.ids().len(), 1);

    // Configure something through the key the app would receive.
    let key = agent_key(&paths).await;
    let profile = {
        let store = SqliteStore::open(&paths.database, &Encryption::Key(key.clone())).unwrap();
        let profile = Profile::new("Home");
        store.save_profile(&profile).unwrap();
        store.set_active_profile(Some(profile.id)).unwrap();
        profile
    };
    stop_agent(&paths, running).await;

    // A restart (login): unlocked again, the active profile is restored,
    // and no new key was created.
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    let status = wait_for(&paths, unlocked).await;
    assert_eq!(status.active_profile.map(|p| p.id), Some(profile.id));
    assert!(agent_key(&paths).await.matches(&key));
    assert_eq!(keys.ids().len(), 1);
    stop_agent(&paths, running).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unavailable_credential_store_is_a_clear_locked_state() {
    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    wait_for(&paths, unlocked).await;
    stop_agent(&paths, running).await;

    for missing in [false, true] {
        if missing {
            // The entry was deleted, e.g. the keychain was reset.
            keys.set_unavailable(false);
            assert_eq!(keys.ids().len(), 1);
            keys.clear();
        } else {
            keys.set_unavailable(true);
        }
        let running =
            start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
        let status = wait_for(&paths, |s| {
            !s.waiting_for_key_store && s.security_problem.is_some()
        })
        .await;
        assert_eq!(status.security, SecurityState::Locked);
        assert_eq!(status.lock_reason, Some(LockReason::KeyUnavailable));
        assert_eq!(status.protection, Some(ProtectionMode::SystemManaged));
        assert!(matches!(
            request(&paths, Request::ListProfiles).await,
            Err(ClientError::Agent(e)) if e.code == ErrorCode::Locked
        ));
        // Retrying while the store is still unavailable fails again, without
        // creating a new key or a new database.
        assert!(request(&paths, Request::SystemUnlock).await.is_err());
        assert!(paths.database.exists());
        stop_agent(&paths, running).await;
    }
    assert_eq!(keys.ids(), Vec::new(), "no replacement key was created");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retrying_after_the_store_becomes_available_unlocks() {
    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    wait_for(&paths, unlocked).await;
    stop_agent(&paths, running).await;

    keys.set_unavailable(true);
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    wait_for(&paths, |s| {
        s.lock_reason == Some(LockReason::KeyUnavailable)
    })
    .await;
    keys.set_unavailable(false);
    request(&paths, Request::SystemUnlock).await.unwrap();
    let status = wait_for(&paths, unlocked).await;
    assert_eq!(status.security_problem, None);
    stop_agent(&paths, running).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_credential_store_on_first_run_creates_nothing() {
    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    keys.set_unavailable(true);
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    let status = wait_for(&paths, |s| s.security_problem.is_some()).await;
    assert_eq!(status.security, SecurityState::Uninitialized);
    assert!(!paths.database.exists());
    assert!(
        !paths
            .database
            .with_file_name("deckpilot.vault.json")
            .exists()
    );
    stop_agent(&paths, running).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_password_database_switches_to_a_system_key() {
    let _watchdog = watch();
    let paths = temp_paths();
    let (profile, key) = seed(&paths);
    let keys = MemoryKeyStore::new();
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    // Password protection: the agent waits for the app.
    let status = wait_for(&paths, |s| s.security == SecurityState::Locked).await;
    assert_eq!(status.protection, Some(ProtectionMode::Password));
    assert_eq!(status.lock_reason, Some(LockReason::Startup));
    assert_eq!(keys.ids(), Vec::new());
    unlock_agent(&paths, &key).await;

    // The current key is the proof of access.
    let wrong = deckpilot_storage::crypto::SecretKey::random().unwrap();
    assert!(matches!(
        request(&paths, Request::UseSystemKey { key: KeyMaterial::new(wrong.to_hex()) }).await,
        Err(ClientError::Agent(e)) if e.code == ErrorCode::Unauthorized
    ));
    request(
        &paths,
        Request::UseSystemKey {
            key: KeyMaterial::new(key.to_hex()),
        },
    )
    .await
    .unwrap();
    let status = wait_for(&paths, unlocked).await;
    assert_eq!(status.protection, Some(ProtectionMode::SystemManaged));
    assert_eq!(status.active_profile.map(|p| p.id), Some(profile.id));
    let new_key = agent_key(&paths).await;
    assert!(!new_key.matches(&key));
    assert_eq!(keys.ids().len(), 1);
    stop_agent(&paths, running).await;

    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    let status = wait_for(&paths, unlocked).await;
    assert_eq!(status.active_profile.map(|p| p.id), Some(profile.id));
    stop_agent(&paths, running).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_switch_leaves_the_password_protection() {
    let _watchdog = watch();
    let paths = temp_paths();
    let (_, key) = seed(&paths);
    let keys = MemoryKeyStore::new();
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    wait_for(&paths, |s| s.security == SecurityState::Locked).await;
    unlock_agent(&paths, &key).await;
    keys.set_unavailable(true);
    assert!(
        request(
            &paths,
            Request::UseSystemKey {
                key: KeyMaterial::new(key.to_hex()),
            },
        )
        .await
        .is_err()
    );
    // Still open with the old key and still protected by the password.
    let status = wait_for(&paths, unlocked).await;
    assert_eq!(status.protection, Some(ProtectionMode::Password));
    assert!(agent_key(&paths).await.matches(&key));
    stop_agent(&paths, running).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locks_after_inactivity_and_sleep_when_configured() {
    use deckpilot_storage::policy::{AutoLock, SecurityPolicy, set_security_policy};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    let offset = Arc::new(AtomicU64::new(0));
    let clock: Clock = {
        let offset = offset.clone();
        Arc::new(move || {
            std::time::SystemTime::now() + Duration::from_secs(offset.load(Ordering::SeqCst))
        })
    };
    let extras = || Extras {
        keys: Some(keys.clone()),
        clock: Some(clock.clone()),
        ..Extras::default()
    };
    let running = start_agent_with(paths.clone(), MockBackend::new(), extras()).unwrap();
    wait_for(&paths, unlocked).await;
    let key = agent_key(&paths).await;
    let store = SqliteStore::open(&paths.database, &Encryption::Key(key)).unwrap();

    // Default: never locks, however long it is idle.
    offset.fetch_add(3 * 60 * 60, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(unlocked(&agent_status(&paths).await.unwrap()));

    // After 15 minutes without activity.
    let policy = |auto_lock| SecurityPolicy {
        auto_lock,
        ..SecurityPolicy::default()
    };
    set_security_policy(&store, &policy(AutoLock::Idle15Minutes)).unwrap();
    request(&paths, Request::ReloadConfiguration).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(unlocked(&agent_status(&paths).await.unwrap()));
    offset.fetch_add(16 * 60, Ordering::SeqCst);
    let status = wait_for(&paths, |s| s.security == SecurityState::Locked).await;
    assert_eq!(status.lock_reason, Some(LockReason::Idle));

    // Unlocking again with the system key (after the app checked presence).
    request(&paths, Request::SystemUnlock).await.unwrap();
    wait_for(&paths, unlocked).await;

    // When the computer sleeps: a jump of the wall clock between checks.
    set_security_policy(&store, &policy(AutoLock::Sleep)).unwrap();
    request(&paths, Request::ReloadConfiguration).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(unlocked(&agent_status(&paths).await.unwrap()));
    offset.fetch_add(10 * 60, Ordering::SeqCst);
    let status = wait_for(&paths, |s| s.security == SecurityState::Locked).await;
    assert_eq!(status.lock_reason, Some(LockReason::Sleep));
    drop(store);
    stop_agent(&paths, running).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_legacy_database_is_encrypted_with_a_system_key() {
    let _watchdog = watch();
    let paths = temp_paths();
    {
        let store = SqliteStore::open(&paths.database, &Encryption::None).unwrap();
        store.save_profile(&Profile::new("Old")).unwrap();
    }
    let keys = MemoryKeyStore::new();
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    let status = wait_for(&paths, unlocked).await;
    assert_eq!(status.protection, Some(ProtectionMode::SystemManaged));
    assert_eq!(status.profiles.len(), 1);
    // The original is kept until the user removes it.
    assert!(
        paths
            .database
            .with_file_name("deckpilot.unencrypted-backup.db")
            .exists()
    );
    stop_agent(&paths, running).await;
}

/// A system-key configuration with an active profile, project and layout,
/// as the user left it. Returns the profile and its stored active project.
fn system_configuration(
    paths: &AgentPaths,
    keys: &MemoryKeyStore,
) -> (Profile, deckpilot_core::ProjectId) {
    let key = Vault::new(&paths.database).initialize_system(keys).unwrap();
    let store = SqliteStore::open(&paths.database, &Encryption::Key(key)).unwrap();
    let mut profile = Profile::new("Work");
    for key in ["SHOP", "CMR"] {
        profile
            .add_project(Project::new(ProjectKey::new(key).unwrap(), key))
            .unwrap();
    }
    let layout = DeviceLayout::generate("Main", &models::stream_deck_mk2(), &profile);
    let layout_id = layout.id;
    profile.layouts.push(layout);
    profile.activate_layout(layout_id).unwrap();
    store.save_profile(&profile).unwrap();
    store.set_active_profile(Some(profile.id)).unwrap();
    let cmr = profile.projects[1].id;
    store.set_active_project(profile.id, Some(cmr)).unwrap();
    (profile, cmr)
}

/// The profile and its layouts are back. No project is shown without the
/// Projects plugin.
fn restored(status: &AgentStatus, profile: &Profile) -> bool {
    status.security == SecurityState::Unlocked
        && status.active_profile.as_ref().map(|p| p.id) == Some(profile.id)
        && status.active_project.is_none()
        && status.devices.iter().any(|d| {
            matches!(&d.layout, LayoutStatus::Compatible { layout, .. } if *layout == profile.layouts[0].id)
        })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unlocking_restores_profile_project_and_layouts() {
    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    let (profile, project) = system_configuration(&paths, &keys);
    let mock = MockBackend::new();
    mock.plug(&models::stream_deck_mk2(), "TEST-0001");
    // Login: the agent opens the configuration by itself.
    let running = start_agent_with(paths.clone(), mock.clone(), with_keys(&keys)).unwrap();
    wait_for(&paths, |s| restored(s, &profile)).await;
    // After a lock and an unlock, everything is back as it was, and the
    // stored active project is kept.
    request(&paths, Request::Lock).await.unwrap();
    let locked = wait_for(&paths, |s| s.security == SecurityState::Locked).await;
    assert_eq!(locked.active_profile, None);
    request(&paths, Request::SystemUnlock).await.unwrap();
    wait_for(&paths, |s| restored(s, &profile)).await;
    let store =
        SqliteStore::open(&paths.database, &Encryption::Key(agent_key(&paths).await)).unwrap();
    assert_eq!(store.active_project(profile.id).unwrap(), Some(project));
    stop_agent(&paths, running).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn locks_when_the_screen_locks_where_it_can_be_detected() {
    use deckpilot_storage::policy::{AutoLock, SecurityPolicy, set_security_policy};

    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    let screen = std::sync::Arc::new(ScriptedScreenLock::default());
    let extras = || Extras {
        keys: Some(keys.clone()),
        screen: Some(screen.clone()),
        ..Extras::default()
    };
    let running = start_agent_with(paths.clone(), MockBackend::new(), extras()).unwrap();
    let status = wait_for(&paths, unlocked).await;
    assert!(status.screen_lock_detection);
    let store =
        SqliteStore::open(&paths.database, &Encryption::Key(agent_key(&paths).await)).unwrap();

    // Not configured: the screen lock is ignored.
    screen.set_locked(true);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(unlocked(&agent_status(&paths).await.unwrap()));
    screen.set_locked(false);

    set_security_policy(
        &store,
        &SecurityPolicy {
            auto_lock: AutoLock::ScreenLock,
            ..SecurityPolicy::default()
        },
    )
    .unwrap();
    request(&paths, Request::ReloadConfiguration).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    screen.set_locked(true);
    let status = wait_for(&paths, |s| s.security == SecurityState::Locked).await;
    assert_eq!(status.lock_reason, Some(LockReason::ScreenLocked));

    // Unlocking while the screen is still locked does not lock again; the
    // next screen lock does.
    request(&paths, Request::SystemUnlock).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(unlocked(&agent_status(&paths).await.unwrap()));
    screen.set_locked(false);
    tokio::time::sleep(Duration::from_millis(200)).await;
    screen.set_locked(true);
    wait_for(&paths, |s| s.lock_reason == Some(LockReason::ScreenLocked)).await;
    drop(store);
    stop_agent(&paths, running).await;

    // Without a monitor, detection is reported as unavailable.
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    assert!(!wait_for(&paths, unlocked).await.screen_lock_detection);
    stop_agent(&paths, running).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_store_is_retried_but_a_refusal_is_not() {
    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    wait_for(&paths, unlocked).await;
    stop_agent(&paths, running).await;

    // The keyring daemon is not up yet at login: retried by itself.
    keys.set_unreachable(true);
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    wait_for(&paths, |s| {
        s.lock_reason == Some(LockReason::KeyUnavailable)
    })
    .await;
    keys.set_unreachable(false);
    let status = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = agent_status(&paths).await
                && unlocked(&status)
            {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("unlocked after the store became reachable");
    assert_eq!(status.security_problem, None);
    stop_agent(&paths, running).await;

    // Refused (locked keychain, cancelled prompt): asked once, not again.
    keys.set_unavailable(true);
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    wait_for(&paths, |s| {
        s.lock_reason == Some(LockReason::KeyUnavailable)
    })
    .await;
    let attempts = keys.attempts();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(keys.attempts(), attempts, "a refusal is not retried");
    stop_agent(&paths, running).await;
}

/// A lock stands against an automatic retry of the credential store that
/// was scheduled before it: only the user (through the app) unlocks again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_scheduled_before_a_lock_does_not_unlock() {
    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    wait_for(&paths, unlocked).await;
    stop_agent(&paths, running).await;

    // Unreachable at login: a retry is scheduled (after 2 s).
    keys.set_unreachable(true);
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    wait_for(&paths, |s| {
        s.lock_reason == Some(LockReason::KeyUnavailable)
    })
    .await;
    // The user tries again in the app before the retry is due, then locks.
    keys.set_unreachable(false);
    request(&paths, Request::SystemUnlock).await.unwrap();
    wait_for(&paths, unlocked).await;
    request(&paths, Request::Lock).await.unwrap();
    let status = wait_for(&paths, |s| s.security == SecurityState::Locked).await;
    assert_eq!(status.lock_reason, Some(LockReason::Requested));
    // The retry that was scheduled before comes and goes.
    tokio::time::sleep(Duration::from_secs(4)).await;
    let status = agent_status(&paths).await.unwrap();
    assert_eq!(status.security, SecurityState::Locked, "{status:?}");
    assert_eq!(status.lock_reason, Some(LockReason::Requested));
    assert!(agent_key_refused(&paths).await);
    stop_agent(&paths, running).await;
}

/// A credential store whose reads wait until they are let through.
#[derive(Debug, Clone)]
struct HeldKeyStore {
    keys: MemoryKeyStore,
    held: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl HeldKeyStore {
    fn new(keys: &MemoryKeyStore) -> Self {
        Self {
            keys: keys.clone(),
            held: std::sync::Arc::new((std::sync::Mutex::new(true), std::sync::Condvar::new())),
        }
    }

    fn release(&self) {
        let (held, changed) = &*self.held;
        *held.lock().unwrap() = false;
        changed.notify_all();
    }
}

impl deckpilot_keystore::KeyStore for HeldKeyStore {
    fn name(&self) -> String {
        self.keys.name()
    }

    fn load(
        &self,
        id: &deckpilot_keystore::KeyId,
    ) -> Result<deckpilot_keystore::Secret, deckpilot_keystore::KeyStoreError> {
        let (held, changed) = &*self.held;
        let guard = held.lock().unwrap();
        drop(changed.wait_while(guard, |held| *held).unwrap());
        self.keys.load(id)
    }

    fn store(
        &self,
        id: &deckpilot_keystore::KeyId,
        secret: &deckpilot_keystore::Secret,
    ) -> Result<(), deckpilot_keystore::KeyStoreError> {
        self.keys.store(id, secret)
    }

    fn delete(
        &self,
        id: &deckpilot_keystore::KeyId,
    ) -> Result<(), deckpilot_keystore::KeyStoreError> {
        self.keys.delete(id)
    }
}

/// A lock that comes while the system key is being read (e.g. a slow
/// keychain at login) stands: the read that finishes afterwards does not
/// open the configuration.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lock_during_a_key_read_stands() {
    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    wait_for(&paths, unlocked).await;
    stop_agent(&paths, running).await;

    let held = HeldKeyStore::new(&keys);
    let running = start_agent_with(
        paths.clone(),
        MockBackend::new(),
        Extras {
            key_store: Some(std::sync::Arc::new(held.clone())),
            ..Extras::default()
        },
    )
    .unwrap();
    wait_for(&paths, |s| s.waiting_for_key_store).await;
    request(&paths, Request::Lock).await.unwrap();
    held.release();
    wait_for(&paths, |s| !s.waiting_for_key_store).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let status = agent_status(&paths).await.unwrap();
    assert_eq!(status.security, SecurityState::Locked, "{status:?}");
    assert_eq!(status.lock_reason, Some(LockReason::Requested));
    assert!(agent_key_refused(&paths).await);
    // Asking again (the app, after the user's authentication) unlocks.
    request(&paths, Request::SystemUnlock).await.unwrap();
    wait_for(&paths, unlocked).await;
    stop_agent(&paths, running).await;
}

/// Whether the agent refuses to hand out the database key.
async fn agent_key_refused(paths: &AgentPaths) -> bool {
    request(paths, Request::GetDatabaseKey).await.is_err()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_database_is_reported_not_replaced() {
    let _watchdog = watch();
    let paths = temp_paths();
    let keys = MemoryKeyStore::new();
    system_configuration(&paths, &keys);
    std::fs::remove_file(&paths.database).unwrap();
    let running = start_agent_with(paths.clone(), MockBackend::new(), with_keys(&keys)).unwrap();
    let status = wait_for(&paths, |s| s.security_problem.is_some()).await;
    assert_eq!(status.security, SecurityState::Uninitialized);
    assert!(status.security_problem.unwrap().contains("missing"));
    assert!(request(&paths, Request::SystemUnlock).await.is_err());
    assert!(!paths.database.exists());
    assert_eq!(keys.ids().len(), 1);
    stop_agent(&paths, running).await;
}

/// A graph workflow that waits `ms` and then announces the project.
fn waiting_workflow(profile: &Profile, ms: u32) -> deckpilot_core::Workflow {
    let mut workflow = deckpilot_core::Workflow::new("Wait and announce");
    workflow.graph = Some(
        serde_json::from_value(json!({
            "version": 1,
            "nodes": [
                {"id": "start", "type": "trigger"},
                {"id": "wait", "type": "delay", "ms": ms},
                {"id": "announce", "type": "action", "action": profile.actions[1].id},
            ],
            "edges": [
                {"from": "start", "to": "wait"},
                {"from": "wait", "to": "announce"},
            ],
        }))
        .unwrap(),
    );
    workflow
}

/// Adds `workflow` to the agent's profile and reloads it.
async fn add_workflow(agent: &TestAgent, workflow: deckpilot_core::Workflow) {
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    profile.workflows.push(workflow);
    agent.store().save_profile(&profile).unwrap();
    agent
        .client()
        .await
        .request(Request::ReloadConfiguration)
        .await
        .unwrap();
}

/// Events of one execution until it finished.
async fn execution_events(
    client: &mut AgentClient,
    id: deckpilot_core::ExecutionId,
) -> (Vec<AgentEvent>, deckpilot_core::ExecutionSummary) {
    let mut events = Vec::new();
    loop {
        let event = tokio::time::timeout(TIMEOUT, client.next_event())
            .await
            .expect("execution events in time")
            .unwrap();
        match event {
            AgentEvent::ExecutionFinished { execution } if execution.id == id => {
                return (events, execution);
            }
            AgentEvent::ExecutionProgress { execution, .. } if execution == id => {
                events.push(event);
            }
            _ => {}
        }
    }
}

async fn start_workflow(
    client: &mut AgentClient,
    workflow: deckpilot_core::WorkflowId,
) -> deckpilot_core::ExecutionSummary {
    match client
        .request(Request::StartWorkflow { workflow })
        .await
        .unwrap()
    {
        Response::ExecutionStarted { execution } => execution,
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_workflows_in_the_background_with_progress_and_history() {
    let agent = setup().await;
    let workflow = deckpilot_core::Workflow::new("Ping and announce")
        .step(agent.work.actions[0].id, deckpilot_core::OnFailure::Stop)
        .step(agent.work.actions[1].id, deckpilot_core::OnFailure::Stop);
    let workflow_id = workflow.id;
    add_workflow(&agent, workflow).await;

    let mut events = agent.client().await;
    events.subscribe().await.unwrap();
    let mut client = agent.client().await;
    let started = start_workflow(&mut client, workflow_id).await;
    assert_eq!(started.state, deckpilot_core::ExecutionState::Running);
    assert_eq!(started.total_nodes, 2);
    assert_eq!(started.trigger, deckpilot_core::ExecutionTrigger::App);

    let (progress, finished) = execution_events(&mut events, started.id).await;
    // Started and finished per step, with real counts.
    assert_eq!(progress.len(), 4);
    let Some(AgentEvent::ExecutionProgress {
        completed, total, ..
    }) = progress.last()
    else {
        panic!("expected progress")
    };
    assert_eq!((*completed, *total), (2, 2));
    assert_eq!(finished.state, deckpilot_core::ExecutionState::Succeeded);
    assert_eq!(finished.completed_nodes, 2);
    assert!(finished.finished_at.is_some());
    // The run started with the stored active project and left it alone.
    assert_eq!(finished.initial_project, Some(agent.work.projects[1].id));
    assert!(
        matches!(
            finished.project,
            None | Some(deckpilot_core::ProjectOutcome::Unchanged)
        ),
        "{finished:?}"
    );

    let Response::Execution { execution } = client
        .request(Request::GetExecution {
            execution: started.id,
        })
        .await
        .unwrap()
    else {
        panic!("expected an execution")
    };
    let nodes: Vec<_> = execution.nodes.iter().map(|n| n.node.to_string()).collect();
    assert_eq!(nodes, ["step_1", "step_2"]);
    assert_eq!(execution.nodes[0].message, "ping");
    assert_eq!(execution.nodes[1].message, "CMR");

    // Recorded in the encrypted database.
    let stored = agent.store().execution(started.id).unwrap().unwrap();
    assert_eq!(
        stored.summary.state,
        deckpilot_core::ExecutionState::Succeeded
    );
    let Response::Executions { executions } = client
        .request(Request::ListExecutions {
            workflow: Some(workflow_id),
            limit: None,
        })
        .await
        .unwrap()
    else {
        panic!("expected executions")
    };
    assert_eq!(executions.len(), 1);

    client
        .request(Request::ClearExecutionHistory { workflow: None })
        .await
        .unwrap();
    assert!(agent.store().execution(started.id).unwrap().is_none());
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn running_workflows_can_be_cancelled_and_do_not_block_the_agent() {
    let agent = setup().await;
    let workflow = waiting_workflow(&agent.work, 60_000);
    let workflow_id = workflow.id;
    add_workflow(&agent, workflow).await;

    let mut events = agent.client().await;
    events.subscribe().await.unwrap();
    let mut client = agent.client().await;
    let started = start_workflow(&mut client, workflow_id).await;

    // The agent keeps answering while the workflow waits.
    let begun = std::time::Instant::now();
    agent.status().await;
    assert!(begun.elapsed() < Duration::from_secs(5));
    // A workflow runs once at a time.
    let again = client
        .request(Request::StartWorkflow {
            workflow: workflow_id,
        })
        .await;
    assert!(matches!(again, Err(ClientError::Agent(e)) if e.message.contains("already running")));
    let Response::Executions { executions } = client
        .request(Request::ListExecutions {
            workflow: None,
            limit: Some(10),
        })
        .await
        .unwrap()
    else {
        panic!("expected executions")
    };
    assert_eq!(executions[0].state, deckpilot_core::ExecutionState::Running);

    client
        .request(Request::CancelExecution {
            execution: started.id,
        })
        .await
        .unwrap();
    let (_, finished) = execution_events(&mut events, started.id).await;
    assert_eq!(finished.state, deckpilot_core::ExecutionState::Cancelled);
    let record = agent.store().execution(started.id).unwrap().unwrap();
    assert!(
        record.nodes.iter().all(|n| n.node.as_str() == "start"
            || n.status == deckpilot_core::graph::NodeStatus::Cancelled),
        "{:?}",
        record.nodes
    );
    let unknown = client
        .request(Request::CancelExecution {
            execution: started.id,
        })
        .await;
    assert!(matches!(unknown, Err(ClientError::Agent(e)) if e.code == ErrorCode::NotFound));
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_bound_workflows_run_in_the_background() {
    let agent = setup().await;
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let workflow = waiting_workflow(&profile, 10);
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    profile.layouts[0].pages[0]
        .bindings
        .push(deckpilot_core::ControlBinding {
            control: ControlId::Key { index: 5 },
            trigger: deckpilot_core::Trigger::Press,
            target: deckpilot_core::BindingTarget::Workflow {
                workflow: workflow_id,
            },
            label: None,
            appearance: None,
        });
    agent.store().save_profile(&profile).unwrap();
    let mut events = agent.client().await;
    events.subscribe().await.unwrap();
    let mut client = agent.client().await;
    client.request(Request::ReloadConfiguration).await.unwrap();
    client
        .request(Request::SimulateInput {
            device: agent.device.clone(),
            control: ControlId::Key { index: 5 },
            input: ControlInput::Press,
        })
        .await
        .unwrap();
    let started = loop {
        if let AgentEvent::ExecutionStarted { execution } =
            tokio::time::timeout(TIMEOUT, events.next_event())
                .await
                .unwrap()
                .unwrap()
        {
            break execution;
        }
    };
    assert_eq!(started.workflow, workflow_id);
    assert_eq!(started.trigger, deckpilot_core::ExecutionTrigger::Device);
    let (_, finished) = execution_events(&mut events, started.id).await;
    assert_eq!(finished.state, deckpilot_core::ExecutionState::Succeeded);
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_of_a_stopped_agent_are_recorded_as_interrupted() {
    let _watchdog = watch();
    let agent = setup().await;
    let workflow = waiting_workflow(&agent.work, 60_000);
    let workflow_id = workflow.id;
    add_workflow(&agent, workflow).await;
    let mut client = agent.client().await;
    let started = start_workflow(&mut client, workflow_id).await;
    assert_eq!(
        agent
            .store()
            .execution(started.id)
            .unwrap()
            .unwrap()
            .summary
            .state,
        deckpilot_core::ExecutionState::Running
    );

    // A record left running by an agent that crashed is marked when the
    // database is opened.
    let profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let crashed = deckpilot_core::ExecutionRecord::start(
        deckpilot_core::ExecutionId::new(),
        profile.workflow(workflow_id).unwrap(),
        &profile,
        deckpilot_core::ExecutionTrigger::Device,
        1,
    );
    agent.store().save_execution(&crashed).unwrap();

    let (paths, key, mock) = (agent.paths.clone(), agent.key.clone(), agent.mock.clone());
    // Clients close their connections before the agent is restarted (see
    // `single_instance_shutdown_and_client_reconnect`).
    drop(client);
    // Stopping the agent interrupts the run that is still waiting.
    agent.shutdown().await;
    let record = SqliteStore::open(&paths.database, &Encryption::Key(key.clone()))
        .unwrap()
        .execution(started.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        record.summary.state,
        deckpilot_core::ExecutionState::Interrupted
    );

    let running = start_agent(paths.clone(), mock).unwrap();
    unlock_agent(&paths, &key).await;
    wait_for(&paths, unlocked).await;
    let record = SqliteStore::open(&paths.database, &Encryption::Key(key))
        .unwrap()
        .execution(crashed.summary.id)
        .unwrap()
        .unwrap();
    assert_eq!(
        record.summary.state,
        deckpilot_core::ExecutionState::Interrupted
    );
    stop_agent(&paths, running).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn older_clients_do_not_receive_execution_events() {
    let agent = setup().await;
    let workflow = waiting_workflow(&agent.work, 10);
    let workflow_id = workflow.id;
    add_workflow(&agent, workflow).await;
    let mut old = AgentClient::connect_with_protocol(&agent.paths, ClientKind::Other, 4)
        .await
        .unwrap();
    old.subscribe().await.unwrap();
    let mut client = agent.client().await;
    // `runWorkflow` still answers with the report when the run ends.
    let Response::WorkflowReport { report } = client
        .request(Request::RunWorkflow {
            workflow: workflow_id,
        })
        .await
        .unwrap()
    else {
        panic!("expected a report")
    };
    assert_eq!(report.status, ActionStatus::Succeeded);
    // Only events of protocol 4 arrived.
    while let Ok(Ok(event)) =
        tokio::time::timeout(Duration::from_millis(300), old.next_event()).await
    {
        assert!(event.since_protocol() <= 4, "{event:?}");
    }
    agent.shutdown().await;
}

async fn execution(
    client: &mut AgentClient,
    id: deckpilot_core::ExecutionId,
) -> deckpilot_core::ExecutionRecord {
    match client
        .request(Request::GetExecution { execution: id })
        .await
        .unwrap()
    {
        Response::Execution { execution } => *execution,
        other => panic!("unexpected {other:?}"),
    }
}

fn announced(record: &deckpilot_core::ExecutionRecord) -> String {
    record
        .nodes
        .iter()
        .find(|n| n.node.as_str() == "announce")
        .map(|n| n.message.clone())
        .unwrap_or_default()
}

/// Without the Projects plugin no run switches the project (switching runs
/// in workflows: `plugins_projects.rs`); concurrent runs each start with
/// the stored active project, and the application's stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_runs_start_with_the_stored_project() {
    let agent = setup().await;
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let slow = waiting_workflow(&profile, 400);
    let mut fast = waiting_workflow(&profile, 100);
    fast.name = "Wait briefly and announce".into();
    let (slow_id, fast_id) = (slow.id, fast.id);
    profile.workflows.extend([slow, fast]);
    agent.store().save_profile(&profile).unwrap();
    let mut events = agent.client().await;
    events.subscribe().await.unwrap();
    let mut client = agent.client().await;
    client.request(Request::ReloadConfiguration).await.unwrap();

    let first = start_workflow(&mut client, slow_id).await;
    let second = start_workflow(&mut client, fast_id).await;
    let cmr = agent.work.projects[1].id;
    assert_eq!(first.initial_project, Some(cmr));
    assert_eq!(second.initial_project, Some(cmr));
    let mut finished = Vec::new();
    while finished.len() < 2 {
        if let AgentEvent::ExecutionFinished { execution } =
            tokio::time::timeout(TIMEOUT, events.next_event())
                .await
                .unwrap()
                .unwrap()
        {
            finished.push(execution.id);
        }
    }
    for id in [first.id, second.id] {
        let record = execution(&mut client, id).await;
        assert_eq!(announced(&record), "CMR");
    }
    assert_eq!(agent.status().await.active_project, None);
    assert_eq!(
        agent.store().active_project(agent.work.id).unwrap(),
        Some(cmr)
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_interrupts_a_running_action_at_once() {
    let agent = setup().await;
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let wait = registry()
        .create_instance(
            "Wait a while",
            general::wait_id(),
            &ActionParameters::new().with("seconds", deckpilot_core::ParameterValue::Integer(300)),
        )
        .unwrap();
    let wait_id = wait.id;
    profile.actions.push(wait);
    let mut workflow = deckpilot_core::Workflow::new("Long wait");
    workflow.graph = Some(
        serde_json::from_value(json!({
            "version": 1,
            "nodes": [
                {"id": "start", "type": "trigger"},
                {"id": "wait", "type": "action", "action": wait_id},
            ],
            "edges": [{"from": "start", "to": "wait"}],
        }))
        .unwrap(),
    );
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    agent.store().save_profile(&profile).unwrap();
    let mut events = agent.client().await;
    events.subscribe().await.unwrap();
    let mut client = agent.client().await;
    client.request(Request::ReloadConfiguration).await.unwrap();

    let run = start_workflow(&mut client, workflow_id).await;
    // Wait until the action runs and reports progress.
    loop {
        if let AgentEvent::ExecutionProgress {
            event: deckpilot_core::graph::ExecutionEvent::NodeProgress { .. },
            ..
        } = tokio::time::timeout(TIMEOUT, events.next_event())
            .await
            .unwrap()
            .unwrap()
        {
            break;
        }
    }
    let begun = std::time::Instant::now();
    client
        .request(Request::CancelExecution { execution: run.id })
        .await
        .unwrap();
    let (_, finished) = execution_events(&mut events, run.id).await;
    assert!(
        begun.elapsed() < Duration::from_secs(3),
        "{:?}",
        begun.elapsed()
    );
    assert_eq!(finished.state, deckpilot_core::ExecutionState::Cancelled);
    let record = execution(&mut client, run.id).await;
    let node = record
        .nodes
        .iter()
        .find(|n| n.node.as_str() == "wait")
        .unwrap();
    assert_eq!(node.status, deckpilot_core::graph::NodeStatus::Cancelled);
    assert_eq!(node.error.as_ref().unwrap().code, "cancelled");
    agent.shutdown().await;
}

/// A workflow running `system.run-command` with the platform's shell
/// bound as the `tools.shell` resource.
fn command_workflow(agent: &TestAgent, script: &str) -> deckpilot_core::WorkflowId {
    let mut machine = agent
        .store()
        .load_machine_config()
        .unwrap()
        .unwrap_or_else(|| deckpilot_core::MachineConfig::new(Os::current()));
    machine.set_binding(deckpilot_core::MachineResourceBinding {
        key: deckpilot_core::ResourceKey::new("tools.shell").unwrap(),
        kind: deckpilot_core::ResourceKind::Other,
        value: if cfg!(windows) { "cmd" } else { "sh" }.into(),
    });
    agent.store().save_machine_config(&machine).unwrap();
    let arguments = if cfg!(windows) {
        format!("/C\n{script}")
    } else {
        format!("-c\n{script}")
    };
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let action = registry()
        .create_instance(
            "Print",
            deckpilot_modules::system::actions::id(deckpilot_modules::system::actions::RUN_COMMAND),
            &ActionParameters::new()
                .with(
                    "program",
                    deckpilot_core::ParameterValue::Resource(deckpilot_core::ResourceRef::Fixed {
                        key: deckpilot_core::ResourceKey::new("tools.shell").unwrap(),
                    }),
                )
                .with("arguments", deckpilot_core::ParameterValue::Text(arguments)),
        )
        .unwrap();
    let mut workflow = deckpilot_core::Workflow::new("Run a command");
    workflow.graph = Some(
        serde_json::from_value(json!({
            "version": 1,
            "nodes": [
                {"id": "start", "type": "trigger"},
                {"id": "cmd", "type": "action", "action": action.id},
                {"id": "check", "type": "condition", "predicate": {
                    "type": "equals",
                    "reference": {"node": "cmd", "output": "exitCode"},
                    "value": "0",
                }},
            ],
            "edges": [
                {"from": "start", "to": "cmd"},
                {"from": "cmd", "to": "check"},
            ],
        }))
        .unwrap(),
    );
    let id = workflow.id;
    profile.actions.push(action);
    profile.workflows.push(workflow);
    agent.store().save_profile(&profile).unwrap();
    id
}

fn set_system(agent: &TestAgent, enabled: bool, allow_commands: bool) {
    agent
        .store()
        .set_module_state(
            &deckpilot_modules::system::module_id(),
            &ModuleSettings {
                enabled,
                config: ActionParameters::new().with(
                    deckpilot_modules::system::ALLOW_COMMANDS,
                    deckpilot_core::ParameterValue::Boolean(allow_commands),
                ),
            },
        )
        .unwrap();
}

fn node<'a>(
    record: &'a deckpilot_core::ExecutionRecord,
    id: &str,
) -> &'a deckpilot_core::graph::NodeReport {
    record.nodes.iter().find(|n| n.node.as_str() == id).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn system_commands_are_allowed_per_computer_and_their_output_is_not_kept() {
    let agent = setup().await;
    let workflow = command_workflow(&agent, "echo s3cret-output");
    let mut client = agent.client().await;
    client.subscribe().await.unwrap();
    client.request(Request::ReloadConfiguration).await.unwrap();

    // Off until allowed on this computer.
    let started = start_workflow(&mut client, workflow).await;
    let (_, finished) = execution_events(&mut client, started.id).await;
    assert_eq!(finished.state, deckpilot_core::ExecutionState::Failed);
    let record = agent.store().execution(started.id).unwrap().unwrap();
    let error = node(&record, "cmd").error.clone().unwrap();
    assert_eq!(error.action_code.as_deref(), Some("commands-disabled"));

    set_system(&agent, true, true);
    client.request(Request::ReloadConfiguration).await.unwrap();
    let started = start_workflow(&mut client, workflow).await;
    let (events, finished) = execution_events(&mut client, started.id).await;
    assert_eq!(
        finished.state,
        deckpilot_core::ExecutionState::Succeeded,
        "{}",
        finished.message
    );
    let record = agent.store().execution(started.id).unwrap().unwrap();
    let cmd = node(&record, "cmd");
    // Later nodes saw the output (the condition passed on the exit code);
    // history and live events never contain the program's output.
    assert_eq!(cmd.output["exitCode"], "0");
    assert!(!cmd.output.contains_key("stdout"));
    let stored = serde_json::to_string(&record).unwrap();
    let live = serde_json::to_string(&events).unwrap();
    assert!(!stored.contains("s3cret-output") && !live.contains("s3cret-output"));

    // Disabling the module stops its actions without touching them: the
    // run is refused before it starts.
    set_system(&agent, false, true);
    client.request(Request::ReloadConfiguration).await.unwrap();
    let refused = client.request(Request::StartWorkflow { workflow }).await;
    assert!(
        matches!(&refused, Err(ClientError::Agent(e)) if e.message.contains("System module is disabled")),
        "{refused:?}"
    );
    let stored = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    assert!(stored.workflow(workflow).is_some());
    drop(client);
    agent.shutdown().await;
}

/// Stops the [`json_server`] and closes its listener when dropped.
struct JsonServer {
    port: u16,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for JsonServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A server on 127.0.0.1 that answers every request with a JSON body and
/// records the requests it received, one connection at a time.
fn json_server() -> (JsonServer, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    let listener = http_support::bind_local();
    let port = listener.local_addr().unwrap().port();
    // Polled, so that stopping never needs a connection of its own.
    listener.set_nonblocking(true).unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let shared = seen.clone();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::spawn(move || {
        while !flag.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            // Accepted sockets may inherit non-blocking mode.
            let _ = stream.set_nonblocking(false);
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                head.push_str(&line);
            }
            shared.lock().unwrap().push(head);
            let body = r#"{"build":"green","secretInBody":"b0dy-secret"}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let server = JsonServer {
        port,
        stop,
        thread: Some(thread),
    };
    (server, seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_requests_use_stored_credentials_and_keep_bodies_out_of_history() {
    let agent = setup().await;
    let (server, seen) = json_server();
    let port = server.port;
    agent
        .store()
        .set_credential(
            &deckpilot_core::CredentialId::new("ci.token").unwrap(),
            "CI",
            Some(&deckpilot_core::Secret::new("t0ken-secret")),
        )
        .unwrap();
    agent
        .store()
        .set_module_state(
            &deckpilot_modules::http::module_id(),
            &ModuleSettings {
                enabled: true,
                config: ActionParameters::new().with(
                    deckpilot_modules::http::PRIVATE_HOSTS,
                    deckpilot_core::ParameterValue::Text("127.0.0.1".into()),
                ),
            },
        )
        .unwrap();
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let request = registry()
        .create_instance(
            "Build status",
            deckpilot_modules::http::actions::id(deckpilot_modules::http::actions::REQUEST),
            &ActionParameters::new()
                .with(
                    "url",
                    deckpilot_core::ParameterValue::Text(format!("http://127.0.0.1:{port}/build")),
                )
                .with(
                    "credential",
                    deckpilot_core::ParameterValue::Text("ci.token".into()),
                )
                .with(
                    "extract",
                    deckpilot_core::ParameterValue::Text("/build".into()),
                ),
        )
        .unwrap();
    let mut workflow = deckpilot_core::Workflow::new("Check the build");
    workflow.graph = Some(
        serde_json::from_value(json!({
            "version": 1,
            "nodes": [
                {"id": "start", "type": "trigger"},
                {"id": "request", "type": "action", "action": request.id},
                {"id": "green", "type": "condition", "predicate": {
                    "type": "equals",
                    "reference": {"node": "request", "output": "value"},
                    "value": "green",
                }},
            ],
            "edges": [
                {"from": "start", "to": "request"},
                {"from": "request", "to": "green"},
            ],
        }))
        .unwrap(),
    );
    let workflow_id = workflow.id;
    profile.actions.push(request);
    profile.workflows.push(workflow);
    agent.store().save_profile(&profile).unwrap();
    let mut client = agent.client().await;
    client.subscribe().await.unwrap();
    client.request(Request::ReloadConfiguration).await.unwrap();

    let started = start_workflow(&mut client, workflow_id).await;
    let (events, finished) = execution_events(&mut client, started.id).await;
    assert_eq!(
        finished.state,
        deckpilot_core::ExecutionState::Succeeded,
        "{}",
        finished.message
    );
    assert!(seen.lock().unwrap()[0].contains("authorization: Bearer t0ken-secret"));
    let record = agent.store().execution(started.id).unwrap().unwrap();
    let request = node(&record, "request");
    assert_eq!(request.output["status"], "200");
    // The condition saw the value; history and events have neither the
    // body, the extracted value nor the credential.
    let green = node(&record, "green");
    assert_eq!(green.status, deckpilot_core::graph::NodeStatus::Succeeded);
    let stored = serde_json::to_string(&record).unwrap();
    let live = serde_json::to_string(&events).unwrap();
    // Failure messages name what leaked, never the value itself.
    for (what, value) in [
        ("the credential", "t0ken-secret"),
        ("the response body", "b0dy-secret"),
        ("the extracted value", "\"value\":\"green\""),
    ] {
        assert!(!stored.contains(value), "{what} is in the history");
        assert!(!live.contains(value), "{what} is in the events");
    }
    drop(client);
    agent.shutdown().await;
}

/// A built-in HTTP request action to the local `server`, stored in the
/// agent's profile and bound to the press of key 6.
async fn http_action_on_key_6(
    agent: &TestAgent,
    server: &JsonServer,
) -> deckpilot_core::ActionInstanceId {
    agent
        .store()
        .set_module_state(
            &deckpilot_modules::http::module_id(),
            &ModuleSettings {
                enabled: true,
                config: ActionParameters::new().with(
                    deckpilot_modules::http::PRIVATE_HOSTS,
                    deckpilot_core::ParameterValue::Text("127.0.0.1".into()),
                ),
            },
        )
        .unwrap();
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let request = registry()
        .create_instance(
            "Build status",
            deckpilot_modules::http::actions::id(deckpilot_modules::http::actions::REQUEST),
            &ActionParameters::new().with(
                "url",
                deckpilot_core::ParameterValue::Text(format!(
                    "http://127.0.0.1:{}/build",
                    server.port
                )),
            ),
        )
        .unwrap();
    let id = request.id;
    profile.layouts[0].pages[0]
        .bindings
        .push(deckpilot_core::ControlBinding {
            control: ControlId::Key { index: 6 },
            trigger: deckpilot_core::Trigger::Press,
            target: deckpilot_core::BindingTarget::action(id),
            label: None,
            appearance: None,
        });
    profile.actions.push(request);
    agent.store().save_profile(&profile).unwrap();
    agent
        .client()
        .await
        .request(Request::ReloadConfiguration)
        .await
        .unwrap();
    id
}

/// How many of the requests the [`json_server`] received were for `/build`.
fn build_requests(seen: &std::sync::Mutex<Vec<String>>) -> usize {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|head| head.starts_with("GET /build "))
        .count()
}

// Actions run with "Run" and from keys are executed on the agent's own
// task, inside its runtime (workflow nodes have their own threads). In
// 0.6.0-alpha.3 an HTTP request made there ended the agent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_http_action_run_directly_succeeds_and_the_agent_keeps_running() {
    let agent = setup().await;
    let (server, seen) = json_server();
    let action = http_action_on_key_6(&agent, &server).await;
    let mut client = agent.client().await;

    for sent in 1..=2 {
        let result = within(
            "running the HTTP action",
            TIMEOUT,
            run_action(&mut client, action),
        )
        .await;
        assert!(result.is_success(), "{}", result.message);
        assert_eq!(build_requests(&seen), sent);
    }

    // The agent still answers, and stops in an orderly way when asked.
    assert!(
        agent
            .status()
            .await
            .devices
            .iter()
            .any(|d| d.state == ConnectionState::Connected)
    );
    drop(client);
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_http_action_on_a_key_succeeds_and_the_agent_keeps_running() {
    let agent = setup().await;
    assert!(agent.frames_shown());
    let (server, seen) = json_server();
    let action = http_action_on_key_6(&agent, &server).await;
    let mut subscriber = agent.client().await;
    subscriber.subscribe().await.unwrap();
    let mut client = agent.client().await;

    for pressed in 1..=2 {
        for input in [ControlInput::Press, ControlInput::Release] {
            client
                .request(Request::SimulateInput {
                    device: agent.device.clone(),
                    control: ControlId::Key { index: 6 },
                    input,
                })
                .await
                .unwrap();
        }
        let status = within("the key's HTTP action", TIMEOUT, async {
            loop {
                if let AgentEvent::ActionCompleted {
                    action: completed,
                    status,
                    ..
                } = subscriber.next_event().await.unwrap()
                    && completed == action
                {
                    break status;
                }
            }
        })
        .await;
        assert_eq!(status, ActionStatus::Succeeded);
        assert_eq!(build_requests(&seen), pressed);
    }

    // The agent still answers, and stops in an orderly way when asked.
    assert!(
        agent
            .status()
            .await
            .devices
            .iter()
            .any(|d| d.state == ConnectionState::Connected)
    );
    drop(client);
    drop(subscriber);
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notifications_reach_the_status_bar_and_the_desktop() {
    let paths = temp_paths();
    let (work, key) = seed(&paths);
    let mock = MockBackend::new();
    let device = mock.plug(&models::stream_deck_mk2(), "TEST-0001");
    let native = std::sync::Arc::new(deckpilot_core::notify::RecordingNotifier::new());
    let (task, stop) = start_agent_with(
        paths.clone(),
        mock.clone(),
        Extras {
            notifier: Some(native.clone()),
            ..Extras::default()
        },
    )
    .unwrap();
    unlock_agent(&paths, &key).await;
    let agent = TestAgent {
        paths,
        mock,
        device,
        work,
        key,
        task: Some(task),
        stop: Some(stop),
        watchdog: watch(),
    };
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let summary = registry()
        .create_instance(
            "Summary",
            deckpilot_modules::notifications::id(
                deckpilot_modules::notifications::WORKFLOW_SUMMARY,
            ),
            &ActionParameters::new(),
        )
        .unwrap();
    let mut workflow = deckpilot_core::Workflow::new("Start work");
    workflow.graph = Some(
        serde_json::from_value(json!({
            "version": 1,
            "nodes": [
                {"id": "start", "type": "trigger"},
                {"id": "announce", "type": "action", "action": profile.actions[1].id},
                {"id": "summary", "type": "action", "action": summary.id},
            ],
            "edges": [
                {"from": "start", "to": "announce"},
                {"from": "announce", "to": "summary"},
            ],
        }))
        .unwrap(),
    );
    let workflow_id = workflow.id;
    profile.actions.push(summary);
    profile.workflows.push(workflow);
    agent.store().save_profile(&profile).unwrap();

    // The configuration app is open and listening.
    let mut app = AgentClient::connect(&agent.paths, ClientKind::Desktop)
        .await
        .unwrap();
    app.subscribe().await.unwrap();
    let mut client = agent.client().await;
    client.request(Request::ReloadConfiguration).await.unwrap();
    let started = start_workflow(&mut client, workflow_id).await;
    let shown = loop {
        if let AgentEvent::Notification { notification } =
            tokio::time::timeout(TIMEOUT, app.next_event())
                .await
                .unwrap()
                .unwrap()
        {
            break notification;
        }
    };
    assert_eq!(shown.title, "Start work");
    assert!(shown.body.starts_with("1 succeeded"), "{}", shown.body);
    assert_eq!(shown.severity, deckpilot_core::notify::Severity::Success);
    let record = loop {
        let record = execution(&mut client, started.id).await;
        if record.summary.state != deckpilot_core::ExecutionState::Running {
            break record;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let node = node(&record, "summary");
    assert_eq!(node.output["desktop"], "true");
    assert_eq!(node.output["statusBar"], "true");
    assert_eq!(native.shown().len(), 1);
    drop((app, client));
    agent.shutdown().await;
}

/// The image a key of an MK.2 shows for `face`.
fn key_image(face: &deckpilot_core::KeyFace) -> deckpilot_device::Frame {
    let spec = models::stream_deck_mk2()
        .capabilities
        .keys
        .and_then(|keys| keys.image)
        .unwrap();
    deckpilot_agent::render::render(face, spec.width, spec.height)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn running_workflows_mark_and_redraw_only_their_keys() {
    use deckpilot_core::{FaceStyle, KeyFace};

    let agent = setup().await;
    assert!(agent.frames_shown());
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let workflow = waiting_workflow(&profile, 400);
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    let key = ControlId::Key { index: 5 };
    profile.layouts[0].pages[0]
        .bindings
        .push(deckpilot_core::ControlBinding {
            control: key,
            trigger: deckpilot_core::Trigger::Press,
            target: deckpilot_core::BindingTarget::Workflow {
                workflow: workflow_id,
            },
            label: Some("Wait".into()),
            appearance: None,
        });
    agent.store().save_profile(&profile).unwrap();
    let mut events = agent.client().await;
    events.subscribe().await.unwrap();
    let mut client = agent.client().await;
    client.request(Request::ReloadConfiguration).await.unwrap();

    let idle = key_image(
        &KeyFace::new(FaceStyle::Workflow, "Wait")
            .with_symbol(Some(deckpilot_core::device_runtime::symbols::WORKFLOW)),
    );
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        frames.get(&key) == Some(&idle)
    }));
    let before = agent.mock.frames(&agent.device);
    let writes = agent.mock.image_writes(&agent.device);

    let started = start_workflow(&mut client, workflow_id).await;
    // The key shows the run (a running mark and its progress)...
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        frames.get(&key).is_some_and(|frame| frame != &idle)
    }));
    let (_, finished) = execution_events(&mut events, started.id).await;
    assert_eq!(finished.state, deckpilot_core::ExecutionState::Succeeded);
    // ...and is back to normal once it ended.
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        frames.get(&key) == Some(&idle)
    }));
    assert_eq!(agent.mock.frames(&agent.device), before);
    // Only that key was redrawn: when the run started, as its nodes
    // finished and when it ended; never the other 14 keys.
    let redrawn = agent.mock.image_writes(&agent.device) - writes;
    assert!((2..=5).contains(&redrawn), "{redrawn} images written");
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keys_show_their_appearance_and_icons() {
    use deckpilot_core::{Color, FaceStyle, IconFit, IconRef, KeyAppearance, KeyFace, TitleAlign};

    let agent = setup().await;
    assert!(agent.frames_shown());
    let before = agent.mock.frames(&agent.device);
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let png = deckpilot_render::frame_png(&deckpilot_device::Frame::filled(48, 24, [250, 200, 0]))
        .unwrap();
    let icon = profile
        .add_icon(deckpilot_render::icons::import("Sun", &png).unwrap())
        .unwrap();
    let look = KeyAppearance {
        background: Some(Color([20, 40, 60]).into()),
        text_color: Some(Color([255, 255, 0])),
        title_align: Some(TitleAlign::Bottom),
        icon: Some(IconRef {
            id: icon.into(),
            fit: IconFit::Fit,
        }),
        ..KeyAppearance::default()
    };
    // Key 1 runs the log action ("Announce").
    profile.layouts[0].pages[0].bindings[1].appearance = Some(look.clone());
    agent.store().save_profile(&profile).unwrap();
    agent
        .client()
        .await
        .request(Request::ReloadConfiguration)
        .await
        .unwrap();

    let key = ControlId::Key { index: 1 };
    let face = KeyFace::new(FaceStyle::Action, "Announce").with_appearance(Some(&look));
    let spec = models::stream_deck_mk2()
        .capabilities
        .keys
        .and_then(|keys| keys.image)
        .unwrap();
    let expected = deckpilot_agent::render::render_with(
        &face,
        spec.width,
        spec.height,
        &deckpilot_agent::render::Icons::from_profile(&profile),
    );
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        frames.get(&key) == Some(&expected)
    }));
    // The icon is on the key: its yellow in the middle, the background at
    // the corner.
    assert_eq!(
        expected.pixel(spec.width / 2, spec.height / 2 - 4),
        Some([250, 200, 0])
    );
    assert_eq!(expected.pixel(0, 0), Some([20, 40, 60]));
    // Other keys are unchanged.
    let after = agent.mock.frames(&agent.device);
    assert_eq!(
        after[&ControlId::Key { index: 0 }],
        before[&ControlId::Key { index: 0 }]
    );
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn folders_go_back_to_their_parent_with_an_automatic_back_key() {
    use deckpilot_core::{FaceStyle, KeyFace, LayoutPage};

    let agent = setup().await;
    assert!(agent.frames_shown());
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    // Home key 5 opens "Folder"; "Folder" key 5 opens "Inner"; neither has
    // a Back key (an older layout).
    let folder = LayoutPage::new("Folder");
    let inner = LayoutPage::new("Inner");
    let (folder_id, inner_id) = (folder.id, inner.id);
    let open = |page| {
        deckpilot_core::ControlBinding::new(
            ControlId::Key { index: 5 },
            deckpilot_core::Trigger::Press,
            deckpilot_core::BindingTarget::OpenPage { page },
        )
    };
    let mut folder = folder;
    folder.bindings.push(open(inner_id));
    profile.layouts[0].pages[0].bindings.push(open(folder_id));
    profile.layouts[0].pages.extend([folder, inner]);
    agent.store().save_profile(&profile).unwrap();
    let mut client = agent.client().await;
    client.request(Request::ReloadConfiguration).await.unwrap();

    let key = |index| ControlId::Key { index };
    let symbol = |name: &str| Some(name.to_owned());
    let folder_face = key_image(
        &KeyFace::new(FaceStyle::Folder, "Folder")
            .with_symbol(symbol(deckpilot_core::device_runtime::symbols::FOLDER)),
    );
    let back = key_image(
        &KeyFace::new(FaceStyle::Back, "Back")
            .with_symbol(symbol(deckpilot_core::device_runtime::symbols::BACK)),
    );
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        frames.get(&key(5)) == Some(&folder_face)
    }));
    let home_frames = agent.mock.frames(&agent.device);
    let page = |status: &AgentStatus| status.devices[0].page.clone();

    agent.mock.tap(&agent.device, key(5));
    agent
        .wait_for_status(|s| page(s).as_deref() == Some("Folder"))
        .await;
    agent.mock.tap(&agent.device, key(5));
    agent
        .wait_for_status(|s| page(s).as_deref() == Some("Inner"))
        .await;
    // The first free key is an automatic Back.
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        frames.get(&key(0)) == Some(&back)
    }));
    // Back goes to the parent folder, then home.
    agent.mock.tap(&agent.device, key(0));
    agent
        .wait_for_status(|s| page(s).as_deref() == Some("Folder"))
        .await;
    agent.mock.tap(&agent.device, key(0));
    agent
        .wait_for_status(|s| page(s).as_deref() == Some("Home"))
        .await;
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        *frames == home_frames
    }));
    // The stored layout was not rewritten by any of this.
    let stored = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    assert_eq!(stored, profile);
    agent.shutdown().await;
}

/// The protected folder Back key (`docs/data-model.md`, "Pages and
/// folders") on a simulated MK.2: drawn by the agent as its own icon on
/// key 0 of the folder, going back one level, and Auto Exit run by the
/// agent alone (no app is connected).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_shows_its_protected_back_key_and_exits_by_itself() {
    use deckpilot_core::{AutoExit, LayoutPage};

    let agent = setup().await;
    assert!(agent.frames_shown());
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let home = profile.layouts[0].home_page;
    let mut folder = LayoutPage::folder("Folder", home);
    folder.auto_exit = Some(AutoExit {
        enabled: true,
        seconds: 1,
    });
    let folder_id = folder.id;
    profile.layouts[0].pages[0]
        .bindings
        .push(deckpilot_core::ControlBinding::new(
            ControlId::Key { index: 5 },
            deckpilot_core::Trigger::Press,
            deckpilot_core::BindingTarget::OpenPage { page: folder_id },
        ));
    profile.layouts[0].pages.push(folder);
    agent.store().save_profile(&profile).unwrap();
    let mut client = agent.client().await;
    client.request(Request::ReloadConfiguration).await.unwrap();
    drop(client);

    let key = |index| ControlId::Key { index };
    let page = |status: &AgentStatus| status.devices[0].page.clone();
    let system_back = key_image(&deckpilot_core::device_runtime::system_back_face());
    // With Auto Exit, the Back key shows the seconds left (1 s here).
    let counting = key_image(&deckpilot_core::device_runtime::folder_back_face(Some(
        deckpilot_core::FolderCountdown {
            seconds: 1,
            paused: false,
        },
    )));
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        frames.get(&key(5)).is_some()
    }));
    agent
        .wait_for_status(|s| page(s).as_deref() == Some("Home"))
        .await;
    let home_frames = agent.mock.frames(&agent.device);
    assert_ne!(home_frames.get(&key(0)), Some(&system_back));
    assert_ne!(home_frames.get(&key(0)), Some(&counting));

    // The protected Back: drawn on key 0, one level up when pressed.
    agent.mock.tap(&agent.device, key(5));
    agent
        .wait_for_status(|s| page(s).as_deref() == Some("Folder"))
        .await;
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        frames.get(&key(0)) == Some(&counting)
    }));
    agent.mock.tap(&agent.device, key(0));
    agent
        .wait_for_status(|s| page(s).as_deref() == Some("Home"))
        .await;

    // Auto Exit: in again, and the agent alone brings it back after 1 s.
    agent.mock.tap(&agent.device, key(5));
    agent
        .wait_for_status(|s| page(s).as_deref() == Some("Folder"))
        .await;
    agent
        .wait_for_status(|s| page(s).as_deref() == Some("Home"))
        .await;
    assert!(agent.mock.wait_for(&agent.device, TIMEOUT, |frames, _| {
        *frames == home_frames
    }));
    // Nothing of it was stored.
    let stored = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    assert_eq!(stored, profile);
    agent.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connections_offer_only_what_their_protocol_has() {
    let agent = setup().await;
    // The current client gets everything.
    let current = agent.client().await;
    assert_eq!(current.protocol(), PROTOCOL_VERSION);
    assert_eq!(
        current.capabilities(),
        deckpilot_ipc::Capability::of_protocol(PROTOCOL_VERSION)
    );
    // A 0.5.0 client (protocol 4) is welcomed with protocol 4's capabilities
    // and refused what it could not know, even if it sent it anyway.
    let paths = agent.paths.clone();
    let stream = paths.endpoint().connect().await.unwrap();
    let stream = SharedStream::new(stream);
    let mut reader = BufReader::new(stream.clone());
    let mut writer = stream;
    let token = std::fs::read_to_string(&paths.token_file).unwrap();
    write_message(
        &mut writer,
        &json!({"type": "hello", "protocol": 4, "token": token.trim(), "client": "desktop"}),
    )
    .await
    .unwrap();
    let welcome: Value = read_message(&mut reader).await.unwrap().unwrap();
    assert_eq!(welcome["protocol"], PROTOCOL_VERSION);
    assert_eq!(
        welcome["capabilities"],
        json!([
            "workflows",
            "prepareForUpdate",
            "moduleNamespaces",
            "encryptedDatabase"
        ])
    );
    write_message(
        &mut writer,
        &json!({"type": "request", "id": 1, "request": {"type": "listExecutions"}}),
    )
    .await
    .unwrap();
    let refused: Value = read_message(&mut reader).await.unwrap().unwrap();
    assert_eq!(refused["error"]["code"], "unsupported", "{refused}");
    // The status is still served, with the running count newer clients use.
    write_message(
        &mut writer,
        &json!({"type": "request", "id": 2, "request": {"type": "getStatus"}}),
    )
    .await
    .unwrap();
    let status: Value = read_message(&mut reader).await.unwrap().unwrap();
    assert_eq!(status["response"]["status"]["runningExecutions"], 0);
    drop((reader, writer, current));
    agent.shutdown().await;
}

/// A cancelled run whose action does not stop within the cancel grace is
/// recorded as cancelled at the end of the grace. Subscribers then learn
/// at once that nothing runs any more (the tray, the app, keys showing
/// progress), and the result the action delivers later changes nothing.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_that_outlives_its_cancel_grace_ends_for_everyone() {
    let agent = setup_with(Extras {
        cancel_grace: Some(Duration::from_millis(300)),
        ..Extras::default()
    })
    .await;
    set_system(&agent, true, true);
    // Ignores the polite stop; it is killed only after the process grace
    // (2 s), well after the agent's cancel grace.
    let workflow = command_workflow(&agent, "trap '' TERM; sleep 4");
    let mut client = agent.client().await;
    client.subscribe().await.unwrap();
    client.request(Request::ReloadConfiguration).await.unwrap();

    let run = start_workflow(&mut client, workflow).await;
    agent
        .wait_for_status(|s| s.running_executions == Some(1))
        .await;
    // Let the shell install its trap before it is asked to stop.
    tokio::time::sleep(Duration::from_millis(300)).await;
    client
        .request(Request::CancelExecution { execution: run.id })
        .await
        .unwrap();
    let (_, finished) = execution_events(&mut client, run.id).await;
    assert_eq!(finished.state, deckpilot_core::ExecutionState::Cancelled);
    assert!(
        finished.message.contains("cannot be interrupted"),
        "{}",
        finished.message
    );
    // A state update follows right away, not only with the next change.
    let status = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if let AgentEvent::State { status } = client.next_event().await.unwrap() {
                break status;
            }
        }
    })
    .await
    .expect("a state update after the run ended");
    assert_eq!(status.running_executions, Some(0));

    // The command is killed after its grace; its late result is discarded.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let record = agent.store().execution(run.id).unwrap().unwrap();
    assert_eq!(
        record.summary.state,
        deckpilot_core::ExecutionState::Cancelled
    );
    assert_eq!(agent.status().await.running_executions, Some(0));
    // The workflow can run again.
    let again = start_workflow(&mut client, workflow).await;
    client
        .request(Request::CancelExecution {
            execution: again.id,
        })
        .await
        .unwrap();
    agent.shutdown().await;
}

/// At most four workflows run together; a fifth is refused with a reason
/// and recorded nowhere, and starts once one of the four has ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn at_most_four_workflows_run_together() {
    let agent = setup().await;
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let wait = registry()
        .create_instance(
            "Wait a while",
            general::wait_id(),
            &ActionParameters::new().with("seconds", deckpilot_core::ParameterValue::Integer(300)),
        )
        .unwrap();
    let wait_id = wait.id;
    profile.actions.push(wait);
    let workflows: Vec<deckpilot_core::WorkflowId> = (0..5)
        .map(|n| {
            let mut workflow = deckpilot_core::Workflow::new(format!("Wait {n}"));
            workflow.graph = Some(
                serde_json::from_value(json!({
                    "version": 1,
                    "nodes": [
                        {"id": "start", "type": "trigger"},
                        {"id": "wait", "type": "action", "action": wait_id},
                    ],
                    "edges": [{"from": "start", "to": "wait"}],
                }))
                .unwrap(),
            );
            let id = workflow.id;
            profile.workflows.push(workflow);
            id
        })
        .collect();
    agent.store().save_profile(&profile).unwrap();
    let mut client = agent.client().await;
    client.subscribe().await.unwrap();
    client.request(Request::ReloadConfiguration).await.unwrap();

    let mut runs = Vec::new();
    for workflow in &workflows[..4] {
        runs.push(start_workflow(&mut client, *workflow).await);
    }
    let refused = client
        .request(Request::StartWorkflow {
            workflow: workflows[4],
        })
        .await;
    assert!(
        matches!(&refused, Err(ClientError::Agent(e)) if e.message.contains("4 workflows are already running")),
        "{refused:?}"
    );
    assert_eq!(agent.status().await.running_executions, Some(4));
    let listed = |executions: &[deckpilot_core::ExecutionSummary]| {
        executions
            .iter()
            .filter(|e| e.workflow == workflows[4])
            .count()
    };
    let Response::Executions { executions } = client
        .request(Request::ListExecutions {
            workflow: None,
            limit: Some(50),
        })
        .await
        .unwrap()
    else {
        panic!("executions expected");
    };
    assert_eq!(executions.len(), 4);
    assert_eq!(listed(&executions), 0, "a refused start leaves no record");

    // One ends: the fifth starts.
    client
        .request(Request::CancelExecution {
            execution: runs[0].id,
        })
        .await
        .unwrap();
    let (_, finished) = execution_events(&mut client, runs[0].id).await;
    assert_eq!(finished.state, deckpilot_core::ExecutionState::Cancelled);
    let fifth = start_workflow(&mut client, workflows[4]).await;
    assert_eq!(agent.status().await.running_executions, Some(4));

    // Each run has its own record; stopping the agent ends the others as
    // interrupted.
    let store = agent.store();
    agent.shutdown().await;
    let state = |id| store.execution(id).unwrap().unwrap().summary.state;
    assert_eq!(state(runs[0].id), deckpilot_core::ExecutionState::Cancelled);
    for run in runs[1..].iter().chain([&fifth]) {
        assert_eq!(state(run.id), deckpilot_core::ExecutionState::Interrupted);
    }
}

/// A test that blocks its thread (which `tokio::time::timeout` cannot
/// interrupt), or that panics and then hangs while its runtime shuts down,
/// ends the test binary with a message naming the step, instead of hanging
/// the CI job. Runs itself in child processes, with the harness capturing
/// output as in CI. How long a child takes is measured from when its test
/// starts, not from the spawn: starting a second copy of this large test
/// binary can take long on a busy runner (#718).
#[test]
fn a_hanging_test_ends_the_test_binary_with_its_step() {
    use std::io::{BufRead as _, Write as _};

    const CHILD: &str = "DECKPILOT_WATCHDOG_TEST_CHILD";
    const STARTED: &str = "watchdog test child started";
    if std::env::var_os(CHILD).is_some() {
        // Straight to stderr, past the harness's output capture.
        writeln!(std::io::stderr(), "{STARTED}").unwrap();
    }
    match std::env::var(CHILD).as_deref() {
        Ok("block") => {
            let watchdog = Watchdog::new("the hanging test", Duration::from_millis(300));
            watchdog.step("blocking forever");
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        Ok("panic") => {
            // A worker that never returns keeps the runtime from shutting
            // down after the test panics.
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .build()
                .unwrap();
            runtime.spawn(async { std::thread::sleep(Duration::from_secs(30)) });
            // Long enough for the panic to be reported and unwound before
            // the limit, also on a slow runner (Windows CI took over 250 ms).
            let watchdog = Watchdog::new("the hanging test", Duration::from_secs(3));
            watchdog.step("asserting");
            panic!("the assertion failed");
        }
        _ => {}
    }
    for (mode, limit, step) in [
        ("block", "300ms", "`blocking forever`"),
        (
            "panic",
            "3s",
            "`panicked, then did not finish, after: asserting; the panic: panicked at",
        ),
    ] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "a_hanging_test_ends_the_test_binary_with_its_step",
                "--exact",
            ])
            .env(CHILD, mode)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        // The child's stderr, and when its test said it started.
        let reader = {
            let stderr = child.stderr.take().unwrap();
            std::thread::spawn(move || {
                let mut started = None;
                let mut text = String::new();
                for line in std::io::BufReader::new(stderr).split(b'\n') {
                    let line = String::from_utf8_lossy(&line.unwrap()).into_owned();
                    if line.trim_end() == STARTED && started.is_none() {
                        started = Some(std::time::Instant::now());
                    }
                    text.push_str(&line);
                    text.push('\n');
                }
                (started, text)
            })
        };
        let status = child.wait().unwrap();
        let ended = std::time::Instant::now();
        let (started, stderr) = reader.join().unwrap();
        assert_eq!(status.code(), Some(101), "{mode}: {stderr}");
        assert!(
            stderr.contains("the hanging test hung")
                && stderr.contains(&format!("still running after {limit},"))
                && stderr.contains(step),
            "{mode}: {stderr}"
        );
        if mode == "panic" {
            // What panicked is shown, although the harness captured the
            // test's output and never printed it.
            assert!(
                stderr.contains("[panic in") && stderr.contains("the assertion failed"),
                "{stderr}"
            );
        }
        // Ended by its watchdog: well before the 30 s the child would
        // otherwise hang (a generous bound, only for a slow runner).
        let started = started.unwrap_or_else(|| panic!("{mode}: never started: {stderr}"));
        let took = ended.duration_since(started);
        assert!(took < Duration::from_secs(20), "{mode}: {took:?}");
    }
}

/// The tray's "Quit DeckPilot" stops the agent and tells connected apps to
/// close too; an update does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_from_the_tray_closes_the_apps_and_an_update_does_not() {
    let watchdog = watch();
    let paths = temp_paths();
    let (_, key) = seed(&paths);
    let mock = MockBackend::new();
    mock.plug(&models::stream_deck_mk2(), "TEST-QUIT");

    // An update: the app stays and reconnects to the new agent.
    watchdog.step("an update");
    let ((task, _stop), _) =
        start_agent_with_handle(paths.clone(), mock.clone(), Extras::default()).unwrap();
    unlock_agent(&paths, &key).await;
    let mut app = AgentClient::connect(&paths, ClientKind::Desktop)
        .await
        .unwrap();
    within("subscribing", TIMEOUT, app.subscribe())
        .await
        .unwrap();
    let mut client = AgentClient::connect(&paths, ClientKind::Desktop)
        .await
        .unwrap();
    within(
        "preparing for an update",
        TIMEOUT,
        client.request(Request::PrepareForUpdate),
    )
    .await
    .unwrap();
    drop(client);
    within("the agent task", TIMEOUT, task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        shutdown_reason(&mut app).await,
        Some(Some(ShutdownReason::Update))
    );
    drop(app);

    // The tray's Quit.
    watchdog.step("the tray's quit");
    let ((task, _stop), handle) =
        start_agent_with_handle(paths.clone(), mock.clone(), Extras::default()).unwrap();
    unlock_agent(&paths, &key).await;
    let mut app = AgentClient::connect(&paths, ClientKind::Desktop)
        .await
        .unwrap();
    within("subscribing", TIMEOUT, app.subscribe())
        .await
        .unwrap();
    handle.tray(TrayCommand::Quit);
    within("the agent task", TIMEOUT, task)
        .await
        .unwrap()
        .unwrap();
    let reason = shutdown_reason(&mut app).await;
    assert_eq!(reason, Some(Some(ShutdownReason::Quit)));
    assert!(ShutdownReason::closes_apps(reason.flatten()));
    drop(app);
    // Stopped cleanly: the endpoint is gone and the lock is free.
    assert!(!paths.token_file.exists());
    watchdog.step("the lock after quitting");
    drop(handle);
    InstanceLock::acquire_waiting(&paths.lock_file, LOCK_WAIT).unwrap();
}

/// The reason of the next `shuttingDown` event; `None` if none arrives.
async fn shutdown_reason(client: &mut AgentClient) -> Option<Option<ShutdownReason>> {
    while let Ok(Ok(event)) = tokio::time::timeout(TIMEOUT, client.next_event()).await {
        if let AgentEvent::ShuttingDown { reason } = event {
            return Some(reason);
        }
    }
    None
}

/// The app's preview watches the live states of the keys it shows
/// (`watchKeyStates`): the agent reads them with the same providers as for
/// the device, also for keys that no device shows, and sends changes on the
/// watching connection only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn previews_watch_live_key_states() {
    use deckpilot_core::StateSnapshot;
    use deckpilot_modules::system::actions;

    let agent = setup().await;
    assert!(agent.frames_shown());
    let mut profile = agent.store().load_profile(agent.work.id).unwrap().unwrap();
    let memory = registry()
        .create_instance(
            "Memory",
            actions::id(actions::MEMORY),
            &ActionParameters::new(),
        )
        .unwrap();
    let (memory_id, plain) = (memory.id, profile.actions[0].id);
    // On no page: no device shows it.
    profile.actions.push(memory);
    agent.store().save_profile(&profile).unwrap();
    let mut client = agent.client().await;
    client.request(Request::ReloadConfiguration).await.unwrap();
    assert!(client.supports(deckpilot_ipc::Capability::KeyStates));

    let (live, states) = within(
        "watching",
        TIMEOUT,
        client.watch_key_states(agent.work.id, vec![memory_id, plain]),
    )
    .await
    .unwrap();
    assert!(live);
    // Only keys with a live state; the memory key is being read or read.
    assert_eq!(
        states.iter().map(|s| s.action).collect::<Vec<_>>(),
        [memory_id]
    );
    let ready = |snapshot: &StateSnapshot| match snapshot {
        StateSnapshot::Ready { state } => state.detail.clone(),
        _ => None,
    };
    let mut detail = ready(&states[0].snapshot);
    while detail.is_none() {
        let changed = within("a key state", TIMEOUT, client.next_key_states())
            .await
            .unwrap();
        assert!(changed.iter().all(|s| s.action == memory_id), "{changed:?}");
        detail = changed.iter().find_map(|s| ready(&s.snapshot));
    }
    // The measured value, as the device would show it.
    assert!(detail.unwrap().ends_with(" GiB"));

    // Another profile has no live states while it is not active.
    let (live, states) = client
        .watch_key_states(deckpilot_core::ProfileId::new(), vec![memory_id])
        .await
        .unwrap();
    assert!(!live);
    assert_eq!(states, Vec::new());
    drop(client);
    agent.shutdown().await;
}

/// Plugin dialogs (protocol 12): only a connection of protocol 12 that
/// announced `pluginDialogs` receives them and may answer; a protocol 11
/// connection never does, and without an announcing app nothing opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::too_many_lines)] // one scenario, step by step
async fn plugin_dialogs_reach_only_connections_that_announced_them() {
    use deckpilot_ipc::plugin_dialogs::{
        DialogAnswer, DialogCloseReason, DialogSpec, DialogType, FEATURE,
    };
    use deckpilot_ipc::plugins::PluginEvent;

    let watchdog = watch();
    let paths = temp_paths();
    let (_, key) = seed(&paths);
    let mock = MockBackend::new();
    let ((task, stop), handle) =
        start_agent_with_handle(paths.clone(), mock.clone(), Extras::default()).unwrap();
    unlock_agent(&paths, &key).await;
    let spec = || DialogSpec {
        kind: DialogType::Confirm,
        title: "Pull now?".into(),
        message: None,
        fields: Vec::new(),
        options: Vec::new(),
        confirm_label: None,
        cancel_label: None,
        destructive: false,
        timeout_seconds: 60,
    };
    let answer = |dialog: &str, answer: DialogAnswer| Request::AnswerPluginDialog {
        dialog: dialog.into(),
        plugin: "acme.repo".into(),
        answer,
    };
    let confirmed = || DialogAnswer::Confirmed {
        values: None,
        selected: None,
    };

    // No app: nothing opens.
    assert!(
        handle
            .open_plugin_dialog("a1", "acme.repo", spec())
            .is_none()
    );

    // A protocol 11 app subscribes (it knows no features); the client
    // leaves the announcement out, and the agent would ignore it.
    watchdog.step("a protocol 11 app");
    let mut old = AgentClient::connect_with_protocol(&paths, ClientKind::Desktop, 11)
        .await
        .unwrap();
    old.subscribe_plugin_events_announcing(false, vec![FEATURE.into()])
        .await
        .unwrap();
    assert!(
        handle
            .open_plugin_dialog("a1", "acme.repo", spec())
            .is_none()
    );
    // It cannot answer: the request is newer than its protocol.
    assert!(matches!(
        old.request(answer("a1", confirmed())).await,
        Err(ClientError::Unsupported { .. })
    ));
    // Sent anyway on a raw protocol 11 connection, with the announcement:
    // refused, and still no app.
    let stream = paths.endpoint().connect().await.unwrap();
    let stream = SharedStream::new(stream);
    let mut reader = BufReader::new(stream.clone());
    let mut writer = stream;
    let token = std::fs::read_to_string(&paths.token_file).unwrap();
    write_message(
        &mut writer,
        &json!({"type": "hello", "protocol": 11, "token": token.trim(), "client": "desktop"}),
    )
    .await
    .unwrap();
    let _welcome: Value = read_message(&mut reader).await.unwrap().unwrap();
    write_message(
        &mut writer,
        &json!({"type": "request", "id": 1, "request":
            {"type": "subscribePluginEvents", "features": ["pluginDialogs"]}}),
    )
    .await
    .unwrap();
    let ok: Value = read_message(&mut reader).await.unwrap().unwrap();
    assert_eq!(ok["type"], "response", "{ok}");
    assert!(
        handle
            .open_plugin_dialog("a1", "acme.repo", spec())
            .is_none()
    );
    write_message(
        &mut writer,
        &json!({"type": "request", "id": 2, "request": {"type": "answerPluginDialog",
            "dialog": "a1", "plugin": "acme.repo", "answer": {"outcome": "confirmed"}}}),
    )
    .await
    .unwrap();
    let refused: Value = read_message(&mut reader).await.unwrap().unwrap();
    assert_eq!(refused["error"]["code"], "unsupported", "{refused}");

    // A protocol 12 app that does not announce it: no app either, and it
    // may not answer.
    watchdog.step("a protocol 12 app");
    let mut quiet = AgentClient::connect(&paths, ClientKind::Other)
        .await
        .unwrap();
    quiet.subscribe_plugin_events().await.unwrap();
    assert!(
        handle
            .open_plugin_dialog("a1", "acme.repo", spec())
            .is_none()
    );

    // One that announces it receives the dialog and answers it.
    let mut app = AgentClient::connect(&paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(app.protocol(), PROTOCOL_VERSION);
    app.subscribe_plugin_events_announcing(false, vec![FEATURE.into()])
        .await
        .unwrap();
    let outcome = handle
        .open_plugin_dialog("0f3a9c", "acme.repo", spec())
        .expect("an app shows dialogs");
    let opened = within("the dialog", TIMEOUT, app.next_plugin_event())
        .await
        .unwrap();
    assert!(
        matches!(&opened, PluginEvent::DialogOpened { dialog }
            if dialog.id == "0f3a9c" && dialog.plugin == "acme.repo"
                && dialog.plugin_name == "Test plugin" && dialog.spec.title == "Pull now?"),
        "{opened:?}"
    );
    // The connection that did not announce it may not answer.
    let refused = quiet.request(answer("0f3a9c", confirmed())).await;
    assert!(
        matches!(&refused, Err(ClientError::Agent(e)) if e.code == ErrorCode::Unsupported),
        "{refused:?}"
    );
    // Another plugin's id: not found. An answer that does not fit: refused.
    let wrong_plugin = app
        .request(Request::AnswerPluginDialog {
            dialog: "0f3a9c".into(),
            plugin: "acme.other".into(),
            answer: confirmed(),
        })
        .await;
    assert!(
        matches!(&wrong_plugin, Err(ClientError::Agent(e)) if e.code == ErrorCode::NotFound),
        "{wrong_plugin:?}"
    );
    let unfit = app
        .request(answer(
            "0f3a9c",
            DialogAnswer::Confirmed {
                values: None,
                selected: Some("x".into()),
            },
        ))
        .await;
    assert!(
        matches!(&unfit, Err(ClientError::Agent(e)) if e.code == ErrorCode::InvalidRequest),
        "{unfit:?}"
    );
    app.request(answer("0f3a9c", confirmed())).await.unwrap();
    assert_eq!(
        outcome.recv_timeout(TIMEOUT).unwrap(),
        Some(json!({"outcome": "confirmed"}))
    );
    let closed = within("the close", TIMEOUT, app.next_plugin_event())
        .await
        .unwrap();
    assert!(matches!(closed, PluginEvent::DialogClosed { reason, .. }
        if reason == DialogCloseReason::Answered));
    // A late answer: not found.
    let late = app.request(answer("0f3a9c", confirmed())).await;
    assert!(matches!(&late, Err(ClientError::Agent(e)) if e.code == ErrorCode::NotFound));

    // The app leaves: an open dialog ends `appClosed`.
    watchdog.step("the app leaves");
    let outcome = handle
        .open_plugin_dialog("1b2c", "acme.repo", spec())
        .unwrap();
    drop(app);
    assert_eq!(outcome.recv_timeout(TIMEOUT).unwrap(), None);
    assert!(
        handle
            .open_plugin_dialog("2c3d", "acme.repo", spec())
            .is_none()
    );

    // The other connections never received a dialog event.
    let quiet_events = tokio::time::timeout(Duration::from_millis(200), old.next_plugin_event());
    assert!(
        quiet_events.await.is_err(),
        "the protocol 11 app received a plugin event"
    );
    let quiet_events = tokio::time::timeout(Duration::from_millis(200), quiet.next_plugin_event());
    assert!(
        quiet_events.await.is_err(),
        "an app that did not announce received one"
    );
    let raw = tokio::time::timeout(
        Duration::from_millis(200),
        read_message::<_, Value>(&mut reader),
    );
    assert!(
        raw.await.is_err(),
        "the raw protocol 11 connection received a message"
    );
    drop((old, quiet, reader, writer));
    stop.send(()).unwrap();
    within("the agent task", TIMEOUT, task)
        .await
        .unwrap()
        .unwrap();
}
