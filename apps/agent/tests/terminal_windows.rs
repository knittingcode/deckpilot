//! Terminal sessions on Windows follow one switch,
//! `deckpilot_modules::terminal::WINDOWS_SESSIONS` (`docs/terminal.md`).
//! While it is off (every shipped build until the owner's checks on a
//! physical Windows 11 computer, docs/release-validation.md §4f) the agent
//! refuses every start, from the app and from `terminal.run`, with
//! `terminal.unavailable`, and the `terminal` module is not supported
//! there, so the app shows it as unavailable. Where it is on (the Windows
//! CI's test build), the module is supported and `terminal.rs` runs the
//! sessions themselves.
#![cfg(windows)]

mod support;

use std::collections::BTreeMap;

use deckpilot_core::{Os, Profile};
use deckpilot_device::mock::MockBackend;
use deckpilot_ipc::terminal::{TerminalSize, TerminalStart, reason};
use deckpilot_ipc::{ClientError, ErrorCode, Request, Response};
use deckpilot_modules::terminal::WINDOWS_SESSIONS;

use support::{TempDir, TestAgent};

#[test]
fn the_module_is_supported_on_windows_only_with_the_switch() {
    let modules = deckpilot_modules::builtin(Os::current()).modules();
    let terminal = modules
        .iter()
        .find(|m| m.manifest.id.as_str() == deckpilot_modules::terminal::MODULE_ID)
        .unwrap();
    assert_eq!(terminal.supported, WINDOWS_SESSIONS);
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_sessions_are_refused_on_windows_while_the_switch_is_off() {
    if WINDOWS_SESSIONS {
        // Sessions run here: `terminal.rs` covers them.
        return;
    }
    let dir = TempDir::new("deckpilot-terminal-windows");
    let profile = Profile::new("Work");
    let (paths, key) = support::data_dir(&dir, &profile, &[]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;
    let mut client = agent.client().await;
    let error = client
        .request(Request::StartTerminal {
            start: Box::new(TerminalStart {
                program: "cmd.exe".into(),
                args: vec!["/c".into(), "exit 0".into()],
                cwd: None,
                env: BTreeMap::new(),
                size: TerminalSize::default(),
                title: None,
            }),
        })
        .await
        .unwrap_err();
    let ClientError::Agent(error) = error else {
        panic!("{error:?}")
    };
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.reason.as_deref(), Some(reason::UNAVAILABLE));
    assert!(
        error.message.contains("not available on Windows"),
        "{}",
        error.message
    );
    // Nothing started.
    let Response::TerminalSessions { sessions } =
        client.request(Request::ListTerminals).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(sessions, Vec::new());
}
