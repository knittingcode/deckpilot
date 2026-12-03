//! The client against simulated agents of earlier releases: they accept
//! `hello` only up to their own protocol, answer like those releases did
//! (fixtures recorded from the real DeckPilot 0.5.0-2 agent), and record
//! every request they receive, so a test can prove that nothing newer than
//! their protocol was ever sent.

use std::sync::{Arc, Mutex};

use deckpilot_ipc::framing::{read_message, write_message};
use deckpilot_ipc::{
    AgentClient, AgentPaths, Capability, ClientError, ClientKind, ClientMessage, ErrorCode,
    IpcError, Request, Response, ServerMessage, SharedStream, token,
};
use interprocess::local_socket::tokio::prelude::*;
use tokio::io::BufReader;

/// The status a 0.5.0-2 agent sent, as recorded from the real binary.
const STATUS_0_5_0_2: &str = include_str!("fixtures/agent-0.5.0-2-status.json");
/// The `welcome` a 0.5.0-2 agent sent to a protocol 4 client.
const WELCOME_0_5_0_2: &str = include_str!("fixtures/agent-0.5.0-2-welcome.json");

struct Peer {
    paths: AgentPaths,
    received: Arc<Mutex<Vec<serde_json::Value>>>,
    hellos: Arc<Mutex<Vec<u32>>>,
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.paths.data_dir);
    }
}

/// An agent that speaks protocols up to `max`, like a release before
/// protocol negotiation: it refuses a newer `hello` outright.
/// Must be called inside a Tokio runtime.
fn peer(max: u32, version: &'static str) -> Peer {
    let dir = std::env::temp_dir().join(format!(
        "deckpilot-ipc-peer-{}-{}",
        std::process::id(),
        getrandom_suffix()
    ));
    let paths = AgentPaths::in_dir(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let secret = token::create(&paths.token_file).unwrap();
    let listener = paths.endpoint().listen().unwrap();
    let received = Arc::new(Mutex::new(Vec::new()));
    let hellos = Arc::new(Mutex::new(Vec::new()));
    let (seen, greeted) = (received.clone(), hellos.clone());
    tokio::spawn(async move {
        loop {
            let Ok(stream) = listener.accept().await else {
                return;
            };
            let (seen, greeted, secret) = (seen.clone(), greeted.clone(), secret.clone());
            tokio::spawn(async move {
                let stream = SharedStream::new(stream);
                let mut reader = BufReader::new(stream.clone());
                let mut writer = stream;
                let Ok(Some(ClientMessage::Hello {
                    protocol, token, ..
                })) = read_message::<_, ClientMessage>(&mut reader).await
                else {
                    return;
                };
                greeted.lock().unwrap().push(protocol);
                if !(1..=max).contains(&protocol) || token != secret {
                    let error = ServerMessage::Error {
                        id: None,
                        error: IpcError::new(
                            ErrorCode::UnsupportedProtocol,
                            format!("protocol {protocol} is not supported; expected 1 to {max}"),
                        ),
                    };
                    let _ = write_message(&mut writer, &error).await;
                    return;
                }
                // Recorded from the real 0.5.0-2 agent; releases before
                // protocol 6 send no capabilities.
                let mut welcome: serde_json::Value = serde_json::from_str(WELCOME_0_5_0_2).unwrap();
                welcome["protocol"] = max.into();
                welcome["agent_version"] = version.into();
                let _ = write_message(&mut writer, &welcome).await;
                while let Ok(Some(message)) =
                    read_message::<_, serde_json::Value>(&mut reader).await
                {
                    seen.lock().unwrap().push(message.clone());
                    let id = message["id"].as_u64().unwrap_or_default();
                    let reply = match message["request"]["type"].as_str() {
                        Some("getStatus") => serde_json::json!({
                            "type": "response", "id": id,
                            "response": {"type": "status", "status":
                                serde_json::from_str::<serde_json::Value>(STATUS_0_5_0_2).unwrap()},
                        }),
                        // As a protocol 7 or 8 agent lists the catalog:
                        // system ids only, without owners.
                        Some("listVariables") if max >= 7 => serde_json::json!({
                            "type": "response", "id": id,
                            "response": {"type": "variables", "entries": [{
                                "reference": "system.project.current.key",
                                "label": "system.project.current.key",
                                "description": "Key of the project in the context",
                                "group": "system",
                                "valueType": {"type": "string"},
                                "dynamic": true,
                                "availability": "notInContext",
                            }]},
                        }),
                        _ => serde_json::json!({
                            "type": "error", "id": id,
                            "error": {"code": "invalidRequest", "message": "invalid request"},
                        }),
                    };
                    if write_message(&mut writer, &reply).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    Peer {
        paths,
        received,
        hellos,
    }
}

fn getrandom_suffix() -> u64 {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).unwrap();
    u64::from_le_bytes(bytes)
}

/// The protocols the client tries, newest first, down to `to`.
fn downgrades(to: u32) -> Vec<u32> {
    (to..=deckpilot_ipc::protocol::PROTOCOL_VERSION)
        .rev()
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_4_agent_is_used_with_protocol_4_only() {
    let peer = peer(4, "0.5.0-2");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    // The client stepped down from its own protocol until accepted.
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(4));
    assert_eq!(client.protocol(), 4);
    assert_eq!(client.agent_protocol(), 4);
    assert_eq!(client.agent_version(), "0.5.0-2");
    assert!(client.supports(Capability::EncryptedDatabase));
    assert!(!client.supports(Capability::BackgroundExecutions));
    assert!(!client.supports(Capability::Notifications));

    // The status of the real 0.5.0-2 agent is read; what it cannot say
    // stays unknown instead of being guessed.
    let Response::Status { status } = client.request(Request::GetStatus).await.unwrap() else {
        panic!("status expected")
    };
    assert_eq!(status.version, "0.5.0-2");
    assert_eq!(status.running_executions, None);

    // Background runs need protocol 5: refused before anything is sent.
    let refused = client
        .request(Request::ListExecutions {
            workflow: None,
            limit: None,
        })
        .await;
    assert!(
        matches!(
            &refused,
            Err(ClientError::Unsupported {
                needs: 5,
                protocol: 4,
                ..
            })
        ),
        "{refused:?}"
    );
    let sent: Vec<String> = peer
        .received
        .lock()
        .unwrap()
        .iter()
        .map(|m| m["request"]["type"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(sent, ["getStatus"]);
    assert!(
        refused
            .unwrap_err()
            .to_string()
            .contains("restart the agent")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_older_than_protocol_4_need_replacing() {
    let peer = peer(3, "0.3.0");
    let refused = AgentClient::connect(&peer.paths, ClientKind::Desktop).await;
    assert!(
        matches!(&refused, Err(ClientError::Agent(e)) if e.code == ErrorCode::UnsupportedProtocol),
        "{refused:?}"
    );
    // It never went below the oldest protocol the app works with.
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(4));
    // Protocol 1 still works for stopping it during an update.
    let mut stopper = AgentClient::connect_with_protocol(&peer.paths, ClientKind::Desktop, 1)
        .await
        .unwrap();
    assert_eq!(stopper.protocol(), 1);
    assert_eq!(stopper.capabilities(), []);
    assert!(matches!(
        stopper.request(Request::PrepareForUpdate).await,
        Err(ClientError::Unsupported { needs: 2, .. })
    ));
}

/// An agent that is stopping accepts a connection and closes it before it
/// answers the `hello` (on Windows the pipe of a stopped agent can still be
/// opened for a moment). Clients are told that no agent runs, quickly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_closes_before_answering_is_not_running() {
    let dir = std::env::temp_dir().join(format!(
        "deckpilot-ipc-closing-{}-{}",
        std::process::id(),
        getrandom_suffix()
    ));
    let paths = AgentPaths::in_dir(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    token::create(&paths.token_file).unwrap();
    let listener = paths.endpoint().listen().unwrap();
    let closing = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok(stream) = listener.accept().await else {
                return;
            };
            drop(stream);
        }
    });
    let started = std::time::Instant::now();
    for _ in 0..2 {
        let refused = AgentClient::connect(&paths, ClientKind::Desktop).await;
        assert!(
            matches!(refused, Err(ClientError::NotRunning)),
            "{refused:?}"
        );
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    closing.await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_5_agent_has_no_notifications() {
    let peer = peer(5, "0.5.0-dev");
    let client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(client.protocol(), 5);
    assert!(client.supports(Capability::BackgroundExecutions));
    assert!(!client.supports(Capability::Notifications));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_6_agent_is_never_asked_about_variables() {
    let peer = peer(6, "0.6.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(6));
    assert_eq!(client.protocol(), 6);
    assert!(client.supports(Capability::Notifications));
    assert!(!client.supports(Capability::Variables));
    let context =
        deckpilot_core::variables::ResolutionContext::preview(deckpilot_core::ProfileId::new());
    for request in [
        Request::ListVariables {
            context: Box::new(context.clone()),
            filter: Box::default(),
        },
        Request::PreviewReferences {
            context: Box::new(context.clone()),
            items: Vec::new(),
        },
    ] {
        let refused = client.request(request).await;
        assert!(
            matches!(
                &refused,
                Err(ClientError::Unsupported {
                    needs: 7,
                    protocol: 6,
                    ..
                })
            ),
            "{refused:?}"
        );
    }
    // Refused before anything was sent.
    assert_eq!(peer.received.lock().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_7_agent_is_never_asked_about_the_work_session() {
    let peer = peer(7, "0.6.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(7));
    assert_eq!(client.protocol(), 7);
    assert!(client.supports(Capability::Variables));
    assert!(!client.supports(Capability::WorkSession));
    let profile = deckpilot_core::ProfileId::new();
    for request in [
        Request::GetWorkSession,
        Request::ListWorkSessions {
            limit: 10,
            before: None,
        },
        Request::GetWorkSessionSettings { profile },
        Request::SaveWorkSessionSettings {
            settings: Box::new(deckpilot_ipc::work_session::WorkSessionSettings {
                profile,
                start_workflow: None,
                verification_workflow: None,
                approval_ttl_seconds: 600,
                review_gap_seconds: 900,
                elapsed_format: deckpilot_ipc::work_session::ElapsedFormat::Minutes,
                confirm_window_ms: None,
                count_from: None,
                verify_gesture: None,
                updated_at_ms: None,
            }),
        },
        Request::ResolveWorkSessionReview {
            session: deckpilot_core::WorkSessionId::new(),
            review: 1,
            count: false,
        },
        Request::ClearWorkSessionNotices { session: None },
    ] {
        let refused = client.request(request).await;
        assert!(
            matches!(
                &refused,
                Err(ClientError::Unsupported {
                    needs: 8,
                    protocol: 7,
                    ..
                })
            ),
            "{refused:?}"
        );
    }
    // Refused before anything was sent.
    assert_eq!(peer.received.lock().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_8_agent_lists_variables_without_the_registry() {
    let peer = peer(8, "0.6.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(8));
    assert_eq!(client.protocol(), 8);
    assert!(client.supports(Capability::WorkSession));
    assert!(!client.supports(Capability::VariableRegistry));
    let context =
        deckpilot_core::variables::ResolutionContext::preview(deckpilot_core::ProfileId::new());
    let response = client
        .request(Request::ListVariables {
            context: Box::new(context),
            filter: Box::default(),
        })
        .await
        .unwrap();
    let Response::Variables { entries } = response else {
        panic!("variables: {response:?}");
    };
    // The legacy catalog reads as entries without owners or canonical ids.
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].reference.to_string(),
        "system.project.current.key"
    );
    assert_eq!(entries[0].owner, None);
    assert_eq!(entries[0].deprecated, None);
    assert!(!entries[0].read_only);
    assert_eq!(
        entries[0].reference.registered_id().unwrap().as_str(),
        "projects.current.key"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_9_agent_is_never_asked_about_plugins() {
    use deckpilot_ipc::plugins::PluginInstallSource;
    let peer = peer(9, "0.6.0-alpha.2");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(9));
    assert_eq!(client.protocol(), 9);
    assert!(client.supports(Capability::VariableRegistry));
    assert!(!client.supports(Capability::Plugins));
    let plugin = || "acme.hello-weather".to_owned();
    for request in [
        Request::GetPluginRuntime,
        Request::ListPlugins,
        Request::GetPlugin { plugin: plugin() },
        Request::ListPluginsPaged,
        Request::GetPluginPaged { plugin: plugin() },
        Request::GetPluginActions {
            plugin: plugin(),
            from: 0,
        },
        Request::GetPluginIcon {
            plugin: plugin(),
            offset: 0,
            navigation: None,
            asset: None,
        },
        Request::ListAvailablePlugins { refresh: true },
        Request::InstallPlugin {
            source: PluginInstallSource::Registry {
                plugin: plugin(),
                version: None,
            },
            consent: vec![],
        },
        Request::EnablePlugin {
            plugin: plugin(),
            consent: vec![],
        },
        Request::DisablePlugin { plugin: plugin() },
        Request::UninstallPlugin {
            plugin: plugin(),
            keep: deckpilot_ipc::plugins::PluginRetention::default(),
        },
        Request::InvokePluginAction {
            plugin: plugin(),
            action: "greet".into(),
            params: std::collections::BTreeMap::new(),
        },
        Request::ListKnownPlugins,
        Request::GetPluginSettings { plugin: plugin() },
        Request::SetPluginSettings {
            plugin: plugin(),
            values: std::collections::BTreeMap::new(),
        },
        Request::ListPluginCredentials { plugin: plugin() },
        Request::SetPluginCredential {
            plugin: plugin(),
            key: "token".into(),
            secret: deckpilot_ipc::plugins::PluginSecret::new("s3cret"),
        },
        Request::DeletePluginCredential {
            plugin: plugin(),
            key: "token".into(),
        },
        Request::GrantPluginUserOrigin {
            plugin: plugin(),
            setting: "apiUrl".into(),
            origin: "https://ghe.example.com".into(),
            private_network: false,
        },
        Request::RevokePluginUserOrigin {
            plugin: plugin(),
            setting: "apiUrl".into(),
        },
    ] {
        let refused = client.request(request).await;
        assert!(
            matches!(
                &refused,
                Err(ClientError::Unsupported {
                    needs: 10,
                    protocol: 9,
                    ..
                })
            ),
            "{refused:?}"
        );
    }
    // Refused before anything was sent.
    assert_eq!(peer.received.lock().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_10_agent_is_never_asked_to_watch_key_states() {
    let peer = peer(10, "0.8.1");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(10));
    assert_eq!(client.protocol(), 10);
    assert!(client.supports(Capability::Plugins));
    assert!(!client.supports(Capability::KeyStates));
    let refused = client
        .watch_key_states(
            deckpilot_core::ProfileId::new(),
            vec![deckpilot_core::ActionInstanceId::new()],
        )
        .await;
    assert!(
        matches!(
            &refused,
            Err(ClientError::Unsupported {
                needs: 11,
                protocol: 10,
                ..
            })
        ),
        "{refused:?}"
    );
    // Refused before anything was sent.
    assert_eq!(peer.received.lock().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_11_agent_is_never_told_about_plugin_dialogs() {
    let peer = peer(11, "0.9.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(11));
    assert_eq!(client.protocol(), 11);
    assert!(client.supports(Capability::KeyStates));
    assert!(!client.supports(Capability::PluginDialogs));
    // The subscription goes out as protocol 11 knows it: no announcement.
    let _ = client
        .subscribe_plugin_events_announcing(
            true,
            vec![deckpilot_ipc::plugin_dialogs::FEATURE.into()],
        )
        .await;
    {
        let received = peer.received.lock().unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(
            received[0]["request"],
            serde_json::json!({"type": "subscribePluginEvents", "migrations": true})
        );
    }
    // Answers are refused before anything is sent.
    let refused = client
        .request(Request::AnswerPluginDialog {
            dialog: "0f3a".into(),
            plugin: "acme.repo".into(),
            answer: deckpilot_ipc::plugin_dialogs::DialogAnswer::Cancelled {
                reason: deckpilot_ipc::plugin_dialogs::AppCancelReason::User,
            },
        })
        .await;
    assert!(
        matches!(
            &refused,
            Err(ClientError::Unsupported {
                needs: 12,
                protocol: 11,
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(peer.received.lock().unwrap().len(), 1);
}

/// Protocol 13 (the app's language): an agent of protocol 12 is never told
/// the locale; the client says so instead of sending it, and the agent keeps
/// working in English with everything else as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_12_agent_is_never_told_the_locale() {
    let peer = peer(12, "0.10.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(12));
    assert_eq!(client.protocol(), 12);
    assert!(client.supports(Capability::PluginDialogs));
    assert!(!client.supports(Capability::Locale));
    // Not sent: the agent of protocol 12 does not know it.
    assert!(!client.set_locale("pl").await.unwrap());
    assert_eq!(
        *peer.received.lock().unwrap(),
        Vec::<serde_json::Value>::new()
    );
    let refused = client
        .request(Request::SetLocale {
            locale: "pl".into(),
        })
        .await;
    assert!(
        matches!(
            &refused,
            Err(ClientError::Unsupported {
                needs: 13,
                protocol: 12,
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(
        *peer.received.lock().unwrap(),
        Vec::<serde_json::Value>::new()
    );
    // The rest of the connection is unchanged: its status is read.
    assert!(matches!(
        client.request(Request::GetStatus).await,
        Ok(Response::Status { status }) if status.locale.is_none()
    ));
}

/// Protocol 14 (simulated presses): an agent of protocol 13 has no
/// `simulateInput`; the client refuses `simulatePress` before sending it,
/// and the connection works as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_13_agent_is_never_asked_to_simulate_a_press() {
    use deckpilot_ipc::simulation::PressKind;
    let peer = peer(13, "0.10.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(13));
    assert_eq!(client.protocol(), 13);
    assert!(client.supports(Capability::Locale));
    assert!(!client.supports(Capability::SimulateInput));
    let refused = client
        .request(Request::SimulatePress {
            device: deckpilot_device::DeviceId {
                model: deckpilot_device::DeviceModelId::new("elgato.stream-deck-mk2"),
                serial: "MOCK-1".into(),
            },
            profile: deckpilot_core::ProfileId::new(),
            layout: deckpilot_core::LayoutId::new(),
            page: deckpilot_core::PageId::new(),
            control: deckpilot_device::ControlId::Key { index: 0 },
            kind: PressKind::Single,
            confirmed: false,
        })
        .await;
    assert!(
        matches!(
            &refused,
            Err(ClientError::Unsupported {
                needs: 14,
                protocol: 13,
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(
        *peer.received.lock().unwrap(),
        Vec::<serde_json::Value>::new()
    );
    assert!(matches!(
        client.request(Request::GetStatus).await,
        Ok(Response::Status { .. })
    ));
}

/// Protocol 15 (restoring bundled plugins): an agent of protocol 14 has no
/// `restoreBundled`; the client refuses `restoreBundledPlugin` before
/// sending it, and the connection works as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_14_agent_is_never_asked_to_restore_a_bundled_plugin() {
    let peer = peer(14, "0.10.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(14));
    assert_eq!(client.protocol(), 14);
    assert!(client.supports(Capability::SimulateInput));
    assert!(!client.supports(Capability::RestoreBundled));
    let refused = client
        .request(Request::RestoreBundledPlugin {
            plugin: "deckpilot.notifications".into(),
        })
        .await;
    assert!(
        matches!(
            &refused,
            Err(ClientError::Unsupported {
                needs: 15,
                protocol: 14,
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(
        *peer.received.lock().unwrap(),
        Vec::<serde_json::Value>::new()
    );
    assert!(matches!(
        client.request(Request::GetStatus).await,
        Ok(Response::Status { .. })
    ));
}

/// A protocol 15 agent (DeckPilot before the live preview): the client
/// refuses every live preview request before sending it, so the app falls
/// back to "changes reach the device when saved"; the rest works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_15_agent_is_never_asked_for_a_live_preview() {
    use deckpilot_ipc::live_preview::EditorNavigation;
    let peer = peer(15, "0.10.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(15));
    assert_eq!(client.protocol(), 15);
    assert!(client.supports(Capability::RestoreBundled));
    assert!(!client.supports(Capability::LivePreview));
    let device = deckpilot_device::DeviceId {
        model: deckpilot_device::DeviceModelId::new("elgato.stream-deck-mk2"),
        serial: "MOCK-1".into(),
    };
    for request in [
        Request::BeginLivePreview {
            device: device.clone(),
            profile: deckpilot_core::ProfileId::new(),
            layout: deckpilot_core::LayoutId::new(),
            navigation: None,
        },
        Request::ApplyLivePreview {
            session: 1,
            revision: 1,
            part: Box::default(),
            last: true,
        },
        Request::NavigateLivePreview {
            session: 1,
            navigation: EditorNavigation::LayoutBack,
        },
        Request::EndLivePreview { session: 1 },
        Request::InspectMockDevice { device },
    ] {
        let refused = client.request(request).await;
        assert!(
            matches!(
                &refused,
                Err(ClientError::Unsupported {
                    needs: 16,
                    protocol: 15,
                    ..
                })
            ),
            "{refused:?}"
        );
    }
    assert_eq!(
        *peer.received.lock().unwrap(),
        Vec::<serde_json::Value>::new()
    );
    assert!(matches!(
        client.request(Request::GetStatus).await,
        Ok(Response::Status { .. })
    ));
}

/// A protocol 18 agent (DeckPilot before Calls): the client refuses the
/// Calls requests before sending them; the rest works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_18_agent_is_never_asked_about_calls() {
    let peer = peer(18, "0.16.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(18));
    assert_eq!(client.protocol(), 18);
    assert!(client.supports(Capability::KeyLabels));
    assert!(!client.supports(Capability::Calls));
    let model = deckpilot_device::DeviceModelId::new("elgato.streamdeck.mk2");
    for request in [
        Request::GetCallsStatus,
        Request::SetCallsOverlay {
            device: deckpilot_device::DeviceId {
                model: model.clone(),
                serial: "A".into(),
            },
            on: false,
        },
        Request::RestoreCallsLayout {
            model: model.clone(),
            copy_name: "Mine".into(),
        },
        Request::SetCallsBackToWork {
            model,
            back: deckpilot_ipc::calls::BackToWork::default(),
        },
    ] {
        let refused = client.request(request).await;
        assert!(
            matches!(
                &refused,
                Err(ClientError::Unsupported {
                    needs: 19,
                    protocol: 18,
                    ..
                })
            ),
            "{refused:?}"
        );
    }
    assert_eq!(
        *peer.received.lock().unwrap(),
        Vec::<serde_json::Value>::new()
    );
    assert!(matches!(
        client.request(Request::GetStatus).await,
        Ok(Response::Status { .. })
    ));
}

/// A protocol 16 agent (DeckPilot before variables in key titles): the
/// client refuses `listDisplayVariables` and `resolveDisplayTemplates`
/// before sending them, so the app shows titles resolved by the core alone;
/// the rest works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_16_agent_is_never_asked_to_resolve_display_templates() {
    use deckpilot_core::variables::{CatalogFilter, ResolutionContext};
    let peer = peer(16, "0.13.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(16));
    assert_eq!(client.protocol(), 16);
    assert!(client.supports(Capability::LivePreview));
    assert!(!client.supports(Capability::DisplayTemplates));
    let context = ResolutionContext::preview(deckpilot_core::ProfileId::new());
    for request in [
        Request::ListDisplayVariables {
            context: Box::new(context.clone()),
            filter: Box::new(CatalogFilter::default()),
        },
        Request::ResolveDisplayTemplates {
            context: Box::new(context),
            templates: vec!["{{ projects.current.key }}".into()],
        },
    ] {
        let refused = client.request(request).await;
        assert!(
            matches!(
                &refused,
                Err(ClientError::Unsupported {
                    needs: 17,
                    protocol: 16,
                    ..
                })
            ),
            "{refused:?}"
        );
    }
    assert_eq!(
        *peer.received.lock().unwrap(),
        Vec::<serde_json::Value>::new()
    );
    assert!(matches!(
        client.request(Request::GetStatus).await,
        Ok(Response::Status { .. })
    ));
}

/// A protocol 17 agent (DeckPilot 0.15, before structured variables): the
/// client speaks 17 with it, knows that it lists no member entries and no
/// structured types, and everything else works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_17_agent_has_no_structured_variables() {
    let peer = peer(17, "0.15.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(17));
    assert_eq!(client.protocol(), 17);
    assert!(client.supports(Capability::DisplayTemplates));
    assert!(!client.supports(Capability::StructuredVariables));
    assert!(matches!(
        client.request(Request::GetStatus).await,
        Ok(Response::Status { .. })
    ));
}

/// A protocol 18 agent (DeckPilot before plugin connections): the client
/// refuses every connection request before sending it, so no token ever
/// travels to an agent that would not keep it; the rest works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_18_agent_is_never_sent_a_connection_or_its_token() {
    use deckpilot_ipc::connections::ConnectionDeployment;
    use deckpilot_ipc::plugins::PluginSecret;
    let peer = peer(18, "0.16.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(18));
    assert_eq!(client.protocol(), 18);
    assert!(!client.supports(Capability::PluginConnections));
    let plugin = "deckpilot.git-providers".to_owned();
    let id = "cn_01JD7Q0000000000000000000A".to_owned();
    for request in [
        Request::ListPluginConnections {
            plugin: plugin.clone(),
        },
        Request::CreatePluginConnection {
            plugin: plugin.clone(),
            connection_type: "gitlab".into(),
            deployment: ConnectionDeployment::SelfHosted,
            url: Some("https://code.example.com".into()),
            display_name: "Work".into(),
            allow_changes: false,
            private_network: false,
            secret: Some(PluginSecret::new("dp-test-never-sent")),
        },
        Request::SetPluginConnectionSecret {
            plugin: plugin.clone(),
            connection: id.clone(),
            secret: PluginSecret::new("dp-test-never-sent"),
        },
        Request::TestPluginConnection {
            plugin: plugin.clone(),
            connection: id.clone(),
        },
        Request::RemovePluginConnection {
            plugin: plugin.clone(),
            connection: id.clone(),
        },
    ] {
        let refused = client.request(request).await;
        assert!(
            matches!(
                &refused,
                Err(ClientError::Unsupported {
                    needs: 20,
                    protocol: 18,
                    ..
                })
            ),
            "{refused:?}"
        );
    }
    let received = peer.received.lock().unwrap().clone();
    assert!(
        !serde_json::to_string(&received)
            .unwrap()
            .contains("dp-test-never-sent"),
        "the token reached the agent"
    );
    assert!(matches!(
        client.request(Request::GetStatus).await,
        Ok(Response::Status { .. })
    ));
}

/// A protocol 20 agent (before device states): the client speaks 20 with
/// it, knows that its devices carry no `availability`, and reads its
/// status as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_20_agent_has_no_device_states() {
    let peer = peer(20, "0.16.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(20));
    assert_eq!(client.protocol(), 20);
    assert!(client.supports(Capability::PluginConnections));
    assert!(!client.supports(Capability::DeviceStates));
    let Ok(Response::Status { status }) = client.request(Request::GetStatus).await else {
        panic!("status");
    };
    assert!(status.devices.iter().all(|d| d.availability.is_none()));
}

/// A protocol 21 agent (before the tray status): the client speaks 21 with
/// it, knows that it reports no tray, and reads its status as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_21_agent_has_no_tray_status() {
    let peer = peer(21, "0.16.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(21));
    assert_eq!(client.protocol(), 21);
    assert!(client.supports(Capability::DeviceStates));
    assert!(!client.supports(Capability::TrayStatus));
    let Ok(Response::Status { status }) = client.request(Request::GetStatus).await else {
        panic!("status");
    };
    assert_eq!(status.tray, None);
}

/// A protocol 26 agent (0.20.0, before the Workday confirmation window):
/// the client speaks 26 with it, knows it has no confirmation window, and
/// never sends it a setting it would drop silently. A save without them
/// still goes out, as an older app's did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_protocol_26_agent_is_never_sent_a_confirmation_window_setting() {
    use deckpilot_core::work_session::{CountFrom, VerifyGesture};
    use deckpilot_ipc::work_session::{ElapsedFormat, WorkSessionSettings};
    let peer = peer(26, "0.20.0");
    let mut client = AgentClient::connect(&peer.paths, ClientKind::Desktop)
        .await
        .unwrap();
    assert_eq!(*peer.hellos.lock().unwrap(), downgrades(26));
    assert_eq!(client.protocol(), 26);
    assert!(client.supports(Capability::DecisionWorkflows));
    assert!(!client.supports(Capability::WorkSessionConfirmation));
    let profile = deckpilot_core::ProfileId::new();
    let settings = WorkSessionSettings {
        profile,
        start_workflow: None,
        verification_workflow: None,
        approval_ttl_seconds: 600,
        review_gap_seconds: 900,
        elapsed_format: ElapsedFormat::Minutes,
        confirm_window_ms: None,
        count_from: None,
        verify_gesture: None,
        updated_at_ms: None,
    };
    for newer in [
        WorkSessionSettings {
            confirm_window_ms: Some(5_000),
            ..settings.clone()
        },
        WorkSessionSettings {
            count_from: Some(CountFrom::Press),
            ..settings.clone()
        },
        WorkSessionSettings {
            verify_gesture: Some(VerifyGesture::DoubleClick),
            ..settings.clone()
        },
    ] {
        let refused = client
            .request(Request::SaveWorkSessionSettings {
                settings: Box::new(newer),
            })
            .await;
        assert!(
            matches!(
                &refused,
                Err(ClientError::Unsupported {
                    needs: 27,
                    protocol: 26,
                    ..
                })
            ),
            "{refused:?}"
        );
    }
    assert_eq!(peer.received.lock().unwrap().len(), 0);
    // Without them it is sent (this peer answers every such request with
    // an error, which is enough to show that it went out).
    let _ = client
        .request(Request::SaveWorkSessionSettings {
            settings: Box::new(settings),
        })
        .await;
    let received = peer.received.lock().unwrap();
    assert_eq!(received.len(), 1);
    let sent = &received[0]["request"]["settings"];
    assert_eq!(sent.get("confirmWindowMs"), None);
    assert_eq!(sent.get("countFrom"), None);
    assert_eq!(sent.get("verifyGesture"), None);
}
