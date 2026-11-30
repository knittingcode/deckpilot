//! Interactive terminal sessions end to end (protocol 23,
//! `docs/terminal.md`): a real agent runs programs in a PTY (macOS, Linux)
//! or a ConPTY (Windows) and the configuration app's connections type
//! into them, see their output, stop them and come back to them.
//!
//! Every wait is for something the program printed or for its exit, never
//! for a time to pass.

// Not on Windows yet: the agent refuses terminal sessions there
// (`terminal_windows.rs`, docs/terminal.md).
#![cfg(not(windows))]

mod support;

use std::collections::BTreeMap;

use deckpilot_core::Profile;
use deckpilot_device::mock::MockBackend;
use deckpilot_ipc::terminal::{
    MAX_SCROLLBACK, SecureText, TerminalExit, TerminalMessage, TerminalSession, TerminalSize,
    TerminalStart, reason,
};
use deckpilot_ipc::{AgentClient, ClientError, ClientKind, ErrorCode, Request, Response};

use support::{TIMEOUT, TempDir, TestAgent};

/// The shells the tests run, as the user would allow them on this computer.
fn allowed_executables() -> String {
    if cfg!(windows) {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        format!(
            "{root}\\System32\\cmd.exe\n{root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"
        )
    } else {
        "/bin/sh".into()
    }
}

/// The `terminal` module's settings: keys allowed or not, the shells listed.
fn terminal_settings(keys: bool) -> (deckpilot_core::ModuleId, deckpilot_core::ActionParameters) {
    use deckpilot_core::ParameterValue;
    use deckpilot_modules::terminal;
    (
        terminal::module_id(),
        deckpilot_core::ActionParameters::new()
            .with(terminal::ALLOW_SESSIONS, ParameterValue::Boolean(keys))
            .with(
                terminal::ALLOWED_EXECUTABLES,
                ParameterValue::Text(allowed_executables()),
            ),
    )
}

async fn agent() -> (TempDir, TestAgent) {
    let dir = TempDir::new("deckpilot-terminal");
    let profile = Profile::new("Work");
    let (paths, key) = support::data_dir(&dir, &profile, &[terminal_settings(false)]);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;
    (dir, agent)
}

/// `script` run by the platform's shell, chosen explicitly as the program
/// (a session never adds a shell by itself).
fn shell(unix: &str, windows: &str) -> TerminalStart {
    let (program, args) = if cfg!(windows) {
        (
            "cmd.exe",
            vec![
                "/d".to_owned(),
                "/v:on".to_owned(),
                "/c".to_owned(),
                windows.to_owned(),
            ],
        )
    } else {
        ("/bin/sh", vec!["-c".to_owned(), unix.to_owned()])
    };
    TerminalStart {
        program: program.into(),
        args,
        cwd: None,
        env: BTreeMap::new(),
        size: TerminalSize {
            cols: 100,
            rows: 30,
        },
        title: None,
    }
}

/// `script` run by PowerShell on Windows.
fn powershell(script: &str) -> TerminalStart {
    TerminalStart {
        program: "powershell.exe".into(),
        args: vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            script.into(),
        ],
        cwd: None,
        env: BTreeMap::new(),
        size: TerminalSize {
            cols: 100,
            rows: 30,
        },
        title: None,
    }
}

async fn start(client: &mut AgentClient, start: TerminalStart) -> TerminalSession {
    match client
        .request(Request::StartTerminal {
            start: Box::new(start),
        })
        .await
        .unwrap()
    {
        Response::TerminalSession { session } => *session,
        other => panic!("unexpected answer {other:?}"),
    }
}

async fn attach(client: &mut AgentClient, session: u64) -> (TerminalSession, u64, u64) {
    match client
        .request(Request::AttachTerminal { session })
        .await
        .unwrap()
    {
        Response::TerminalAttached {
            session,
            start,
            end,
        } => (*session, start, end),
        other => panic!("unexpected answer {other:?}"),
    }
}

async fn ok(client: &mut AgentClient, request: Request) {
    assert_eq!(client.request(request).await.unwrap(), Response::Ok);
}

/// Text without CSI sequences (cursor moves and colours that a ConPTY puts
/// between words), with runs of white space as one space, for matching
/// what a program printed. A ConPTY may draw spaces as cursor moves
/// forward (`CSI n C`), which count as white space.
fn plain(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        if c == 'C' {
                            out.push(' ');
                        }
                        break;
                    }
                }
            } else {
                chars.next();
            }
        } else if c == '\n' {
            out.push('\n');
        } else if c.is_whitespace() {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out.split('\n')
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a connection received of one session.
#[derive(Default)]
struct Seen {
    bytes: Vec<u8>,
    /// The offset after the last output received.
    next: u64,
    exit: Option<TerminalExit>,
    echo: Option<bool>,
}

impl Seen {
    fn text(&self) -> String {
        plain(&self.bytes)
    }
}

/// Reads `session`'s messages until `done` holds.
async fn until(
    client: &mut AgentClient,
    session: u64,
    seen: &mut Seen,
    what: &str,
    done: impl Fn(&Seen) -> bool,
) {
    let wait = async {
        while !done(seen) {
            match client.next_terminal().await.unwrap() {
                TerminalMessage::Output {
                    session: of,
                    offset,
                    data,
                    echo,
                } if of == session => {
                    assert!(offset >= seen.next, "output went backwards");
                    seen.next = offset + data.0.len() as u64;
                    seen.bytes.extend(data.0);
                    seen.echo = echo;
                }
                TerminalMessage::Exited { session: of, exit } if of == session => {
                    seen.exit = Some(exit);
                }
                _ => {}
            }
        }
    };
    let finished = tokio::time::timeout(TIMEOUT, wait).await.is_ok();
    assert!(
        finished,
        "waited for {what}; the session printed {:?} (exit {:?})",
        seen.text(),
        seen.exit
    );
}

async fn until_text(client: &mut AgentClient, session: u64, seen: &mut Seen, text: &str) {
    until(client, session, seen, text, |seen| {
        seen.text().contains(text)
    })
    .await;
}

async fn until_exit(client: &mut AgentClient, session: u64, seen: &mut Seen) -> TerminalExit {
    until(client, session, seen, "the exit", |seen| {
        seen.exit.is_some()
    })
    .await;
    seen.exit.clone().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_is_answered_and_the_same_process_continues() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let session = start(
        &mut client,
        shell(
            r#"echo starting; printf "Type TAK to continue: "; read answer; echo "got:$answer"; exit 3"#,
            "echo starting & set /p ANSWER=Type TAK to continue: & echo got:!ANSWER! & exit 3",
        ),
    )
    .await;
    assert!(session.running());
    let (_, start_offset, _) = attach(&mut client, session.id).await;
    assert_eq!(start_offset, 0);
    let mut seen = Seen::default();
    until_text(&mut client, session.id, &mut seen, "Type TAK to continue:").await;
    ok(
        &mut client,
        Request::TerminalInput {
            session: session.id,
            data: "TAK\r".into(),
        },
    )
    .await;
    until_text(&mut client, session.id, &mut seen, "got:TAK").await;
    let exit = until_exit(&mut client, session.id, &mut seen).await;
    assert_eq!(exit.code, Some(3));
    assert!(!exit.terminated);
    // Input after the end is refused.
    let error = client
        .request(Request::TerminalInput {
            session: session.id,
            data: "late\r".into(),
        })
        .await
        .unwrap_err();
    let ClientError::Agent(error) = error else {
        panic!("{error:?}")
    };
    assert_eq!(error.reason.as_deref(), Some(reason::ENDED));

    // The audit log has the start and the exit, never what was typed.
    let audit = std::fs::read_to_string(agent.paths.log_dir.join("terminal-audit.jsonl")).unwrap();
    let records: Vec<serde_json::Value> = audit
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let started = records.iter().find(|r| r["event"] == "started").unwrap();
    assert_eq!(started["session"], session.id);
    assert_eq!(started["origin"], "app");
    assert_eq!(started["executable"], session.program.as_str());
    let exited = records.iter().find(|r| r["event"] == "exited").unwrap();
    assert_eq!(exited["code"], 3);
    assert!(exited["endedAt"].as_u64().unwrap() >= exited["startedAt"].as_u64().unwrap());
    assert!(!audit.contains("TAK"), "{audit}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_allowed_executables_run_and_escalation_never_does() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let refused = |error: ClientError| match error {
        ClientError::Agent(error) => error,
        other => panic!("{other:?}"),
    };
    // A program the user has not allowed.
    let unlisted = if cfg!(windows) {
        "hostname.exe"
    } else {
        "/bin/echo"
    };
    let mut start_ = shell("true", "exit 0");
    start_.program = unlisted.into();
    start_.args = Vec::new();
    let error = refused(
        client
            .request(Request::StartTerminal {
                start: Box::new(start_),
            })
            .await
            .unwrap_err(),
    );
    assert_eq!(error.reason.as_deref(), Some(reason::NOT_ALLOWED));
    let Response::TerminalProgram { program } = client
        .request(Request::ResolveTerminalProgram {
            program: unlisted.into(),
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(!program.allowed);
    assert_eq!(program.denied, None);
    assert!(std::path::Path::new(&program.path).is_absolute());
    // Escalation never runs, also when it is listed.
    let escalation = if cfg!(windows) {
        "runas.exe"
    } else {
        "/usr/bin/sudo"
    };
    if cfg!(windows) || std::path::Path::new(escalation).exists() {
        let Response::TerminalProgram { program } = client
            .request(Request::ResolveTerminalProgram {
                program: escalation.into(),
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        assert!(program.denied.is_some(), "{program:?}");
        let mut start_ = shell("true", "exit 0");
        start_.program = escalation.into();
        let error = refused(
            client
                .request(Request::StartTerminal {
                    start: Box::new(start_),
                })
                .await
                .unwrap_err(),
        );
        assert_eq!(error.reason.as_deref(), Some(reason::DENIED));
    }
    let audit = std::fs::read_to_string(agent.paths.log_dir.join("terminal-audit.jsonl")).unwrap();
    assert!(audit.contains("terminal.notAllowed"), "{audit}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn utf8_input_and_output_arrive_intact() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let mut start_ = shell(r#"printf "Imię: "; read name; echo "cześć $name ✓""#, "");
    start_.env.insert("LANG".into(), "C.UTF-8".into());
    start_.env.insert("LC_ALL".into(), "C.UTF-8".into());
    let session = start(&mut client, start_).await;
    attach(&mut client, session.id).await;
    let mut seen = Seen::default();
    until_text(&mut client, session.id, &mut seen, "Imię:").await;
    ok(
        &mut client,
        Request::TerminalInput {
            session: session.id,
            data: "Zażółć gęślą jaźń 🦀\r".into(),
        },
    )
    .await;
    until_text(
        &mut client,
        session.id,
        &mut seen,
        "cześć Zażółć gęślą jaźń 🦀 ✓",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn large_output_is_kept_within_the_scrollback_bound() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    // About 3 MB on Unix, 2 MB on Windows: more than the scrollback keeps.
    let program = if cfg!(windows) {
        powershell("1..30000 | ForEach-Object { \"line $_ \" + ('.' * 60) }; 'END-OF-OUTPUT'")
    } else {
        shell(
            "yes 0123456789012345678901234567890123456789 | head -n 80000; echo END-OF-OUTPUT",
            "",
        )
    };
    let session = start(&mut client, program).await;
    // Not attached while it runs: the output waits in the scrollback.
    let mut events = agent.events().await;
    let ended = async {
        loop {
            if let deckpilot_ipc::AgentEvent::TerminalsChanged { sessions } =
                events.next_event().await.unwrap()
                && let Some(exit) = sessions
                    .iter()
                    .find(|s| s.id == session.id)
                    .and_then(|s| s.exit.clone())
            {
                return exit;
            }
        }
    };
    let exit = tokio::time::timeout(TIMEOUT * 3, ended).await.unwrap();
    assert_eq!(exit.code, Some(0));
    let (_, start_offset, end) = attach(&mut client, session.id).await;
    assert!(start_offset > 0, "the start was dropped");
    assert!(end - start_offset <= MAX_SCROLLBACK as u64);
    let mut seen = Seen {
        next: start_offset,
        ..Seen::default()
    };
    until_exit(&mut client, session.id, &mut seen).await;
    assert_eq!(seen.next, end, "everything kept was sent");
    assert!(seen.bytes.len() <= MAX_SCROLLBACK);
    assert!(seen.text().contains("END-OF-OUTPUT"));
}

#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_interrupts_the_program() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let program = if cfg!(windows) {
        powershell("'ready'; Start-Sleep -Seconds 60; 'not interrupted'")
    } else {
        shell(
            r"trap 'echo caught; exit 7' INT; echo ready; while :; do sleep 0.1; done",
            "",
        )
    };
    let session = start(&mut client, program).await;
    attach(&mut client, session.id).await;
    let mut seen = Seen::default();
    until_text(&mut client, session.id, &mut seen, "ready").await;
    ok(
        &mut client,
        Request::InterruptTerminal {
            session: session.id,
        },
    )
    .await;
    let exit = until_exit(&mut client, session.id, &mut seen).await;
    assert!(!exit.terminated);
    assert!(!seen.text().contains("not interrupted"));
    if cfg!(unix) {
        assert!(seen.text().contains("caught"));
        assert_eq!(exit.code, Some(7));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unexpected_exit_is_reported() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let session = start(
        &mut client,
        shell("echo bye; kill -9 $$", "echo bye & exit 42"),
    )
    .await;
    attach(&mut client, session.id).await;
    let mut seen = Seen::default();
    let exit = until_exit(&mut client, session.id, &mut seen).await;
    assert!(seen.text().contains("bye"));
    assert!(!exit.terminated);
    if cfg!(windows) {
        assert_eq!(exit.code, Some(42));
    } else {
        assert!(exit.signal.is_some(), "{exit:?}");
        assert_eq!(exit.code, None);
    }
    // The list says how it ended too.
    let Response::TerminalSessions { sessions } =
        client.request(Request::ListTerminals).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(sessions[0].exit.as_ref(), Some(&exit));
}

#[tokio::test(flavor = "multi_thread")]
async fn terminate_stops_the_program_and_what_it_started() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let program = if cfg!(windows) {
        powershell("'ready'; Start-Sleep -Seconds 120")
    } else {
        shell(r#"sleep 300 & echo "child:$!"; echo ready; wait"#, "")
    };
    let session = start(&mut client, program).await;
    attach(&mut client, session.id).await;
    let mut seen = Seen::default();
    until_text(&mut client, session.id, &mut seen, "ready").await;
    ok(
        &mut client,
        Request::TerminateTerminal {
            session: session.id,
        },
    )
    .await;
    let exit = until_exit(&mut client, session.id, &mut seen).await;
    assert!(exit.terminated);
    #[cfg(unix)]
    {
        let text = seen.text();
        let child = text
            .lines()
            .find_map(|l| l.strip_prefix("child:"))
            .unwrap()
            .trim()
            .to_owned();
        // `kill -0` fails once the background `sleep` is gone.
        let gone = async {
            loop {
                let alive = std::process::Command::new("kill")
                    .args(["-0", &child])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .unwrap()
                    .success();
                if !alive {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(TIMEOUT, gone)
            .await
            .expect("the program's child was left running");
    }
    // An ended session is closed on request and is then gone.
    ok(
        &mut client,
        Request::CloseTerminal {
            session: session.id,
        },
    )
    .await;
    let Response::TerminalSessions { sessions } =
        client.request(Request::ListTerminals).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(sessions, Vec::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_outlives_its_window_and_is_reattached_with_its_scrollback() {
    let (_dir, agent) = agent().await;
    let mut first = agent.client().await;
    let session = start(
        &mut first,
        shell(
            r#"echo first-line; read answer; echo "second:$answer""#,
            "echo first-line & set /p ANSWER= & echo second:!ANSWER!",
        ),
    )
    .await;
    attach(&mut first, session.id).await;
    let mut seen = Seen::default();
    until_text(&mut first, session.id, &mut seen, "first-line").await;
    // The window closes: its connection ends; the program keeps running.
    drop(first);

    let mut second = agent.client().await;
    let Response::TerminalSessions { sessions } =
        second.request(Request::ListTerminals).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].running());
    let (_, start_offset, end) = attach(&mut second, session.id).await;
    assert_eq!(start_offset, 0);
    assert!(end > 0);
    let mut again = Seen::default();
    until_text(&mut second, session.id, &mut again, "first-line").await;
    ok(
        &mut second,
        Request::TerminalInput {
            session: session.id,
            data: "back\r".into(),
        },
    )
    .await;
    until_text(&mut second, session.id, &mut again, "second:back").await;
    let exit = until_exit(&mut second, session.id, &mut again).await;
    assert_eq!(exit.code, Some(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn sequences_that_reach_outside_the_terminal_are_removed() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let program = if cfg!(windows) {
        powershell(
            "$e = [char]27; $b = [char]7; Write-Host (\"a$e]52;c;aGVsbG8=$b\" + \"b$e]0;evil$b\" + \"c$e]8;;https://example.com$e\\link$e]8;;$e\\\") -NoNewline; Write-Host ''",
        )
    } else {
        shell(
            r"printf 'a\033]52;c;aGVsbG8=\007b\033]0;evil\007c\033]8;;https://example.com\033\\link\033]8;;\033\\\n'",
            "",
        )
    };
    let session = start(&mut client, program).await;
    attach(&mut client, session.id).await;
    let mut seen = Seen::default();
    until_exit(&mut client, session.id, &mut seen).await;
    let text = seen.text();
    assert!(text.contains("abclink"), "{text:?}");
    let raw = String::from_utf8_lossy(&seen.bytes);
    for forbidden in ["\u{1b}]", "aGVsbG8", "evil", "example.com"] {
        assert!(!raw.contains(forbidden), "{forbidden:?} in {raw:?}");
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn secure_input_reaches_the_program_and_never_the_scrollback() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let session = start(
        &mut client,
        shell(
            r#"read -r first; stty -echo; printf "Password: "; read -r secret; stty echo; echo; echo "length:${#secret}"; read -r last"#,
            "",
        ),
    )
    .await;
    attach(&mut client, session.id).await;
    // While the terminal echoes (as it does from the start), secure input
    // is refused.
    let refused = match client
        .request(Request::TerminalSecureInput {
            session: session.id,
            data: SecureText::new("too early\r"),
        })
        .await
    {
        Err(ClientError::Agent(error)) => error,
        Ok(_) => panic!("secure input was accepted while the terminal echoes"),
        Err(other) => panic!("{other:?}"),
    };
    assert_eq!(refused.reason.as_deref(), Some(reason::ECHO_ON));
    ok(
        &mut client,
        Request::TerminalInput {
            session: session.id,
            data: "visible\r".into(),
        },
    )
    .await;
    let mut seen = Seen::default();
    until_text(&mut client, session.id, &mut seen, "Password:").await;
    assert_eq!(seen.echo, Some(false), "the prompt was read with echo off");
    ok(
        &mut client,
        Request::TerminalSecureInput {
            session: session.id,
            data: SecureText::new("hunter2-secret\r"),
        },
    )
    .await;
    until_text(&mut client, session.id, &mut seen, "length:14").await;
    ok(
        &mut client,
        Request::TerminalInput {
            session: session.id,
            data: "done\r".into(),
        },
    )
    .await;
    until_exit(&mut client, session.id, &mut seen).await;
    // Neither this connection nor one attaching later sees it.
    assert!(!String::from_utf8_lossy(&seen.bytes).contains("hunter2"));
    let mut later = agent.client().await;
    attach(&mut later, session.id).await;
    let mut kept = Seen::default();
    until_exit(&mut later, session.id, &mut kept).await;
    assert!(String::from_utf8_lossy(&kept.bytes).contains("visible"));
    assert!(!String::from_utf8_lossy(&kept.bytes).contains("hunter2"));
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn secure_input_is_refused_where_echo_cannot_be_checked() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let session = start(&mut client, shell("", "set /p X=Password: ")).await;
    let error = client
        .request(Request::TerminalSecureInput {
            session: session.id,
            data: SecureText::new("secret\r"),
        })
        .await
        .unwrap_err();
    let ClientError::Agent(error) = error else {
        panic!("{error:?}")
    };
    assert_eq!(error.reason.as_deref(), Some(reason::ECHO_UNKNOWN));
    ok(
        &mut client,
        Request::TerminateTerminal {
            session: session.id,
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn starts_are_checked() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let refused = |error: ClientError| match error {
        ClientError::Agent(error) => error,
        other => panic!("{other:?}"),
    };
    let mut missing = shell("true", "exit 0");
    missing.program = "deckpilot-no-such-program-anywhere".into();
    let error = refused(
        client
            .request(Request::StartTerminal {
                start: Box::new(missing),
            })
            .await
            .unwrap_err(),
    );
    assert_eq!(error.reason.as_deref(), Some(reason::PROGRAM_NOT_FOUND));
    let mut relative = shell("true", "exit 0");
    relative.program = "bin/tool".into();
    let error = refused(
        client
            .request(Request::StartTerminal {
                start: Box::new(relative),
            })
            .await
            .unwrap_err(),
    );
    assert_eq!(error.reason.as_deref(), Some(reason::PROGRAM_NOT_FOUND));
    let mut cwd = shell("true", "exit 0");
    cwd.cwd = Some("not/absolute".into());
    let error = refused(
        client
            .request(Request::StartTerminal {
                start: Box::new(cwd),
            })
            .await
            .unwrap_err(),
    );
    assert_eq!(error.reason.as_deref(), Some(reason::INVALID_CWD));
    let mut env = shell("true", "exit 0");
    env.env.insert("LD_PRELOAD".into(), "/tmp/x.so".into());
    let error = refused(
        client
            .request(Request::StartTerminal {
                start: Box::new(env),
            })
            .await
            .unwrap_err(),
    );
    assert_eq!(error.reason.as_deref(), Some(reason::INVALID_ENV));
    let error = refused(
        client
            .request(Request::AttachTerminal { session: 999 })
            .await
            .unwrap_err(),
    );
    assert_eq!(error.code, ErrorCode::NotFound);

    // The working folder and environment reach the program.
    let folder = TempDir::new("deckpilot-terminal-cwd");
    let mut here = shell(
        r#"echo "cwd:$(pwd -P)"; echo "var:$BONPRIX_STAGE""#,
        "echo cwd:!CD! & echo var:!BONPRIX_STAGE!",
    );
    let canonical = std::fs::canonicalize(folder.path()).unwrap();
    here.cwd = Some(folder.path().to_string_lossy().into_owned());
    here.env.insert("BONPRIX_STAGE".into(), "test".into());
    let session = start(&mut client, here).await;
    attach(&mut client, session.id).await;
    let mut seen = Seen::default();
    until_exit(&mut client, session.id, &mut seen).await;
    let text = seen.text();
    assert!(text.contains("var:test"), "{text:?}");
    let name = canonical
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(text.contains(&name), "{text:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_configuration_app_of_protocol_23_uses_terminals() {
    let (_dir, agent) = agent().await;
    let mut other = AgentClient::connect(&agent.paths, ClientKind::Other)
        .await
        .unwrap();
    let error = other.request(Request::ListTerminals).await.unwrap_err();
    let ClientError::Agent(error) = error else {
        panic!("{error:?}")
    };
    assert_eq!(error.code, ErrorCode::Unauthorized);
    assert_eq!(error.reason.as_deref(), Some(reason::DESKTOP_ONLY));

    let mut old = AgentClient::connect_with_protocol(&agent.paths, ClientKind::Desktop, 22)
        .await
        .unwrap();
    assert!(matches!(
        old.request(Request::ListTerminals).await,
        Err(ClientError::Unsupported { needs: 23, .. })
    ));
}

/// `terminal.run` on a key: a program bound on this computer, with its
/// arguments, in a session the app attaches to and answers.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_run_action_starts_a_session_the_app_answers() {
    use deckpilot_core::{
        ActionParameters, MachineConfig, MachineResourceBinding, Os, ParameterValue, ResourceKey,
        ResourceKind, ResourceRef,
    };
    use deckpilot_ipc::terminal::TerminalOrigin;
    use deckpilot_modules::terminal;
    use deckpilot_storage::ConfigStore as _;

    let dir = TempDir::new("deckpilot-terminal-action");
    let mut profile = Profile::new("Work");
    let (program, arguments) = if cfg!(windows) {
        (
            "cmd.exe",
            "/d\n/v:on\n/c\nset /p ANSWER=Type TAK to continue: & echo got:!ANSWER!",
        )
    } else {
        (
            "/bin/sh",
            "-c\nprintf 'Type TAK to continue: '; read answer; echo \"got:$answer\"",
        )
    };
    // The module is off by default until the app's Terminals view ships.
    let mut modules = deckpilot_modules::builtin(Os::current());
    modules.set_enabled(&terminal::module_id(), true).unwrap();
    let instance = modules
        .action_registry()
        .create_instance(
            "Bonprix",
            terminal::run_id(),
            &ActionParameters::new()
                .with(
                    "program",
                    ParameterValue::Resource(ResourceRef::Fixed {
                        key: ResourceKey::new("bonprix").unwrap(),
                    }),
                )
                .with("arguments", ParameterValue::Text(arguments.into()))
                .with("title", ParameterValue::Text("bonprix start".into())),
        )
        .unwrap();
    let action = instance.id;
    profile.actions.push(instance);
    let (paths, key) = support::data_dir(&dir, &profile, &[terminal_settings(true)]);
    let mut machine = MachineConfig::new(Os::current());
    machine.set_binding(MachineResourceBinding {
        key: ResourceKey::new("bonprix").unwrap(),
        kind: ResourceKind::Other,
        value: program.into(),
    });
    support::open_store(&paths, &key)
        .save_machine_config(&machine)
        .unwrap();
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;

    let mut client = agent.client().await;
    let Response::ActionResult { result } =
        client.request(Request::RunAction { action }).await.unwrap()
    else {
        panic!()
    };
    assert!(result.is_success(), "{result:?}");
    let id: u64 = result.data["session"].parse().unwrap();
    let Response::TerminalSessions { sessions } =
        client.request(Request::ListTerminals).await.unwrap()
    else {
        panic!()
    };
    let session = sessions.iter().find(|s| s.id == id).unwrap();
    assert_eq!(session.origin, TerminalOrigin::Action);
    assert_eq!(session.title, "bonprix start");

    attach(&mut client, id).await;
    let mut seen = Seen::default();
    until_text(&mut client, id, &mut seen, "Type TAK to continue:").await;
    ok(
        &mut client,
        Request::TerminalInput {
            session: id,
            data: "TAK\r".into(),
        },
    )
    .await;
    until_text(&mut client, id, &mut seen, "got:TAK").await;
    assert_eq!(until_exit(&mut client, id, &mut seen).await.code, Some(0));
}
