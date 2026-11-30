//! Terminal sessions are not available on Windows yet (`docs/terminal.md`):
//! the agent refuses every start, from the app and from `terminal.run`,
//! with `terminal.unavailable`, and the `terminal` module is not
//! supported there, so the app shows it as unavailable.
#![cfg(windows)]

mod support;

use std::collections::BTreeMap;

use deckpilot_core::{Os, Profile};
use deckpilot_device::mock::MockBackend;
use deckpilot_ipc::terminal::{TerminalSize, TerminalStart, reason};
use deckpilot_ipc::{ClientError, ErrorCode, Request};

use support::{TempDir, TestAgent};

#[tokio::test(flavor = "multi_thread")]
async fn terminal_sessions_are_refused_on_windows() {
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

    // The module, and with it `terminal.run`, is not supported here.
    let modules = deckpilot_modules::builtin(Os::current()).modules();
    let terminal = modules
        .iter()
        .find(|m| m.manifest.id.as_str() == deckpilot_modules::terminal::MODULE_ID)
        .unwrap();
    assert!(!terminal.supported);
}
