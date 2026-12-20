//! Interactive terminal sessions end to end (protocol 23,
//! `docs/terminal.md`): a real agent runs programs in a PTY (macOS, Linux)
//! or a ConPTY (Windows) and the configuration app's connections type
//! into them, see their output, stop them and come back to them.
//!
//! Every wait is for something the program printed or for its exit, never
//! for a time to pass.

// On Windows only in a build where sessions run there (the Windows CI's
// `windows-terminal-sessions-tests` step); otherwise the agent refuses
// them (`terminal_windows.rs`, docs/terminal.md).
#![cfg(any(not(windows), feature = "windows-terminal-sessions-tests"))]

mod support;
// The Projects plugin (the project variables follow it) through the real
// agent and host: `project_command` below.
#[cfg(all(unix, feature = "plugins"))]
#[path = "support/first_party.rs"]
mod first_party;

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
        // Windows PowerShell does not act on Ctrl+C while it looks for the
        // module of the command it runs (seconds in CI): the module is
        // loaded before "ready", so the interrupt reaches `Start-Sleep`.
        powershell(
            "Import-Module Microsoft.PowerShell.Utility; 'ready'; Start-Sleep -Seconds 60; \
             'not interrupted'",
        )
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

/// The value a script printed on a line `name…`.
#[cfg(unix)]
fn printed(text: &str, name: &str) -> String {
    text.lines()
        .find_map(|l| l.strip_prefix(name))
        .unwrap_or_else(|| panic!("no {name} in {text:?}"))
        .trim()
        .to_owned()
}

/// A background program a session started that ignores `SIGHUP` and does
/// not hold the terminal (`nohup … >/dev/null 2>&1 </dev/null &`), found by
/// its pid and by a `sleep` duration no other process uses. Made before the
/// session starts: when dropped, whatever still runs with that duration in
/// its command line (the program, the session's shell) is killed, so a
/// test that fails anywhere leaves nothing behind.
#[cfg(unix)]
struct Orphan {
    marker: String,
    pid: Option<String>,
}

#[cfg(unix)]
impl Orphan {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};
        // Tests run at once: each takes its own number, or one test's
        // cleanup would kill another's processes.
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        // A `sleep` duration unique to this test, below 2^31: macOS
        // `sleep` refuses longer durations.
        let marker = format!(
            "4{:04}{:02}{:02}",
            std::process::id() % 10_000,
            NEXT.fetch_add(1, Ordering::SeqCst) % 100,
            (nanos / 1000) % 100
        );
        Self { marker, pid: None }
    }

    /// The script: starts the orphan, writes its pid to `pid_file`, prints
    /// the shell's pid (the session's process group) and the orphan's
    /// group, then runs `then`. Before it prints the orphan's command, it
    /// waits (at most 500 tries 10 ms apart) until `nohup` has started `sleep` in its place:
    /// right after `&` the pid can still be the forked shell (a run
    /// on a slow macOS runner printed `/bin/sh -c …`).
    fn script(&self, pid_file: &std::path::Path, then: &str) -> String {
        format!(
            "nohup sleep {marker} >/dev/null 2>&1 </dev/null & echo $! > '{pid}'; \
             i=0; while [ $i -lt 500 ] && ! ps -o command= -p $! | grep -q 'sleep {marker}$'; \
             do sleep 0.01; i=$((i+1)); done; \
             echo \"self:$$\"; echo \"group:$(ps -o pgid= -p $!)\"; \
             echo \"command:$(ps -o command= -p $!)\"; echo ready; {then}",
            marker = self.marker,
            pid = pid_file.display()
        )
    }

    /// Whether the orphan still runs: its pid is alive and is still the
    /// `sleep` started here (never a reused pid).
    fn alive(&self) -> bool {
        let pid = self.pid.as_deref().expect("the orphan was not found");
        let out = std::process::Command::new("ps")
            .args(["-o", "command=", "-p", pid])
            .output()
            .unwrap();
        out.status.success()
            && String::from_utf8_lossy(&out.stdout).contains(&format!("sleep {}", self.marker))
    }

    /// Reads the pid the script wrote and checks the orphan ran, in the
    /// session's process group, as the script saw it.
    fn found(&mut self, pid_file: &std::path::Path, text: &str) {
        self.pid = Some(std::fs::read_to_string(pid_file).unwrap().trim().to_owned());
        // `nohup sleep …` until `nohup` has started `sleep` in its place.
        let command = printed(text, "command:");
        assert!(
            command.ends_with(&format!("sleep {}", self.marker)),
            "the background program did not start: {command:?}"
        );
        assert_eq!(
            printed(text, "group:"),
            printed(text, "self:"),
            "the background program is not in the session's process group"
        );
    }

    /// Waits a little for the orphan to be gone.
    async fn gone(&self) -> bool {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(6);
        while tokio::time::Instant::now() < deadline {
            if !self.alive() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        false
    }
}

#[cfg(unix)]
impl Drop for Orphan {
    fn drop(&mut self) {
        // Only processes of this test have the unique duration in their
        // command line. `SIGKILL` also ends a stopped one.
        let _ = std::process::Command::new("pkill")
            .args(["-9", "-f", &format!("sleep {}", self.marker)])
            .status();
    }
}

/// Issue #707: Stop ends what the program started in its process group,
/// also a program that ignores `SIGHUP` and does not hold the terminal.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn terminate_ends_children_that_ignore_hangup() {
    let mut orphan = Orphan::new();
    let (dir, agent) = agent().await;
    let mut client = agent.client().await;
    let pid_file = dir.path().join("orphan.pid");
    let session = start(&mut client, shell(&orphan.script(&pid_file, "wait"), "")).await;
    attach(&mut client, session.id).await;
    let mut seen = Seen::default();
    until_text(&mut client, session.id, &mut seen, "ready").await;
    orphan.found(&pid_file, &seen.text());
    assert!(orphan.alive());
    ok(
        &mut client,
        Request::TerminateTerminal {
            session: session.id,
        },
    )
    .await;
    let exit = until_exit(&mut client, session.id, &mut seen).await;
    assert!(exit.terminated, "{exit:?}");
    assert!(
        orphan.gone().await,
        "the background program that ignores SIGHUP was left running after Stop"
    );
}

/// Issue #707: a session that ends by itself ends what it left running in
/// its process group, also a program that ignores `SIGHUP` and does not
/// hold the terminal; the exit is still the program's own.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_natural_exit_ends_children_that_ignore_hangup() {
    let mut orphan = Orphan::new();
    let (dir, agent) = agent().await;
    let mut client = agent.client().await;
    let pid_file = dir.path().join("orphan.pid");
    let session = start(
        &mut client,
        shell(&orphan.script(&pid_file, "sleep 0.2; exit 0"), ""),
    )
    .await;
    attach(&mut client, session.id).await;
    let mut seen = Seen::default();
    let exit = until_exit(&mut client, session.id, &mut seen).await;
    orphan.found(&pid_file, &seen.text());
    assert!(!exit.terminated, "{exit:?}");
    assert_eq!(exit.code, Some(0), "{exit:?}");
    assert!(
        orphan.gone().await,
        "the background program that ignores SIGHUP was left running after the session ended"
    );
}

/// A stopped program (`SIGSTOP`) has not ended: its session keeps running
/// and nothing in its group is killed (macOS reports a stop to the wait
/// for the program's exit, #707's review). This test waits for time to
/// pass: longer than the after-exit wait for the output, after which a
/// session wrongly taken for ended would be killed.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_program_is_not_taken_for_ended() {
    let guard = Orphan::new();
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let session = start(
        &mut client,
        shell(
            &format!("echo \"self:$$\"; echo ready; sleep {}", guard.marker),
            "",
        ),
    )
    .await;
    attach(&mut client, session.id).await;
    let mut seen = Seen::default();
    until_text(&mut client, session.id, &mut seen, "ready").await;
    let leader = printed(&seen.text(), "self:");
    let signal = |name: &str| {
        std::process::Command::new("kill")
            .args([name, &leader])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    assert!(signal("-STOP"));
    tokio::time::sleep(std::time::Duration::from_millis(3500)).await;
    assert!(signal("-0"), "the stopped program was killed");
    let Response::TerminalSessions { sessions } =
        client.request(Request::ListTerminals).await.unwrap()
    else {
        panic!()
    };
    let listed = sessions.iter().find(|s| s.id == session.id).unwrap();
    assert!(
        listed.running(),
        "a stopped program ended its session: {listed:?}"
    );
    assert!(signal("-CONT"));
    ok(
        &mut client,
        Request::TerminateTerminal {
            session: session.id,
        },
    )
    .await;
    let exit = until_exit(&mut client, session.id, &mut seen).await;
    assert!(exit.terminated, "{exit:?}");
    assert_eq!(exit.code, None, "{exit:?}");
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
        // Strings in single quotes and ST (`ESC \`) as the terminator: no
        // double quote in the command line, and no BEL, which the console
        // host turns into a beep of its own (BEL-terminated strings are
        // covered by the Unix run and the filter's unit tests).
        powershell(
            "$e = [char]27; $st = $e + '\\'; \
             [Console]::Out.Write('a' + $e + ']52;c;aGVsbG8=' + $st + 'b' + $e + ']0;evil' + $st + \
             'c' + $e + ']8;;https://example.com' + $st + 'link' + $e + ']8;;' + $st); \
             [Console]::Out.WriteLine('')",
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

/// A program that beeps (BEL) neither freezes its session nor loses the
/// text around the bell; the bell itself is passed on to the widget.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_bell_neither_freezes_the_session_nor_loses_text() {
    let (_dir, agent) = agent().await;
    let mut client = agent.client().await;
    let cases = [
        (
            "PowerShell",
            powershell("[Console]::Out.Write('x' + [char]7 + 'y'); [Console]::Out.WriteLine('')"),
        ),
        ("cmd", shell("", "echo x\u{7}y")),
    ];
    for (name, program) in cases {
        let session = start(&mut client, program).await;
        attach(&mut client, session.id).await;
        let mut seen = Seen::default();
        let exit = until_exit(&mut client, session.id, &mut seen).await;
        assert_eq!(exit.code, Some(0), "{name}");
        let without_bell: Vec<u8> = seen.bytes.iter().copied().filter(|&b| b != 7).collect();
        assert!(
            plain(&without_bell).contains("xy"),
            "{name}: {:?}",
            String::from_utf8_lossy(&seen.bytes)
        );
        assert!(
            seen.bytes.contains(&7),
            "{name}: the bell was not passed on: {:?}",
            String::from_utf8_lossy(&seen.bytes)
        );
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
    let instance = support::registry()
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

/// The V1 review's M1: a node output (a plugin's, a web request's, a
/// program's) with a line break never becomes several arguments of a
/// program a workflow starts. Mapped into `terminal.run`'s `arguments`,
/// `"a\n--evil"` is refused before anything starts; the message names the
/// reference, never the value.
#[tokio::test(flavor = "multi_thread")]
async fn a_node_output_with_a_line_break_never_becomes_arguments() {
    use deckpilot_core::graph::{ValueKind, WorkflowVariable};
    use deckpilot_core::{
        ActionParameters, MachineConfig, MachineResourceBinding, Os, ParameterValue, ResourceKey,
        ResourceKind, ResourceRef,
    };
    use deckpilot_modules::terminal;
    use deckpilot_storage::ConfigStore as _;
    use serde_json::json;

    let dir = TempDir::new("deckpilot-terminal-output-line-break");
    let mut profile = Profile::new("Work");
    let instance = support::registry()
        .create_instance(
            "Echo",
            terminal::run_id(),
            &ActionParameters::new().with(
                "program",
                ParameterValue::Resource(ResourceRef::Fixed {
                    key: ResourceKey::new("echo").unwrap(),
                }),
            ),
        )
        .unwrap();
    let action = instance.id;
    profile.actions.push(instance);
    let mut workflow = support::graph_workflow(
        "Output into arguments",
        support::graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "remember", "type": "setVariable", "values": {
                    "evil": {"type": "template", "template": "a\n--evil"},
                }},
                {"id": "run", "type": "action", "action": action, "mappings": {
                    "arguments": {"type": "output", "reference": {"node": "vars", "output": "evil"}},
                }},
            ]),
            &json!([
                {"from": "start", "to": "remember"},
                {"from": "remember", "to": "run"},
            ]),
        ),
    );
    workflow.variables = vec![WorkflowVariable::new("evil", ValueKind::Text)];
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    let (paths, key) = support::data_dir(&dir, &profile, &[terminal_settings(true)]);
    let mut machine = MachineConfig::new(Os::current());
    machine.set_binding(MachineResourceBinding {
        key: ResourceKey::new("echo").unwrap(),
        kind: ResourceKind::Other,
        value: "/bin/echo".into(),
    });
    support::open_store(&paths, &key)
        .save_machine_config(&machine)
        .unwrap();
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;

    let started = agent.start_workflow(workflow_id).await.unwrap();
    let record = agent.wait_finished(started.id).await;
    let run = record
        .nodes
        .iter()
        .find(|n| n.node.as_str() == "run")
        .unwrap_or_else(|| panic!("{record:#?}"));
    let error = run.error.as_ref().unwrap_or_else(|| panic!("{record:#?}"));
    assert!(
        error.message.contains("steps.vars.output.evil"),
        "{error:?}"
    );
    assert!(!error.message.contains("--evil"), "{error:?}");
    let mut client = agent.client().await;
    let Response::TerminalSessions { sessions } =
        client.request(Request::ListTerminals).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(sessions, Vec::new(), "nothing started");
}

/// QA 2026-12 (W4/W5): what a workflow node passes to a shell, end to end.
/// A node's own values are the user's, as a key's override is: a shell
/// chosen as the node's Program with Arguments written as they are runs,
/// and so does a Program a node maps from a variable with Arguments written
/// as they are (still only an allowed executable). Values of a workflow
/// variable or another step, written into the node's Arguments or mapped
/// there, never reach the shell, whatever the settings; a shared variable
/// written into them does only after the opt-in the refusal names.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)] // One fixture, then each way in.
async fn what_a_workflow_node_passes_to_a_shell() {
    use deckpilot_core::graph::{ValueKind, WorkflowVariable};
    use deckpilot_core::variables::{
        ScopeKey, VariableDefinition, VariableKey, VariableScope, VariableType, VariableValue,
    };
    use deckpilot_core::{
        ActionParameters, MachineConfig, MachineResourceBinding, Os, ResourceKey, ResourceKind,
        ResourceRef,
    };
    use deckpilot_modules::terminal;
    use deckpilot_storage::ConfigStore as _;
    use serde_json::{Value, json};

    const SETTING: &str = "Shells that may receive values from variables";
    let dir = TempDir::new("deckpilot-terminal-node-values");
    let mut profile = Profile::new("Work");
    let instance = support::registry()
        .create_instance(
            "Run in terminal",
            terminal::run_id(),
            &ActionParameters::new(),
        )
        .unwrap();
    let action = instance.id;
    profile.actions.push(instance);
    let text = |value: &str| json!({"type": "text", "value": value});
    let template = |value: &str| json!({"type": "template", "value": value});
    let shell = text("/bin/sh");
    let mut workflow = |name: &str, overrides: Value, mappings: Value| {
        let mut workflow = support::graph_workflow(
            name,
            support::graph(
                &json!([
                    {"id": "start", "type": "trigger"},
                    {"id": "remember", "type": "setVariable", "values": {
                        "script": {"type": "template", "template": "echo from-a-step"},
                    }},
                    {"id": "run", "type": "action", "action": action,
                     "overrides": overrides, "mappings": mappings},
                ]),
                &json!([
                    {"from": "start", "to": "remember"},
                    {"from": "remember", "to": "run"},
                ]),
            ),
        );
        workflow.variables = vec![WorkflowVariable::new("script", ValueKind::Text)];
        let id = workflow.id;
        profile.workflows.push(workflow);
        id
    };
    let written = workflow(
        "Written in the node",
        json!({"program": shell, "arguments": text("-c\necho \"node-written $0\"; exit 0")}),
        json!({}),
    );
    let mapped_arguments = workflow(
        "Arguments mapped from a step",
        json!({"program": shell}),
        json!({"arguments": {"type": "output", "reference": {"node": "vars", "output": "script"}}}),
    );
    let step_template = workflow(
        "A workflow variable written into the Arguments",
        json!({"program": shell, "arguments": template("-c\n{{ steps.vars.output.script }}")}),
        json!({}),
    );
    let shared_template = workflow(
        "A shared variable written into the Arguments",
        json!({"program": shell, "arguments": template("-c\n{{ shared.qa.script }}")}),
        json!({}),
    );
    let mapped_both = workflow(
        "Program and Arguments mapped from variables",
        json!({}),
        json!({
            "program": {"type": "variable", "reference": "shared.qa.shell"},
            "arguments": {"type": "variable", "reference": "shared.qa.script"},
        }),
    );
    let mapped_program = workflow(
        "Program mapped, Arguments written",
        json!({"arguments": text("-c\necho mapped-program; exit 0")}),
        json!({"program": {"type": "variable", "reference": "shared.qa.shell"}}),
    );
    let mapped_unallowed = workflow(
        "A mapped Program that is not allowed",
        json!({"arguments": text("hi")}),
        json!({"program": {"type": "variable", "reference": "shared.qa.echo"}}),
    );
    // Only /bin/sh is allowed; no shell may receive values of variables.
    let (paths, key) = support::data_dir(&dir, &profile, &[terminal_settings(true)]);
    let store = support::open_store(&paths, &key);
    let mut machine = MachineConfig::new(Os::current());
    for (name, value) in [("shell", "/bin/sh"), ("echo", "/bin/echo")] {
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new(name).unwrap(),
            kind: ResourceKind::Other,
            value: value.into(),
        });
    }
    store.save_machine_config(&machine).unwrap();
    let shared = |name: &str, kind: VariableType, value: VariableValue| {
        let variable = VariableKey::new(name).unwrap();
        store
            .save_shared_variable(&VariableDefinition::new(
                variable.clone(),
                kind,
                &[VariableScope::Global],
            ))
            .unwrap();
        store
            .set_shared_variable_value(&variable, &ScopeKey::Global, &value)
            .unwrap();
    };
    shared(
        "qa.script",
        VariableType::String,
        VariableValue::String("echo shared".into()),
    );
    for (name, resource) in [("qa.shell", "shell"), ("qa.echo", "echo")] {
        shared(
            name,
            VariableType::Resource { kind: None },
            VariableValue::Resource(ResourceRef::Fixed {
                key: ResourceKey::new(resource).unwrap(),
            }),
        );
    }
    drop(store);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;
    let mut client = agent.client().await;
    let run = async |workflow| {
        let started = agent.start_workflow(workflow).await.unwrap();
        let record = agent.wait_finished(started.id).await;
        record
            .nodes
            .iter()
            .find(|n| n.node.as_str() == "run")
            .cloned()
            .unwrap_or_else(|| panic!("{record:#?}"))
    };
    let mut sessions = async || {
        let Response::TerminalSessions { sessions } =
            client.request(Request::ListTerminals).await.unwrap()
        else {
            panic!()
        };
        sessions
    };

    // Never a workflow variable or another step's value, mapped or written
    // into the node: the refusal does not offer the opt-in, which cannot help.
    for (workflow, why) in [
        (mapped_arguments, "whatever the settings"),
        (step_template, "whatever the settings"),
        (mapped_both, "never one named by a variable"),
    ] {
        let node = run(workflow).await;
        let error = node.error.clone().unwrap_or_else(|| panic!("{node:#?}"));
        assert_eq!(
            error.action_code.as_deref(),
            Some(terminal::codes::SHELL_INTERPOLATION),
            "{error:?}"
        );
        assert!(error.message.contains(why), "{error:?}");
        assert!(!error.message.contains(SETTING), "{error:?}");
        assert!(
            !error.message.contains(terminal::VARIABLE_SHELLS),
            "{error:?}"
        );
    }
    // A shared variable written into the node's Arguments: refused until the
    // shell is opted in, and the message names that setting as Settings does.
    let node = run(shared_template).await;
    let error = node.error.clone().unwrap_or_else(|| panic!("{node:#?}"));
    assert_eq!(
        error.action_code.as_deref(),
        Some(terminal::codes::SHELL_INTERPOLATION),
        "{error:?}"
    );
    assert!(error.message.contains(SETTING), "{error:?}");
    assert!(
        !error.message.contains(terminal::VARIABLE_SHELLS),
        "{error:?}"
    );
    // A mapped Program is still checked against the allowed executables.
    let node = run(mapped_unallowed).await;
    let error = node.error.clone().unwrap_or_else(|| panic!("{node:#?}"));
    assert!(
        error.message.contains("not an allowed executable"),
        "{error:?}"
    );
    assert_eq!(sessions().await, Vec::new(), "nothing started");

    // Arguments written as they are: the node's own Program, and a Program
    // the node maps from a variable (as on a key's binding), both run.
    for workflow in [written, mapped_program] {
        let node = run(workflow).await;
        assert!(node.error.is_none(), "{node:#?}");
    }
    let started = sessions().await;
    assert_eq!(started.len(), 2, "{started:?}");
    assert!(
        started.iter().all(|s| s.program == "/bin/sh"),
        "{started:?}"
    );
}

/// Issue #697 (the security review of #687): the opt-in that refusal names
/// works from a workflow node, end to end. A shell in both *Allowed
/// executables* and *Shells that may receive values from variables*,
/// written as the node's Program, with a shared variable templated into the
/// node's Arguments: the run starts that shell and the variable's value
/// arrives as one whole argument. The opt-in never reaches a workflow
/// variable or another step's value: those stay refused with the shell
/// opted in, and nothing starts for them.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)] // One fixture, then the refusal and the run.
async fn an_opted_in_shell_written_in_a_node_receives_a_shared_variable() {
    use deckpilot_core::graph::{ValueKind, WorkflowVariable};
    use deckpilot_core::variables::{
        ScopeKey, VariableDefinition, VariableKey, VariableScope, VariableType, VariableValue,
    };
    use deckpilot_core::{ActionParameters, ParameterValue};
    use deckpilot_modules::terminal;
    use serde_json::{Value, json};

    let dir = TempDir::new("deckpilot-terminal-node-opt-in");
    let mut profile = Profile::new("Work");
    let instance = support::registry()
        .create_instance(
            "Run in terminal",
            terminal::run_id(),
            &ActionParameters::new(),
        )
        .unwrap();
    let action = instance.id;
    profile.actions.push(instance);
    let text = |value: &str| json!({"type": "text", "value": value});
    let template = |value: &str| json!({"type": "template", "value": value});
    let mut workflow = |name: &str, overrides: Value| {
        let mut workflow = support::graph_workflow(
            name,
            support::graph(
                &json!([
                    {"id": "start", "type": "trigger"},
                    {"id": "remember", "type": "setVariable", "values": {
                        "script": {"type": "template", "template": "echo from-a-step"},
                    }},
                    {"id": "run", "type": "action", "action": action,
                     "overrides": overrides},
                ]),
                &json!([
                    {"from": "start", "to": "remember"},
                    {"from": "remember", "to": "run"},
                ]),
            ),
        );
        workflow.variables = vec![WorkflowVariable::new("script", ValueKind::Text)];
        let id = workflow.id;
        profile.workflows.push(workflow);
        id
    };
    // The Program written in the node (Value for this node), never a
    // literal of the action itself, which has no parameters.
    let shared_template = workflow(
        "A shared variable written into the Arguments",
        json!({"program": text("/bin/sh"), "arguments": template("-c\n{{ shared.qa.script }}")}),
    );
    let step_template = workflow(
        "A workflow variable written into the Arguments",
        json!({"program": text("/bin/sh"), "arguments": template("-c\n{{ steps.vars.output.script }}")}),
    );
    // /bin/sh in both allow-lists: the user's explicit opt-in.
    let settings = (
        terminal::module_id(),
        ActionParameters::new()
            .with(terminal::ALLOW_SESSIONS, ParameterValue::Boolean(true))
            .with(
                terminal::ALLOWED_EXECUTABLES,
                ParameterValue::Text("/bin/sh".into()),
            )
            .with(
                terminal::VARIABLE_SHELLS,
                ParameterValue::Text("/bin/sh".into()),
            ),
    );
    let (paths, key) = support::data_dir(&dir, &profile, &[settings]);
    let store = support::open_store(&paths, &key);
    let variable = VariableKey::new("qa.script").unwrap();
    store
        .save_shared_variable(&VariableDefinition::new(
            variable.clone(),
            VariableType::String,
            &[VariableScope::Global],
        ))
        .unwrap();
    // One argument with spaces and a quote: it must arrive whole, as `-c`'s
    // script, never split into several arguments. It waits for a line so
    // the session is still there when the test attaches.
    store
        .set_shared_variable_value(
            &variable,
            &ScopeKey::Global,
            &VariableValue::String(
                "printf 'opted-in:%s\\n' 'one whole argument'; read answer; echo \"done:$answer\""
                    .into(),
            ),
        )
        .unwrap();
    drop(store);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;
    let mut client = agent.client().await;
    let run = async |workflow| {
        let started = agent.start_workflow(workflow).await.unwrap();
        let record = agent.wait_finished(started.id).await;
        record
            .nodes
            .iter()
            .find(|n| n.node.as_str() == "run")
            .cloned()
            .unwrap_or_else(|| panic!("{record:#?}"))
    };

    // The opt-in does not reach another step's value.
    let node = run(step_template).await;
    let error = node.error.clone().unwrap_or_else(|| panic!("{node:#?}"));
    assert_eq!(
        error.action_code.as_deref(),
        Some(terminal::codes::SHELL_INTERPOLATION),
        "{error:?}"
    );
    let Response::TerminalSessions { sessions } =
        client.request(Request::ListTerminals).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(sessions, Vec::new(), "nothing started");

    // A shared variable does: the opted-in shell runs its value.
    let node = run(shared_template).await;
    assert!(node.error.is_none(), "{node:#?}");
    let Response::TerminalSessions { sessions } =
        client.request(Request::ListTerminals).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    assert_eq!(sessions[0].program, "/bin/sh");
    let id = sessions[0].id;
    attach(&mut client, id).await;
    let mut seen = Seen::default();
    until_text(&mut client, id, &mut seen, "opted-in:one whole argument").await;
    ok(
        &mut client,
        Request::TerminalInput {
            session: id,
            data: "yes\r".into(),
        },
    )
    .await;
    until_text(&mut client, id, &mut seen, "done:yes").await;
    assert_eq!(until_exit(&mut client, id, &mut seen).await.code, Some(0));
}

/// The 0.19.1 review's M2: a value of a sensitive text variable never
/// becomes an argument of a program, whether a key's action templates it
/// into Arguments or a workflow node maps it there. Refused before
/// anything starts (`terminal-sensitive-value`), never shown, although the
/// program is an allowed executable that is no shell.
#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::too_many_lines)] // Its fixture, then both ways in.
async fn a_sensitive_value_never_becomes_an_argument() {
    use deckpilot_core::variables::{
        ScopeKey, VariableDefinition, VariableKey, VariableScope, VariableType, VariableValue,
    };
    use deckpilot_core::{
        ActionParameters, MachineConfig, MachineResourceBinding, Os, ParameterValue, ResourceKey,
        ResourceKind, ResourceRef,
    };
    use deckpilot_modules::terminal;
    use deckpilot_storage::ConfigStore as _;
    use serde_json::json;

    const PIN: &str = "s3cr3t-pin";
    let dir = TempDir::new("deckpilot-terminal-sensitive");
    let mut profile = Profile::new("Work");
    let echo = || {
        ActionParameters::new().with(
            "program",
            ParameterValue::Resource(ResourceRef::Fixed {
                key: ResourceKey::new("echo").unwrap(),
            }),
        )
    };
    let templated = support::registry()
        .create_instance(
            "Echo the pin",
            terminal::run_id(),
            &echo().with(
                "arguments",
                ParameterValue::Template("start\n{{ shared.vault.pin }}".into()),
            ),
        )
        .unwrap();
    let templated_id = templated.id;
    profile.actions.push(templated);
    let plain = support::registry()
        .create_instance("Echo", terminal::run_id(), &echo())
        .unwrap();
    let plain_id = plain.id;
    profile.actions.push(plain);
    let workflow = support::graph_workflow(
        "Pin into arguments",
        support::graph(
            &json!([
                {"id": "start", "type": "trigger"},
                {"id": "run", "type": "action", "action": plain_id, "mappings": {
                    "arguments": {"type": "template", "template": "{{ shared.vault.pin }}"},
                }},
            ]),
            &json!([{"from": "start", "to": "run"}]),
        ),
    );
    let workflow_id = workflow.id;
    profile.workflows.push(workflow);
    // A sensitive answer (an earlier node's sensitive output), into
    // Arguments and into the title.
    let asked = |key: &str, template: &str| {
        support::graph_workflow(
            "Answer into the program",
            support::graph(
                &json!([
                    {"id": "start", "type": "trigger"},
                    {"id": "ask", "type": "question", "prompt": "PIN?",
                     "answer": {"type": "text", "sensitive": true}},
                    {"id": "run", "type": "action", "action": plain_id, "mappings": {
                        key: {"type": "template", "template": template},
                    }},
                ]),
                &json!([
                    {"from": "start", "to": "ask"},
                    {"from": "ask", "to": "run"},
                ]),
            ),
        )
    };
    // And in the action's own Arguments, no mapping.
    let own = support::registry()
        .create_instance(
            "Echo the answer",
            terminal::run_id(),
            &echo().with(
                "arguments",
                ParameterValue::Template("{{ steps.ask.output.answer }}".into()),
            ),
        )
        .unwrap();
    let own_id = own.id;
    profile.actions.push(own);
    let mut own_workflow = asked("title", "Echo");
    {
        let graph = own_workflow.graph.as_mut().unwrap();
        let mut json = serde_json::to_value(&*graph).unwrap();
        json["nodes"][2]["action"] = json!(own_id);
        json["nodes"][2]["mappings"] = json!({});
        *graph = serde_json::from_value(json).unwrap();
    }
    let answered = [
        asked("arguments", "{{ steps.ask.output.answer }}"),
        asked("title", "PIN {{ steps.ask.output.answer }}"),
        asked("command", "/bin/echo {{ steps.ask.output.answer }}"),
        own_workflow,
    ];
    let answered_ids: Vec<_> = answered.iter().map(|w| w.id).collect();
    profile.workflows.extend(answered);
    let settings = (
        terminal::module_id(),
        ActionParameters::new()
            .with(terminal::ALLOW_SESSIONS, ParameterValue::Boolean(true))
            .with(
                terminal::ALLOWED_EXECUTABLES,
                ParameterValue::Text("/bin/sh\n/bin/echo".into()),
            ),
    );
    let (paths, key) = support::data_dir(&dir, &profile, &[settings]);
    let store = support::open_store(&paths, &key);
    let mut machine = MachineConfig::new(Os::current());
    machine.set_binding(MachineResourceBinding {
        key: ResourceKey::new("echo").unwrap(),
        kind: ResourceKind::Other,
        value: "/bin/echo".into(),
    });
    store.save_machine_config(&machine).unwrap();
    let pin = VariableKey::new("vault.pin").unwrap();
    store
        .save_shared_variable(&VariableDefinition {
            sensitive: true,
            ..VariableDefinition::new(pin.clone(), VariableType::String, &[VariableScope::Global])
        })
        .unwrap();
    store
        .set_shared_variable_value(&pin, &ScopeKey::Global, &VariableValue::String(PIN.into()))
        .unwrap();
    drop(store);
    let mock = MockBackend::new();
    let agent = TestAgent::start_unlocked(&paths, &key, &mock, None).await;
    let mut client = agent.client().await;

    // A key's action with a template.
    let Response::ActionResult { result } = client
        .request(Request::RunAction {
            action: templated_id,
        })
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        result.code.as_deref(),
        Some(terminal::codes::SENSITIVE_VALUE),
        "{result:?}"
    );
    assert!(!format!("{result:?}").contains(PIN), "{result:?}");

    // A workflow node's mapping.
    let started = agent.start_workflow(workflow_id).await.unwrap();
    let record = agent.wait_finished(started.id).await;
    let run = record
        .nodes
        .iter()
        .find(|n| n.node.as_str() == "run")
        .unwrap_or_else(|| panic!("{record:#?}"));
    let error = run.error.as_ref().unwrap_or_else(|| panic!("{record:#?}"));
    assert_eq!(
        error.action_code.as_deref(),
        Some(terminal::codes::SENSITIVE_VALUE),
        "{record:#?}"
    );
    assert!(!format!("{record:?}").contains(PIN), "{record:#?}");

    // A sensitive answer mapped in, by a node of the workflow.
    for workflow in answered_ids {
        let started = agent.start_workflow(workflow).await.unwrap();
        assert_eq!(
            agent.wait_finished(started.id).await.summary.state,
            deckpilot_core::ExecutionState::Waiting
        );
        client
            .request(Request::AnswerInteraction {
                execution: started.id,
                node: deckpilot_core::graph::NodeId::new("ask").unwrap(),
                answer: deckpilot_core::graph::Answer::Text { value: PIN.into() },
            })
            .await
            .unwrap();
        let record = agent.wait_finished(started.id).await;
        let run = record
            .nodes
            .iter()
            .find(|n| n.node.as_str() == "run")
            .unwrap_or_else(|| panic!("{record:#?}"));
        let error = run.error.as_ref().unwrap_or_else(|| panic!("{record:#?}"));
        assert_eq!(
            error.action_code.as_deref(),
            Some(terminal::codes::SENSITIVE_VALUE),
            "{record:#?}"
        );
        assert!(!format!("{record:?}").contains(PIN), "{record:#?}");
    }

    let Response::TerminalSessions { sessions } =
        client.request(Request::ListTerminals).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(sessions, Vec::new(), "nothing started");
}

/// OD-3: `terminal.run`'s `command` from a project variable, through the
/// real agent with the released Projects plugin enabled (project variables
/// follow it). The owner's scenario is the fixture, never production data:
/// FRG's command is `bonprix start --frg`, PLG's `bonprix start --plg`.
/// `bonprix` is a script of the test's own on the agent's `PATH` that
/// prints its arguments and waits for a line; nothing else runs.
#[cfg(all(unix, feature = "plugins"))]
mod project_command {
    use std::path::{Path, PathBuf};

    use deckpilot_core::graph::{Answer, NodeId};
    use deckpilot_core::variables::VariableValue;
    use deckpilot_core::variables::project_variables::{
        ProjectVariableDefinition, ProjectVariableKey, ProjectVariableType,
    };
    use deckpilot_core::{
        ActionParameters, BindingTarget, ControlBinding, DeviceLayout, MachineConfig,
        MachineResourceBinding, ModuleSettings, Os, ParameterValue, Profile, Project, ProjectKey,
        ResourceKey, ResourceKind, ResourceRef, Trigger,
    };
    use deckpilot_device::{ControlId, ControlInput};
    use deckpilot_ipc::plugins::PluginState;
    use deckpilot_ipc::{AgentClient, ClientKind, Request, Response};
    use deckpilot_modules::terminal;
    use deckpilot_plugin_bundled::BundleClass;
    use deckpilot_storage::ConfigStore as _;
    use serde_json::json;

    use super::{Seen, attach, first_party, ok, support, until_exit, until_text};
    use first_party::{Agent, Env, PROJECTS};

    fn key(text: &str) -> ProjectVariableKey {
        ProjectVariableKey::new(text).unwrap()
    }

    fn argv(items: &[&str]) -> VariableValue {
        VariableValue::Argv(items.iter().map(|i| (*i).to_owned()).collect())
    }

    /// `bonprix` in a folder of its own: prints `argv:[a][b]…`, then waits
    /// for a line before it ends.
    fn bonprix(dir: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = bin.join("bonprix");
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf 'argv:'\nfor a in \"$@\"; do printf '[%s]' \"$a\"; done\n\
             printf '\\nend? '\nread answer\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script.canonicalize().unwrap()
    }

    fn template(text: &str) -> ParameterValue {
        ParameterValue::Template(text.into())
    }

    /// A whole-value reference: an `argv` value fills a one-per-line
    /// parameter item by item.
    fn reference(text: &str) -> ParameterValue {
        ParameterValue::Reference(deckpilot_core::variables::VariableRef::parse(text).unwrap())
    }

    /// The `bash` the agent finds on `PATH`, as the file it is.
    fn bash() -> PathBuf {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join("bash"))
            .find(|candidate| candidate.is_file())
            .expect("bash on PATH")
            .canonicalize()
            .unwrap()
    }

    fn text(text: &str) -> ParameterValue {
        ParameterValue::Text(text.into())
    }

    /// The owner's System program: `/usr/bin/bash` where it is (Linux),
    /// else the `bash` on `PATH` (macOS keeps it in `/bin`), by its path.
    fn system_bash() -> PathBuf {
        let usr = Path::new("/usr/bin/bash");
        if usr.is_file() {
            usr.to_path_buf()
        } else {
            bash()
        }
    }

    /// The owner's command line, as the two Arguments the editor saves.
    const SYSTEM_ARGUMENTS: &str = "-lc\nbonprix start fr --allow-local-cert";

    fn resource(key: &str) -> ParameterValue {
        ParameterValue::Resource(ResourceRef::Fixed {
            key: ResourceKey::new(key).unwrap(),
        })
    }

    /// The reported configuration: Program `bash`, Arguments `-lc` and
    /// `{{ projects.current.start_command }}`.
    const START_ARGUMENTS: &str = "-lc\n{{ projects.current.start_command }}";

    struct Fixture {
        env: Env,
        profile: Profile,
        script: PathBuf,
        _dir: support::TempDir,
        /// Key 0 of an MK.2 runs `command`.
        command: deckpilot_core::ActionInstanceId,
        shell: deckpilot_core::ActionInstanceId,
        secret: deckpilot_core::ActionInstanceId,
        line_break: deckpilot_core::ActionInstanceId,
        workflow: deckpilot_core::WorkflowId,
        /// `bash -lc {{ projects.current.start_command }}`, saved as a
        /// template (a variable).
        start: deckpilot_core::ActionInstanceId,
        /// The same saved as plain text, as the 0.19.0 editor did.
        start_as_text: deckpilot_core::ActionInstanceId,
        /// `bonprix` with `{{ projects.current.start_command }}` and
        /// `{{ projects.current.folder }}`, one argument each.
        whole: deckpilot_core::ActionInstanceId,
        /// `bonprix start --plain`, no variables.
        plain: deckpilot_core::ActionInstanceId,
        /// `{{ projects.current.unknown_command }}`: not defined.
        missing: deckpilot_core::ActionInstanceId,
        /// An unclosed `{{`.
        unclosed: deckpilot_core::ActionInstanceId,
        /// `{{ project.current.start_command }}`: no such root.
        misspelt: deckpilot_core::ActionInstanceId,
        /// `{{ projects.current.token }}` (a secret reference) as an
        /// argument.
        secret_argument: deckpilot_core::ActionInstanceId,
        /// Asks, then runs `start`.
        start_workflow: deckpilot_core::WorkflowId,
        /// `bash -lc {{ projects.current.blank_command }}
        /// {{ projects.current.start_command }}`: the first is empty.
        shifted: deckpilot_core::ActionInstanceId,
        /// Key 1: System program [`system_bash`] with `-lc` and
        /// `bonprix start fr --allow-local-cert`, no resource at all.
        system: deckpilot_core::ActionInstanceId,
        /// System program [`system_bash`] with `-lc` and
        /// `{{ projects.current.start_command }}`.
        system_start: deckpilot_core::ActionInstanceId,
        /// Runs `system_start`; started in one project, it keeps it.
        system_workflow: deckpilot_core::WorkflowId,
        /// `system_start` with `completion: wait`, alone in a workflow:
        /// `start → run → ok`, `run.error → failed`.
        system_wait_workflow: deckpilot_core::WorkflowId,
        /// System program bash with `-lc` and an undefined variable.
        system_missing: deckpilot_core::ActionInstanceId,
        /// The owner's command in the Working folder
        /// `{{ projects.current.workdir }}`.
        system_folder: deckpilot_core::ActionInstanceId,
        /// What `{{ projects.current.workdir }}` is: a folder with a space.
        workdir: PathBuf,
    }

    impl Fixture {
        fn project(&self, code: &str) -> deckpilot_core::ProjectId {
            self.profile
                .projects
                .iter()
                .find(|p| p.key.as_str() == code)
                .unwrap()
                .id
        }

        /// The `terminal` module's settings: keys allowed or not, and the
        /// allowed executables.
        fn settings(&self, keys: bool, allowed: &[&Path]) {
            self.settings_with_shells(keys, allowed, &[]);
        }

        /// With the shells that may receive values of variables.
        fn settings_with_shells(&self, keys: bool, allowed: &[&Path], shells: &[&Path]) {
            let store = support::open_store(&self.env.paths, &self.env.key);
            let lines = |paths: &[&Path]| {
                paths
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let mut config = ActionParameters::new()
                .with(terminal::ALLOW_SESSIONS, ParameterValue::Boolean(keys))
                .with(
                    terminal::ALLOWED_EXECUTABLES,
                    ParameterValue::Text(lines(allowed)),
                );
            if !shells.is_empty() {
                config = config.with(
                    terminal::VARIABLE_SHELLS,
                    ParameterValue::Text(lines(shells)),
                );
            }
            store
                .set_module_state(
                    &terminal::module_id(),
                    &ModuleSettings {
                        enabled: true,
                        config,
                    },
                )
                .unwrap();
        }
    }

    /// The login shell the tests start (`bash -lc …`) reads the system's
    /// profile, which may put its own folders before the test's: a real
    /// `bonprix` there would run instead of the mock. Refuse to go on.
    fn no_real_bonprix() {
        let mut folders: Vec<PathBuf> = std::fs::read_to_string("/etc/paths")
            .unwrap_or_default()
            .lines()
            .map(PathBuf::from)
            .collect();
        for folder in [
            "/usr/local/bin",
            "/usr/local/sbin",
            "/opt/homebrew/bin",
            "/usr/bin",
            "/bin",
            "/usr/sbin",
            "/sbin",
        ] {
            folders.push(PathBuf::from(folder));
        }
        if let Ok(entries) = std::fs::read_dir("/etc/paths.d") {
            for entry in entries.flatten() {
                folders.extend(
                    std::fs::read_to_string(entry.path())
                        .unwrap_or_default()
                        .lines()
                        .map(PathBuf::from),
                );
            }
        }
        if let Some(found) = folders
            .iter()
            .map(|folder| folder.join("bonprix"))
            .find(|path| path.exists())
        {
            panic!(
                "{} is on this computer's login PATH; these tests start `bash -lc bonprix …` \
                 and would run it instead of their mock",
                found.display()
            );
        }
    }

    #[allow(clippy::too_many_lines)] // The scenario's actions, one each.
    fn fixture(name: &str) -> Fixture {
        no_real_bonprix();
        let dir = support::TempDir::new(&format!("{name}-bin"));
        let script = bonprix(dir.path());
        // The login shell's own profile files are the test's (none), never
        // the user's, which could change PATH or run anything.
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let workdir = dir.path().join("my work");
        std::fs::create_dir_all(&workdir).unwrap();
        let workdir = workdir.canonicalize().unwrap();
        let mut profile = Profile::new("Work");
        for (code, command, start) in [
            (
                "PLG",
                Some(["bonprix", "start", "--plg"]),
                Some("bonprix start --plg"),
            ),
            (
                "FRG",
                Some(["bonprix", "start", "--frg"]),
                Some("bonprix start --frg"),
            ),
            ("Shared", None, None),
        ] {
            let mut project = Project::new(ProjectKey::new(code).unwrap(), code);
            if let Some(command) = command {
                project.variables.insert(key("command"), argv(&command));
            }
            if let Some(start) = start {
                project
                    .variables
                    .insert(key("start_command"), VariableValue::String(start.into()));
            }
            profile.projects.push(project);
        }
        let bash_run = |profile: &mut Profile, arguments: ParameterValue| {
            first_party::instance(
                profile,
                "terminal",
                "run",
                &[("program", resource("bash")), ("arguments", arguments)],
            )
        };
        let bonprix_run = |profile: &mut Profile, arguments: ParameterValue| {
            first_party::instance(
                profile,
                "terminal",
                "run",
                &[("program", resource("bonprix")), ("arguments", arguments)],
            )
        };
        let start = bash_run(&mut profile, template(START_ARGUMENTS));
        let start_as_text = bash_run(&mut profile, text(START_ARGUMENTS));
        let whole = bonprix_run(
            &mut profile,
            // The spaces written around a reference alone on its line are
            // not part of the argument (0.19.1).
            template("  {{ projects.current.start_command }} \n{{ projects.current.folder }}"),
        );
        let plain = bonprix_run(&mut profile, text("start\n--plain"));
        let shifted = bash_run(
            &mut profile,
            template(
                "-lc\n{{ projects.current.blank_command }}\n{{ projects.current.start_command }}",
            ),
        );
        let missing = bonprix_run(
            &mut profile,
            template("start\n{{ projects.current.unknown_command }}"),
        );
        let unclosed = bonprix_run(
            &mut profile,
            template("start\n{{ projects.current.start_command"),
        );
        let misspelt = bonprix_run(
            &mut profile,
            template("start\n{{ project.current.start_command }}"),
        );
        let secret_argument = bonprix_run(
            &mut profile,
            template("start\n{{ projects.current.token }}"),
        );
        let command = first_party::instance(
            &mut profile,
            "terminal",
            "run",
            &[("command", reference("projects.current.command"))],
        );
        let shell = first_party::instance(
            &mut profile,
            "terminal",
            "run",
            &[("command", reference("projects.current.shell"))],
        );
        let secret = first_party::instance(
            &mut profile,
            "terminal",
            "run",
            &[("command", reference("projects.current.token"))],
        );
        let line_break = first_party::instance(
            &mut profile,
            "terminal",
            "run",
            &[
                (
                    "program",
                    ParameterValue::Resource(ResourceRef::Fixed {
                        key: ResourceKey::new("bonprix").unwrap(),
                    }),
                ),
                ("arguments", template("start\n{{ shared.team.notes }}")),
            ],
        );
        let workflow = support::graph_workflow(
            "Ask, then run",
            support::graph(
                &json!([
                    {"id": "start", "type": "trigger"},
                    {"id": "first", "type": "question", "label": "Go?", "prompt": "Go on?",
                     "answer": {"type": "yesNo"}},
                    {"id": "run", "type": "action", "action": command},
                ]),
                &json!([
                    {"from": "start", "to": "first"},
                    {"from": "first", "port": "true", "to": "run"},
                ]),
            ),
        );
        let workflow_id = workflow.id;
        profile.workflows.push(workflow);
        let start_workflow = support::graph_workflow(
            "Ask, then start",
            support::graph(
                &json!([
                    {"id": "start", "type": "trigger"},
                    {"id": "first", "type": "question", "label": "Go?", "prompt": "Go on?",
                     "answer": {"type": "yesNo"}},
                    {"id": "run", "type": "action", "action": start},
                ]),
                &json!([
                    {"from": "start", "to": "first"},
                    {"from": "first", "port": "true", "to": "run"},
                ]),
            ),
        );
        let start_workflow_id = start_workflow.id;
        profile.workflows.push(start_workflow);
        // System program: a path written in the action, no resource.
        let system_program = || text(&system_bash().to_string_lossy());
        let system = first_party::instance(
            &mut profile,
            "terminal",
            "run",
            &[
                ("program", system_program()),
                ("arguments", text(SYSTEM_ARGUMENTS)),
            ],
        );
        let system_start = first_party::instance(
            &mut profile,
            "terminal",
            "run",
            &[
                ("program", system_program()),
                ("arguments", template(START_ARGUMENTS)),
            ],
        );
        let system_workflow = support::graph_workflow(
            "Start in a system shell",
            support::graph(
                &json!([
                    {"id": "start", "type": "trigger"},
                    {"id": "first", "type": "question", "label": "Go?", "prompt": "Go on?",
                     "answer": {"type": "yesNo"}},
                    {"id": "run", "type": "action", "action": system_start},
                ]),
                &json!([
                    {"from": "start", "to": "first"},
                    {"from": "first", "port": "true", "to": "run"},
                ]),
            ),
        );
        let system_workflow_id = system_workflow.id;
        let system_missing = first_party::instance(
            &mut profile,
            "terminal",
            "run",
            &[
                ("program", system_program()),
                (
                    "arguments",
                    template("-lc\n{{ projects.current.unknown_command }}"),
                ),
            ],
        );
        let system_folder = first_party::instance(
            &mut profile,
            "terminal",
            "run",
            &[
                ("program", system_program()),
                ("arguments", text(SYSTEM_ARGUMENTS)),
                (
                    "workingDirectory",
                    template("{{ projects.current.workdir }}"),
                ),
            ],
        );
        profile.workflows.push(system_workflow);
        let system_start_wait = first_party::instance(
            &mut profile,
            "terminal",
            "run",
            &[
                ("program", system_program()),
                ("arguments", template(START_ARGUMENTS)),
                (
                    terminal::COMPLETION,
                    ParameterValue::Choice(terminal::COMPLETION_WAIT.into()),
                ),
            ],
        );
        let system_wait_workflow = support::graph_workflow(
            "Start and wait",
            support::graph(
                &json!([
                    {"id": "start", "type": "trigger"},
                    {"id": "run", "type": "action", "action": system_start_wait},
                    {"id": "ok", "type": "stop"},
                    {"id": "failed", "type": "stop"},
                ]),
                &json!([
                    {"from": "start", "to": "run"},
                    {"from": "run", "to": "ok"},
                    {"from": "run", "port": "error", "to": "failed"},
                ]),
            ),
        );
        let system_wait_workflow_id = system_wait_workflow.id;
        profile.workflows.push(system_wait_workflow);
        let mut layout = DeviceLayout::new("Main", deckpilot_device::models::stream_deck_mk2().id);
        layout.pages[0].bindings.push(ControlBinding::new(
            ControlId::Key { index: 0 },
            Trigger::Press,
            BindingTarget::action(command),
        ));
        layout.pages[0].bindings.push(ControlBinding::new(
            ControlId::Key { index: 1 },
            Trigger::Press,
            BindingTarget::action(system),
        ));
        profile.layouts.push(layout);

        let mut env = Env::new(name, PROJECTS, BundleClass::Default, None, None);
        env.extra_args = vec!["--mock-devices", "mk2"];
        let path = std::env::var("PATH").unwrap_or_default();
        env.extra_env.push((
            "PATH".into(),
            format!("{}:{path}", script.parent().unwrap().display()).into(),
        ));
        env.extra_env.push(("HOME".into(), home.clone().into()));
        let store = support::open_store(&env.paths, &env.key);
        let mut command_definition =
            ProjectVariableDefinition::new(key("command"), ProjectVariableType::Argv);
        command_definition.default = Some(argv(&["bonprix", "status"]));
        let mut shell_definition =
            ProjectVariableDefinition::new(key("shell"), ProjectVariableType::Argv);
        shell_definition.default = Some(argv(&["/bin/sh", "-c", "echo injected"]));
        // The start command as text: PLG and FRG their own, Shared the
        // default.
        let mut start_definition =
            ProjectVariableDefinition::new(key("start_command"), ProjectVariableType::String);
        start_definition.default = Some(VariableValue::String("bonprix status".into()));
        let mut folder_definition =
            ProjectVariableDefinition::new(key("folder"), ProjectVariableType::String);
        folder_definition.default = Some(VariableValue::String("/srv/my projects/shop".into()));
        let mut workdir_definition =
            ProjectVariableDefinition::new(key("workdir"), ProjectVariableType::String);
        workdir_definition.default = Some(VariableValue::String(
            workdir.to_string_lossy().into_owned(),
        ));
        let mut blank_definition =
            ProjectVariableDefinition::new(key("blank_command"), ProjectVariableType::String);
        blank_definition.default = Some(VariableValue::String(String::new()));
        store
            .save_project_variable_definitions(vec![
                ProjectVariableDefinition::environment(),
                command_definition,
                shell_definition,
                ProjectVariableDefinition::new(key("token"), ProjectVariableType::SecretRef),
                start_definition,
                folder_definition,
                workdir_definition,
                blank_definition,
            ])
            .unwrap();
        profile.default_project = Some(profile.projects[1].id);
        store.save_profile(&profile).unwrap();
        store.set_active_profile(Some(profile.id)).unwrap();
        store
            .set_active_project(profile.id, Some(profile.projects[1].id))
            .unwrap();
        let mut machine = MachineConfig::new(Os::current());
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new("bonprix").unwrap(),
            kind: ResourceKind::Other,
            value: script.to_string_lossy().into_owned(),
        });
        // As the user bound it: a name on PATH.
        machine.set_binding(MachineResourceBinding {
            key: ResourceKey::new("bash").unwrap(),
            kind: ResourceKind::Other,
            value: "bash".into(),
        });
        store.save_machine_config(&machine).unwrap();
        // A shared variable whose text may hold a line break.
        let notes = deckpilot_core::variables::VariableKey::new("team.notes").unwrap();
        store
            .save_shared_variable(&deckpilot_core::variables::VariableDefinition::new(
                notes.clone(),
                deckpilot_core::variables::VariableType::String,
                &[deckpilot_core::variables::VariableScope::Global],
            ))
            .unwrap();
        store
            .set_shared_variable_value(
                &notes,
                &deckpilot_core::variables::ScopeKey::Global,
                &VariableValue::String("x\n--evil".into()),
            )
            .unwrap();
        drop(store);
        Fixture {
            env,
            profile,
            script,
            _dir: dir,
            command,
            shell,
            secret,
            line_break,
            workflow: workflow_id,
            start,
            start_as_text,
            whole,
            plain,
            missing,
            unclosed,
            misspelt,
            secret_argument,
            start_workflow: start_workflow_id,
            shifted,
            system,
            system_start,
            system_workflow: system_workflow_id,
            system_wait_workflow: system_wait_workflow_id,
            system_missing,
            system_folder,
            workdir,
        }
    }

    async fn started(f: &Fixture) -> Agent {
        let agent = f.env.start().await;
        agent.enable_plugin(PROJECTS.id).await;
        agent.wait_state(PluginState::Enabled).await;
        agent
    }

    async fn app(f: &Fixture) -> AgentClient {
        AgentClient::connect(&f.env.paths, ClientKind::Desktop)
            .await
            .unwrap()
    }

    async fn run(
        agent: &Agent,
        action: deckpilot_core::ActionInstanceId,
    ) -> deckpilot_core::ActionResult {
        match agent.ok(Request::RunAction { action }).await {
            Response::ActionResult { result } => result,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// What the session `id` printed of its arguments; then it is ended.
    async fn printed(app: &mut AgentClient, id: u64, expected: &str) {
        attach(app, id).await;
        let mut seen = Seen::default();
        until_text(app, id, &mut seen, expected).await;
        until_text(app, id, &mut seen, "end?").await;
        ok(
            app,
            Request::TerminalInput {
                session: id,
                data: "\r".into(),
            },
        )
        .await;
    }

    fn session(result: &deckpilot_core::ActionResult) -> u64 {
        assert!(result.is_success(), "{result:?}");
        result.data["session"].parse().unwrap()
    }

    fn audit(f: &Fixture) -> String {
        std::fs::read_to_string(f.env.paths.log_dir.join("terminal-audit.jsonl"))
            .unwrap_or_default()
    }

    /// The owner's example end to end: FRG's `{{ projects.current.command }}`
    /// runs `bonprix start --frg` as a program with two arguments, from a
    /// key press and from the app; the switch to PLG changes the next run;
    /// a workflow keeps the project it started in while it waits for an
    /// answer. The audit names the program only.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_project_s_command_runs_as_its_program_and_arguments() {
        let f = fixture("terminal-project-command");
        f.settings(true, &[&f.script]);
        let agent = started(&f).await;
        let mut app = app(&f).await;

        // A key press.
        let deadline = std::time::Instant::now() + first_party::SETTLE;
        let device = loop {
            assert!(
                std::time::Instant::now() < deadline,
                "no device\n{}",
                agent.log()
            );
            let Response::Status { status } = agent.ok(Request::GetStatus).await else {
                panic!("status")
            };
            if let Some(device) = status.devices.iter().find(|d| d.page.is_some()) {
                break device.id.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        for input in [ControlInput::Press, ControlInput::Release] {
            agent
                .ok(Request::SimulateInput {
                    device: device.clone(),
                    control: ControlId::Key { index: 0 },
                    input,
                })
                .await;
        }
        let pressed = loop {
            assert!(
                std::time::Instant::now() < deadline,
                "the key started no session; the action answers {:?}\n{}",
                run(&agent, f.command).await,
                agent.log()
            );
            let Response::TerminalSessions { sessions } =
                app.request(Request::ListTerminals).await.unwrap()
            else {
                panic!()
            };
            if let Some(session) = sessions.first() {
                break session.id;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        printed(&mut app, pressed, "argv:[start][--frg]").await;

        // From the app, after a switch to PLG: PLG's command.
        agent
            .ok(Request::SelectProject {
                project: f.project("PLG"),
            })
            .await;
        let id = session(&run(&agent, f.command).await);
        printed(&mut app, id, "argv:[start][--plg]").await;

        // A workflow started in FRG keeps FRG's command while it waits,
        // whatever is active when it goes on.
        agent
            .ok(Request::SelectProject {
                project: f.project("FRG"),
            })
            .await;
        let execution = match agent
            .ok(Request::StartWorkflow {
                workflow: f.workflow,
            })
            .await
        {
            Response::ExecutionStarted { execution } => execution.id,
            other => panic!("unexpected {other:?}"),
        };
        let waiting = agent.finished(execution).await;
        assert_eq!(
            waiting.summary.state,
            deckpilot_core::ExecutionState::Waiting,
            "{waiting:#?}"
        );
        agent
            .ok(Request::SelectProject {
                project: f.project("PLG"),
            })
            .await;
        app.request(Request::AnswerInteraction {
            execution,
            node: NodeId::new("first").unwrap(),
            answer: Answer::YesNo { value: true },
        })
        .await
        .unwrap();
        let record = agent.finished(execution).await;
        let node = first_party::node(&record, "run");
        let id: u64 = node.output["session"]
            .parse()
            .unwrap_or_else(|_| panic!("{record:#?}"));
        printed(&mut app, id, "argv:[start][--frg]").await;

        // The audit names the program, never an argument.
        let audit = audit(&f);
        assert!(audit.contains("bonprix"), "{audit}");
        assert!(!audit.contains("\"args\""), "{audit}");
        for argument in ["\"start\"", "--frg", "--plg"] {
            assert!(!audit.contains(argument), "{argument} in {audit}");
        }
        agent.stop().await;
    }

    /// Criterion 11: interpolation cannot bypass the terminal's
    /// permissions. A project's command runs only while keys may start
    /// sessions and only when the file it names is allowed; a variable
    /// that names a shell is refused before anything starts
    /// (`terminal-shell-interpolation`), and so is a secret, and a value
    /// with a line break into a one-per-line parameter. Nothing runs.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interpolation_cannot_bypass_terminal_permissions() {
        let f = fixture("terminal-project-command-refused");
        // Keys may not start sessions.
        f.settings(false, &[&f.script]);
        let agent = started(&f).await;
        let result = run(&agent, f.command).await;
        assert_eq!(
            result.code.as_deref(),
            Some(terminal::codes::SESSIONS_DISABLED),
            "{result:?}"
        );
        agent.stop().await;

        // Allowed, but bonprix is not on the allow-list.
        f.settings(true, &[Path::new("/bin/sh")]);
        let agent = started(&f).await;
        let result = run(&agent, f.command).await;
        assert!(!result.is_success(), "{result:?}");
        assert!(
            result.message.contains("not an allowed executable"),
            "{result:?}"
        );
        // A shell named by a variable, even an allowed one.
        let result = run(&agent, f.shell).await;
        assert_eq!(
            result.code.as_deref(),
            Some(terminal::codes::SHELL_INTERPOLATION),
            "{result:?}"
        );
        // A secret never fills a command.
        let result = run(&agent, f.secret).await;
        assert!(!result.is_success(), "{result:?}");
        assert!(result.message.contains("token"), "{result:?}");
        // A shared variable's text with a line break never becomes two
        // arguments (OD-6); the message names it, never the value.
        let result = run(&agent, f.line_break).await;
        assert_eq!(result.code.as_deref(), Some("reference-type"), "{result:?}");
        assert!(
            result
                .message
                .contains("{{ shared.team.notes }} has a line break"),
            "{result:?}"
        );
        assert!(!result.message.contains("--evil"), "{result:?}");

        let mut app = app(&f).await;
        let Response::TerminalSessions { sessions } =
            app.request(Request::ListTerminals).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(sessions, Vec::new(), "nothing started");
        assert!(!audit(&f).contains("\"started\""), "{}", audit(&f));
        agent.stop().await;
    }

    /// The arguments of the session `id`, as the agent started it.
    async fn arguments(app: &mut AgentClient, id: u64) -> Vec<String> {
        let Response::TerminalSessions { sessions } =
            app.request(Request::ListTerminals).await.unwrap()
        else {
            panic!()
        };
        sessions
            .into_iter()
            .find(|s| s.id == id)
            .unwrap_or_else(|| panic!("no session {id}"))
            .args
    }

    async fn sessions(app: &mut AgentClient) -> Vec<deckpilot_ipc::terminal::TerminalSession> {
        let Response::TerminalSessions { sessions } =
            app.request(Request::ListTerminals).await.unwrap()
        else {
            panic!()
        };
        sessions
    }

    /// The 0.19.0 regression: `bash -lc {{ projects.current.start_command }}`
    /// saved as plain text ran `/usr/bin/bash -lc '{{ projects…'` and failed
    /// with `{{: command not found`. Text written as it is that holds a
    /// reference is refused before anything starts, and says how to fix it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reference_saved_as_plain_text_is_refused_before_anything_starts() {
        let f = fixture("terminal-literal-reference");
        let bash = bash();
        f.settings(true, &[&f.script, &bash]);
        let agent = started(&f).await;
        let result = run(&agent, f.start_as_text).await;
        assert_eq!(
            result.code.as_deref(),
            Some("terminal-literal-reference"),
            "{result:?}"
        );
        assert!(
            result
                .message
                .contains("{{ projects.current.start_command }}")
                && result.message.contains("Use as variables"),
            "{result:?}"
        );
        let mut app = app(&f).await;
        assert_eq!(sessions(&mut app).await, Vec::new(), "nothing started");
        assert!(!audit(&f).contains("\"started\""), "{}", audit(&f));
        agent.stop().await;
    }

    /// The reported configuration, saved as a variable: refused without the
    /// shell opt-in (the message names the setting); with it, each project
    /// runs its own start command as exactly one argument of bash, Shared
    /// its default; a switch changes the next run, and a running workflow
    /// keeps the project it started in.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::too_many_lines)] // One scenario, step by step.
    async fn a_project_s_start_command_runs_in_an_opted_in_shell() {
        let f = fixture("terminal-start-command");
        let bash = bash();
        f.settings(true, &[&f.script, &bash]);
        let agent = started(&f).await;
        agent
            .ok(Request::SelectProject {
                project: f.project("PLG"),
            })
            .await;
        let refused = run(&agent, f.start).await;
        assert_eq!(
            refused.code.as_deref(),
            Some(terminal::codes::SHELL_INTERPOLATION),
            "{refused:?}"
        );
        // Named as Settings shows it, never by its internal key.
        assert!(
            refused
                .message
                .contains("Shells that may receive values from variables"),
            "{refused:?}"
        );
        assert!(
            !refused.message.contains(terminal::VARIABLE_SHELLS),
            "{refused:?}"
        );
        let mut client = app(&f).await;
        assert_eq!(sessions(&mut client).await, Vec::new(), "nothing started");
        agent.stop().await;

        // Listed as a shell that may receive values of variables, but not
        // as an allowed executable: still refused.
        f.settings_with_shells(true, &[&f.script], &[&bash]);
        let agent = started(&f).await;
        let refused = run(&agent, f.start).await;
        assert_eq!(
            refused.code.as_deref(),
            Some(terminal::codes::SHELL_INTERPOLATION),
            "{refused:?}"
        );
        let mut client = app(&f).await;
        assert_eq!(sessions(&mut client).await, Vec::new(), "nothing started");
        agent.stop().await;

        f.settings_with_shells(true, &[&f.script, &bash], &[&bash]);
        let agent = started(&f).await;
        let mut client = app(&f).await;
        // PLG (active since the first start).
        let id = session(&run(&agent, f.start).await);
        assert_eq!(
            arguments(&mut client, id).await,
            ["-lc", "bonprix start --plg"]
        );
        printed(&mut client, id, "argv:[start][--plg]").await;
        // FRG after a switch.
        agent
            .ok(Request::SelectProject {
                project: f.project("FRG"),
            })
            .await;
        let id = session(&run(&agent, f.start).await);
        assert_eq!(
            arguments(&mut client, id).await,
            ["-lc", "bonprix start --frg"]
        );
        printed(&mut client, id, "argv:[start][--frg]").await;
        // Shared inherits the default.
        agent
            .ok(Request::SelectProject {
                project: f.project("Shared"),
            })
            .await;
        let id = session(&run(&agent, f.start).await);
        assert_eq!(arguments(&mut client, id).await, ["-lc", "bonprix status"]);
        printed(&mut client, id, "argv:[status]").await;

        // A workflow started in FRG keeps FRG while it waits.
        agent
            .ok(Request::SelectProject {
                project: f.project("FRG"),
            })
            .await;
        let execution = match agent
            .ok(Request::StartWorkflow {
                workflow: f.start_workflow,
            })
            .await
        {
            Response::ExecutionStarted { execution } => execution.id,
            other => panic!("unexpected {other:?}"),
        };
        let waiting = agent.finished(execution).await;
        assert_eq!(
            waiting.summary.state,
            deckpilot_core::ExecutionState::Waiting,
            "{waiting:#?}"
        );
        agent
            .ok(Request::SelectProject {
                project: f.project("PLG"),
            })
            .await;
        client
            .request(Request::AnswerInteraction {
                execution,
                node: NodeId::new("first").unwrap(),
                answer: Answer::YesNo { value: true },
            })
            .await
            .unwrap();
        let record = agent.finished(execution).await;
        let node = first_party::node(&record, "run");
        let id: u64 = node.output["session"]
            .parse()
            .unwrap_or_else(|_| panic!("{record:#?}"));
        assert_eq!(
            arguments(&mut client, id).await,
            ["-lc", "bonprix start --frg"]
        );
        printed(&mut client, id, "argv:[start][--frg]").await;

        // M1: an empty value would vanish and the start command would
        // take `-lc`'s command slot: refused before anything starts,
        // naming the variable.
        let before = sessions(&mut client).await.len();
        let result = run(&agent, f.shifted).await;
        assert_eq!(
            result.code.as_deref(),
            Some(terminal::codes::EMPTY_VALUE),
            "{result:?}"
        );
        assert!(
            result
                .message
                .contains("{{ projects.current.blank_command }}"),
            "{result:?}"
        );
        assert_eq!(sessions(&mut client).await.len(), before, "nothing started");

        // The stored plain text stays refused, opt-in or not.
        let result = run(&agent, f.start_as_text).await;
        assert_eq!(
            result.code.as_deref(),
            Some(terminal::codes::LITERAL_REFERENCE),
            "{result:?}"
        );
        // The audit names the program, never an argument.
        let audit = audit(&f);
        assert!(
            !audit.contains("--plg") && !audit.contains("--frg"),
            "{audit}"
        );
        agent.stop().await;
    }

    /// Values of variables into a program that is no shell: one value, one
    /// argument, spaces and a path with spaces included; actions without
    /// variables run as before; a missing variable, an unclosed `{{`, a
    /// misspelt root and a secret fail before anything starts, each with a
    /// message that says what to do and never a value.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn variables_fill_arguments_whole_and_failures_start_nothing() {
        let f = fixture("terminal-whole-arguments");
        f.settings(true, &[&f.script]);
        let agent = started(&f).await;
        let mut app = app(&f).await;
        agent
            .ok(Request::SelectProject {
                project: f.project("PLG"),
            })
            .await;
        let id = session(&run(&agent, f.whole).await);
        assert_eq!(
            arguments(&mut app, id).await,
            ["bonprix start --plg", "/srv/my projects/shop"]
        );
        printed(
            &mut app,
            id,
            "argv:[bonprix start --plg][/srv/my projects/shop]",
        )
        .await;
        let id = session(&run(&agent, f.plain).await);
        printed(&mut app, id, "argv:[start][--plain]").await;
        let started_so_far = sessions(&mut app).await.len();

        let result = run(&agent, f.missing).await;
        assert_eq!(
            result.code.as_deref(),
            Some("reference-missing"),
            "{result:?}"
        );
        assert!(
            result
                .message
                .contains("{{ projects.current.unknown_command }} has no value"),
            "{result:?}"
        );
        assert!(
            result.message.contains("Projects › Variables"),
            "{result:?}"
        );
        let result = run(&agent, f.unclosed).await;
        assert!(!result.is_success(), "{result:?}");
        assert!(result.message.contains("not closed"), "{result:?}");
        let result = run(&agent, f.misspelt).await;
        assert!(!result.is_success(), "{result:?}");
        assert!(
            result
                .message
                .contains("`project.current.start_command` is not a reference"),
            "{result:?}"
        );
        // A secret reference never becomes an argument.
        let result = run(&agent, f.secret_argument).await;
        assert!(!result.is_success(), "{result:?}");
        assert!(result.message.contains("token"), "{result:?}");
        // Without the opt-in, a shell named by a variable stays refused, and
        // the start command never reaches bash.
        let result = run(&agent, f.start).await;
        assert!(!result.is_success(), "{result:?}");
        assert_eq!(
            sessions(&mut app).await.len(),
            started_so_far,
            "nothing more started"
        );
        agent.stop().await;
    }

    /// Presses and releases key `index` of the mock MK.2, as the user's
    /// Stream Deck does, once the agent shows its page.
    async fn press(agent: &Agent, index: u16) {
        let deadline = std::time::Instant::now() + first_party::SETTLE;
        let device = loop {
            assert!(
                std::time::Instant::now() < deadline,
                "no device\n{}",
                agent.log()
            );
            let Response::Status { status } = agent.ok(Request::GetStatus).await else {
                panic!("status")
            };
            if let Some(device) = status.devices.iter().find(|d| d.page.is_some()) {
                break device.id.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        for input in [ControlInput::Press, ControlInput::Release] {
            agent
                .ok(Request::SimulateInput {
                    device: device.clone(),
                    control: ControlId::Key { index },
                    input,
                })
                .await;
        }
    }

    /// The session a key press started, once it is listed.
    async fn pressed_session(
        agent: &Agent,
        app: &mut AgentClient,
        f: &Fixture,
    ) -> deckpilot_ipc::terminal::TerminalSession {
        let deadline = std::time::Instant::now() + first_party::SETTLE;
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "the key started no session; the action answers {:?}\n{}",
                run(agent, f.system).await,
                agent.log()
            );
            if let Some(session) = sessions(app).await.into_iter().next() {
                return session;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    /// Acceptance (Run in terminal, three Program modes): the owner's
    /// `/usr/bin/bash -lc 'bonprix start fr --allow-local-cert'`, set up as
    /// Program mode *System program* `/usr/bin/bash` (no Projects resource)
    /// with the Arguments `-lc` and `bonprix start fr --allow-local-cert`,
    /// runs from a Stream Deck key press as exactly
    /// `[/usr/bin/bash, -lc, "bonprix start fr --allow-local-cert"]`: the
    /// command line stays one argument, bash runs the mock `bonprix`, whose
    /// output shows in the session and which reads what the user types.
    /// Before bash is an allowed executable the same press starts nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_system_program_runs_bash_with_the_command_as_one_argument_from_a_key() {
        let f = fixture("terminal-system-program");
        let bash = system_bash();
        // Not allowed yet: refused, nothing starts.
        f.settings(true, &[&f.script]);
        let agent = started(&f).await;
        let refused = run(&agent, f.system).await;
        assert!(!refused.is_success(), "{refused:?}");
        assert!(
            refused.message.contains("not an allowed executable"),
            "{refused:?}"
        );
        let mut client = app(&f).await;
        assert_eq!(sessions(&mut client).await, Vec::new(), "nothing started");
        agent.stop().await;

        f.settings(true, &[&f.script, &bash]);
        let agent = started(&f).await;
        let mut client = app(&f).await;
        press(&agent, 1).await;
        let pressed = pressed_session(&agent, &mut client, &f).await;
        // Exactly the owner's invocation: argv[0] the program as chosen,
        // the command line one argument.
        assert_eq!(pressed.program, bash.to_string_lossy());
        assert_eq!(pressed.args, ["-lc", "bonprix start fr --allow-local-cert"]);
        assert_eq!(
            pressed.origin,
            deckpilot_ipc::terminal::TerminalOrigin::Action
        );
        // Its output shows, and it takes the user's input.
        let id = pressed.id;
        attach(&mut client, id).await;
        let mut seen = Seen::default();
        until_text(
            &mut client,
            id,
            &mut seen,
            "argv:[start][fr][--allow-local-cert]",
        )
        .await;
        until_text(&mut client, id, &mut seen, "end?").await;
        ok(
            &mut client,
            Request::TerminalInput {
                session: id,
                data: "TAK\r".into(),
            },
        )
        .await;
        let exit = until_exit(&mut client, id, &mut seen).await;
        assert_eq!(exit.code, Some(0), "{exit:?}");
        // The same in the Working folder a project variable names.
        let id = session(&run(&agent, f.system_folder).await);
        let started = sessions(&mut client)
            .await
            .into_iter()
            .find(|s| s.id == id)
            .unwrap();
        assert_eq!(started.cwd, f.workdir.to_string_lossy());
        assert_eq!(started.args, ["-lc", "bonprix start fr --allow-local-cert"]);
        printed(&mut client, id, "argv:[start][fr][--allow-local-cert]").await;
        // A variable without a value fails before anything starts.
        let before = sessions(&mut client).await.len();
        let result = run(&agent, f.system_missing).await;
        assert_eq!(
            result.code.as_deref(),
            Some("reference-missing"),
            "{result:?}"
        );
        assert_eq!(sessions(&mut client).await.len(), before, "nothing started");
        // The audit names the program, never the command line.
        let audit = audit(&f);
        assert!(audit.contains("bash"), "{audit}");
        assert!(!audit.contains("allow-local-cert"), "{audit}");
        agent.stop().await;
    }

    /// The variable case in System program mode: bash with `-lc` and
    /// `{{ projects.current.start_command }}` is refused without the
    /// explicit shell opt-in, and with it runs each project's own start
    /// command as one argument (PLG, FRG, Shared's default); a workflow
    /// started in FRG keeps FRG while it waits.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_system_program_shell_takes_project_variables_only_when_opted_in() {
        let f = fixture("terminal-system-start");
        let bash = system_bash();
        f.settings(true, &[&f.script, &bash]);
        let agent = started(&f).await;
        let refused = run(&agent, f.system_start).await;
        assert_eq!(
            refused.code.as_deref(),
            Some(terminal::codes::SHELL_INTERPOLATION),
            "{refused:?}"
        );
        let mut client = app(&f).await;
        assert_eq!(sessions(&mut client).await, Vec::new(), "nothing started");
        agent.stop().await;

        f.settings_with_shells(true, &[&f.script, &bash], &[&bash]);
        let agent = started(&f).await;
        let mut client = app(&f).await;
        for (project, command, printed_argv) in [
            ("PLG", "bonprix start --plg", "argv:[start][--plg]"),
            ("FRG", "bonprix start --frg", "argv:[start][--frg]"),
            ("Shared", "bonprix status", "argv:[status]"),
        ] {
            agent
                .ok(Request::SelectProject {
                    project: f.project(project),
                })
                .await;
            let id = session(&run(&agent, f.system_start).await);
            assert_eq!(arguments(&mut client, id).await, ["-lc", command]);
            printed(&mut client, id, printed_argv).await;
        }

        // The workflow path: started in FRG, answered after a switch to PLG.
        agent
            .ok(Request::SelectProject {
                project: f.project("FRG"),
            })
            .await;
        let execution = match agent
            .ok(Request::StartWorkflow {
                workflow: f.system_workflow,
            })
            .await
        {
            Response::ExecutionStarted { execution } => execution.id,
            other => panic!("unexpected {other:?}"),
        };
        let waiting = agent.finished(execution).await;
        assert_eq!(
            waiting.summary.state,
            deckpilot_core::ExecutionState::Waiting,
            "{waiting:#?}"
        );
        agent
            .ok(Request::SelectProject {
                project: f.project("PLG"),
            })
            .await;
        client
            .request(Request::AnswerInteraction {
                execution,
                node: NodeId::new("first").unwrap(),
                answer: Answer::YesNo { value: true },
            })
            .await
            .unwrap();
        let record = agent.finished(execution).await;
        let node = first_party::node(&record, "run");
        let id: u64 = node.output["session"]
            .parse()
            .unwrap_or_else(|_| panic!("{record:#?}"));
        assert_eq!(
            arguments(&mut client, id).await,
            ["-lc", "bonprix start --frg"]
        );
        printed(&mut client, id, "argv:[start][--frg]").await;
        agent.stop().await;
    }

    /// The owner's regression with wait mode: System program bash, `-lc`
    /// and `{{ projects.current.start_command }}` (the fixture project's
    /// harmless mock `bonprix`, never a real one), `completion: wait`. The
    /// run waits for the supervised session without blocking the agent
    /// (another request is answered meanwhile) and continues with its real
    /// result once the program ends.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_project_s_start_command_can_be_waited_for() {
        let f = fixture("terminal-start-wait");
        let bash = system_bash();
        f.settings_with_shells(true, &[&f.script, &bash], &[&bash]);
        let agent = started(&f).await;
        let mut client = app(&f).await;
        agent
            .ok(Request::SelectProject {
                project: f.project("FRG"),
            })
            .await;
        let execution = match agent
            .ok(Request::StartWorkflow {
                workflow: f.system_wait_workflow,
            })
            .await
        {
            Response::ExecutionStarted { execution } => execution.id,
            other => panic!("unexpected {other:?}"),
        };
        let waiting = agent.finished(execution).await;
        assert_eq!(
            waiting.summary.state,
            deckpilot_core::ExecutionState::Waiting,
            "{waiting:#?}"
        );
        // Only the configuration app lists what runs wait for.
        let Response::PendingInteractions { runs } = client
            .request(Request::ListPendingInteractions)
            .await
            .unwrap()
        else {
            panic!()
        };
        let id = runs
            .iter()
            .find(|r| r.execution == execution)
            .and_then(|r| {
                r.interactions.iter().find_map(|i| match i.kind {
                    deckpilot_core::graph::InteractionKind::TerminalSession { session, .. } => {
                        Some(session)
                    }
                    _ => None,
                })
            })
            .unwrap_or_else(|| panic!("{runs:#?}"));
        assert_eq!(
            arguments(&mut client, id).await,
            ["-lc", "bonprix start --frg"]
        );
        // Never blocked: the agent answers while the program runs.
        assert!(sessions(&mut client).await.iter().any(|s| s.id == id));
        // The mock prints its arguments and ends after a line.
        printed(&mut client, id, "argv:[start][--frg]").await;
        let deadline = std::time::Instant::now() + support::TIMEOUT;
        let record = loop {
            let record = agent.finished(execution).await;
            if record.summary.state != deckpilot_core::ExecutionState::Waiting {
                break record;
            }
            assert!(std::time::Instant::now() < deadline, "{record:#?}");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        };
        assert_eq!(
            record.summary.state,
            deckpilot_core::ExecutionState::Succeeded,
            "{record:#?}"
        );
        let node = first_party::node(&record, "run");
        assert_eq!(node.output["status"], "succeeded", "{record:#?}");
        assert_eq!(node.output["exitCode"], "0");
        assert_eq!(node.output["session"], id.to_string());
        assert!(node.output.contains_key("durationMs"));
        assert!(
            record.nodes.iter().any(|n| n.node.as_str() == "ok"
                && n.status == deckpilot_core::graph::NodeStatus::Succeeded),
            "{record:#?}"
        );
        agent.stop().await;
    }
}

/// `terminal.run` with `completion: wait` in a workflow (Key Effects P1,
/// docs/terminal.md "Execution result"): the run waits for the supervised
/// session without blocking the agent, and continues with how it ended —
/// for every end, a signal included. Harmless `/bin/sh` fixtures only.
#[cfg(unix)]
mod waited {
    use deckpilot_core::graph::{InteractionKind, NodeReport};
    use deckpilot_core::history::ExecutionRecord;
    use deckpilot_core::{
        ActionInstanceId, ActionParameters, ExecutionId, ExecutionState, ParameterValue, WorkflowId,
    };
    use deckpilot_ipc::interactions::PendingRun;
    use deckpilot_modules::terminal;
    use serde_json::json;

    use super::*;

    /// `/bin/sh -c script`, as a System program written in the action;
    /// `completion` as given (absent: as saved before it existed).
    fn sh(profile: &mut Profile, script: &str, completion: Option<&str>) -> ActionInstanceId {
        let mut parameters = ActionParameters::new()
            .with("program", ParameterValue::Text("/bin/sh".into()))
            .with("arguments", ParameterValue::Text(format!("-c\n{script}")));
        if let Some(completion) = completion {
            parameters = parameters.with(
                terminal::COMPLETION,
                ParameterValue::Choice(completion.into()),
            );
        }
        let instance = support::registry()
            .create_instance(script, terminal::run_id(), &parameters)
            .unwrap();
        let id = instance.id;
        profile.actions.push(instance);
        id
    }

    /// `start → run → ok`, `run.error → failed`.
    fn workflow(profile: &mut Profile, name: &str, action: ActionInstanceId) -> WorkflowId {
        let workflow = support::graph_workflow(
            name,
            support::graph(
                &json!([
                    {"id": "start", "type": "trigger"},
                    {"id": "run", "type": "action", "action": action},
                    {"id": "ok", "type": "stop"},
                    {"id": "failed", "type": "stop"},
                ]),
                &json!([
                    {"from": "start", "to": "run"},
                    {"from": "run", "to": "ok"},
                    {"from": "run", "port": "error", "to": "failed"},
                ]),
            ),
        );
        let id = workflow.id;
        profile.workflows.push(workflow);
        id
    }

    async fn start_agent(dir: &TempDir, profile: &Profile) -> TestAgent {
        let (paths, key) = support::data_dir(dir, profile, &[terminal_settings(true)]);
        TestAgent::start_unlocked(&paths, &key, &MockBackend::new(), None).await
    }

    /// Waits until the run is over (not running, not waiting).
    async fn over(agent: &TestAgent, execution: ExecutionId) -> ExecutionRecord {
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            let record = agent.execution(execution).await;
            if !matches!(
                record.summary.state,
                ExecutionState::Running | ExecutionState::Waiting
            ) {
                return record;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the run did not end: {record:#?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    /// Waits until the run waits for its terminal session; the session.
    async fn waiting_for_session(agent: &TestAgent, execution: ExecutionId) -> u64 {
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            let Response::PendingInteractions { runs } = agent
                .request(Request::ListPendingInteractions)
                .await
                .unwrap()
            else {
                panic!()
            };
            let run: Option<PendingRun> = runs.into_iter().find(|r| r.execution == execution);
            if let Some(session) = run.and_then(|run| {
                run.interactions.iter().find_map(|i| match i.kind {
                    InteractionKind::TerminalSession { session, .. } => Some(session),
                    _ => None,
                })
            }) {
                return session;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the run does not wait for a session: {:#?}",
                agent.execution(execution).await
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    fn node<'a>(record: &'a ExecutionRecord, id: &str) -> Option<&'a NodeReport> {
        record.nodes.iter().find(|n| n.node.as_str() == id)
    }

    fn output<'a>(record: &'a ExecutionRecord, key: &str) -> Option<&'a str> {
        node(record, "run")?.output.get(key).map(String::as_str)
    }

    fn took(record: &ExecutionRecord, id: &str) -> bool {
        node(record, id).is_some_and(|n| n.status == deckpilot_core::graph::NodeStatus::Succeeded)
    }

    /// Exit 0 succeeds; exit 3 fails with its code; a signal DeckPilot did
    /// not send is `signaled` (it used to leave the run waiting); a program
    /// that does not exist is `launchFailed`, never exit code 1. Each with
    /// its times and duration from the session.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_waited_session_reports_how_it_ended() {
        let dir = TempDir::new("deckpilot-terminal-wait");
        let mut profile = Profile::new("Work");
        let cases = [
            ("exit 0", "ok", "succeeded", Some("0"), None, None),
            (
                "exit 3",
                "failed",
                "failed",
                Some("3"),
                None,
                Some("command-exit"),
            ),
            (
                "kill -TERM $$",
                "failed",
                "signaled",
                None,
                Some("Terminated"),
                Some("terminal-signal"),
            ),
        ];
        let workflows: Vec<_> = cases
            .iter()
            .map(|(script, ..)| {
                let action = sh(&mut profile, script, Some(terminal::COMPLETION_WAIT));
                workflow(&mut profile, script, action)
            })
            .collect();
        let missing = {
            let instance = support::registry()
                .create_instance(
                    "missing",
                    terminal::run_id(),
                    &ActionParameters::new()
                        .with(
                            "program",
                            ParameterValue::Text("/nonexistent/deckpilot-fixture".into()),
                        )
                        .with(
                            terminal::COMPLETION,
                            ParameterValue::Choice(terminal::COMPLETION_WAIT.into()),
                        ),
                )
                .unwrap();
            let id = instance.id;
            profile.actions.push(instance);
            workflow(&mut profile, "missing", id)
        };
        let agent = start_agent(&dir, &profile).await;

        for ((script, port, status, exit_code, signal, error), workflow) in
            cases.iter().zip(&workflows)
        {
            let run = agent.start_workflow(*workflow).await.unwrap().id;
            let record = over(&agent, run).await;
            assert_eq!(
                record.summary.state,
                ExecutionState::Succeeded,
                "{script}: {record:#?}"
            );
            assert!(took(&record, port), "{script}: {record:#?}");
            assert_eq!(output(&record, "status"), Some(*status), "{script}");
            assert_eq!(output(&record, "exitCode"), *exit_code, "{script}");
            // The system's name for it (`Terminated`, `Terminated: 15`).
            assert_eq!(
                output(&record, "signal").map(|s| s.split(':').next().unwrap_or(s)),
                *signal,
                "{script}"
            );
            assert_eq!(output(&record, "errorCode"), *error, "{script}");
            let started: u64 = output(&record, "startedAt").unwrap().parse().unwrap();
            let finished: u64 = output(&record, "finishedAt").unwrap().parse().unwrap();
            let duration: u64 = output(&record, "durationMs").unwrap().parse().unwrap();
            assert_eq!(finished - started, duration, "{script}");
            // The app can open the session the run waited for.
            let session: u64 = output(&record, "session").unwrap().parse().unwrap();
            assert!(
                record.summary.terminal_sessions.contains(&session),
                "{script}: {record:#?}"
            );
        }

        let run = agent.start_workflow(missing).await.unwrap().id;
        let record = over(&agent, run).await;
        assert!(took(&record, "failed"), "{record:#?}");
        assert_eq!(output(&record, "status"), Some("launchFailed"));
        assert_eq!(output(&record, "exitCode"), None, "never exit code 1");
        assert!(output(&record, "errorCode").is_some(), "{record:#?}");
        agent.shutdown().await;
    }

    /// Cancelling a run that waits for its session stops the session: it
    /// ends as stopped (`terminated`), and the run is cancelled.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelling_the_run_stops_the_session_it_waits_for() {
        let dir = TempDir::new("deckpilot-terminal-wait-cancel");
        let mut profile = Profile::new("Work");
        let action = sh(&mut profile, "read line", Some(terminal::COMPLETION_WAIT));
        let workflow = workflow(&mut profile, "wait", action);
        let agent = start_agent(&dir, &profile).await;
        let run = agent.start_workflow(workflow).await.unwrap().id;
        let session = waiting_for_session(&agent, run).await;
        assert_eq!(
            agent
                .request(Request::CancelExecution { execution: run })
                .await
                .unwrap(),
            Response::Ok
        );
        let record = over(&agent, run).await;
        assert_eq!(record.summary.state, ExecutionState::Cancelled);
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            let Response::TerminalSessions { sessions } =
                agent.request(Request::ListTerminals).await.unwrap()
            else {
                panic!()
            };
            let exit = sessions
                .iter()
                .find(|s| s.id == session)
                .and_then(|s| s.exit.clone());
            if let Some(exit) = exit {
                assert!(exit.terminated, "{exit:?}");
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session still runs"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        agent.shutdown().await;
    }

    /// The user stops the session a run waits for (Terminals › Stop): the
    /// run continues on the error path with `cancelled`
    /// (`terminal-cancelled`), never an exit code.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_user_stop_of_a_waited_session_is_cancelled() {
        let dir = TempDir::new("deckpilot-terminal-wait-stop");
        let mut profile = Profile::new("Work");
        let action = sh(&mut profile, "read line", Some(terminal::COMPLETION_WAIT));
        let workflow = workflow(&mut profile, "wait", action);
        let agent = start_agent(&dir, &profile).await;
        let run = agent.start_workflow(workflow).await.unwrap().id;
        let session = waiting_for_session(&agent, run).await;
        let mut app = agent.client().await;
        ok(&mut app, Request::TerminateTerminal { session }).await;
        let record = over(&agent, run).await;
        assert_eq!(
            record.summary.state,
            ExecutionState::Succeeded,
            "{record:#?}"
        );
        assert!(took(&record, "failed"), "{record:#?}");
        assert_eq!(output(&record, "status"), Some("cancelled"));
        assert_eq!(output(&record, "errorCode"), Some("terminal-cancelled"));
        assert_eq!(output(&record, "exitCode"), None, "{record:#?}");
        assert!(
            support::agent_log::test_log()
                .lines()
                .any(|l| l.contains("stopped by the user")
                    && l.contains(&format!("session={session}"))),
            "{}",
            support::agent_log::test_log()
        );
        agent.shutdown().await;
    }

    /// A run nobody answers expires after 30 days: the `terminal.run`
    /// session it waited for is stopped by DeckPilot (and logged so, not
    /// as the user's Stop), and the run is cancelled as expired.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_expired_wait_stops_its_session() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};
        let dir = TempDir::new("deckpilot-terminal-wait-expired");
        let mut profile = Profile::new("Work");
        let action = sh(&mut profile, "read line", Some(terminal::COMPLETION_WAIT));
        let workflow = workflow(&mut profile, "wait", action);
        let (paths, key) = support::data_dir(&dir, &profile, &[terminal_settings(true)]);
        let offset = Arc::new(AtomicU64::new(0));
        let clock: deckpilot_agent::Clock = {
            let offset = offset.clone();
            Arc::new(move || {
                std::time::SystemTime::now()
                    + std::time::Duration::from_secs(offset.load(Ordering::SeqCst))
            })
        };
        let agent = TestAgent::start_unlocked(&paths, &key, &MockBackend::new(), Some(clock)).await;
        let run = agent.start_workflow(workflow).await.unwrap().id;
        let session = waiting_for_session(&agent, run).await;

        offset.fetch_add(31 * 24 * 3600, Ordering::SeqCst);
        let record = over(&agent, run).await;
        assert_eq!(
            record.summary.state,
            ExecutionState::Cancelled,
            "{record:#?}"
        );
        assert!(record.summary.message.contains("expired"), "{record:#?}");
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            let Response::TerminalSessions { sessions } =
                agent.request(Request::ListTerminals).await.unwrap()
            else {
                panic!()
            };
            if let Some(exit) = sessions
                .iter()
                .find(|s| s.id == session)
                .and_then(|s| s.exit.clone())
            {
                assert!(exit.terminated, "{exit:?}");
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session still runs"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        // (Session ids of agents of other tests running at the same time
        // may be the same: only that this line exists is checked.)
        let log = support::agent_log::test_log();
        assert!(
            log.lines()
                .any(|l| l.contains("stopped by DeckPilot")
                    && l.contains(&format!("session={session}"))),
            "{log}"
        );
        agent.shutdown().await;
    }

    /// A run waits for its `terminal.run` session, and the user deletes
    /// the workflow meanwhile: the paused run keeps its own definition, so
    /// its session is neither orphaned nor lost; when the paused run is then
    /// cancelled, DeckPilot stops that session.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_paused_run_whose_workflow_was_deleted_stops_its_session() {
        let dir = TempDir::new("deckpilot-terminal-wait-deleted");
        let mut profile = Profile::new("Work");
        let action = sh(&mut profile, "read line", Some(terminal::COMPLETION_WAIT));
        let workflow = workflow(&mut profile, "wait", action);
        let agent = start_agent(&dir, &profile).await;
        let run = agent.start_workflow(workflow).await.unwrap().id;
        let session = waiting_for_session(&agent, run).await;

        agent
            .edit_profile(profile.id, |p| p.workflows.retain(|w| w.id != workflow))
            .await;
        // Still waiting for its session after the reload.
        assert_eq!(waiting_for_session(&agent, run).await, session);
        assert_eq!(
            agent.execution(run).await.summary.state,
            ExecutionState::Waiting
        );

        assert_eq!(
            agent
                .request(Request::CancelExecution { execution: run })
                .await
                .unwrap(),
            Response::Ok
        );
        assert_eq!(
            over(&agent, run).await.summary.state,
            ExecutionState::Cancelled
        );
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            let Response::TerminalSessions { sessions } =
                agent.request(Request::ListTerminals).await.unwrap()
            else {
                panic!()
            };
            if let Some(exit) = sessions
                .iter()
                .find(|s| s.id == session)
                .and_then(|s| s.exit.clone())
            {
                assert!(exit.terminated, "{exit:?}");
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the session still runs"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        agent.shutdown().await;
    }

    /// Two runs wait at once, each for its own session; each continues
    /// only with its own session's result, in the order they end.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_waited_runs_each_get_their_own_result() {
        let dir = TempDir::new("deckpilot-terminal-wait-both");
        let mut profile = Profile::new("Work");
        let first = sh(
            &mut profile,
            "read line; exit 4",
            Some(terminal::COMPLETION_WAIT),
        );
        let second = sh(
            &mut profile,
            "read line; exit 0",
            Some(terminal::COMPLETION_WAIT),
        );
        let first = workflow(&mut profile, "first", first);
        let second = workflow(&mut profile, "second", second);
        let agent = start_agent(&dir, &profile).await;
        let a = agent.start_workflow(first).await.unwrap().id;
        let b = agent.start_workflow(second).await.unwrap().id;
        let session_a = waiting_for_session(&agent, a).await;
        let session_b = waiting_for_session(&agent, b).await;
        assert_ne!(session_a, session_b);

        let mut client = agent.client().await;
        for session in [session_b, session_a] {
            attach(&mut client, session).await;
            ok(
                &mut client,
                Request::TerminalInput {
                    session,
                    data: "go\r".into(),
                },
            )
            .await;
            if session == session_b {
                let record = over(&agent, b).await;
                assert!(took(&record, "ok"), "{record:#?}");
                assert_eq!(output(&record, "exitCode"), Some("0"));
                // The other run still waits for its own session.
                assert_eq!(
                    agent.execution(a).await.summary.state,
                    ExecutionState::Waiting
                );
            }
        }
        let record = over(&agent, a).await;
        assert!(took(&record, "failed"), "{record:#?}");
        assert_eq!(output(&record, "exitCode"), Some("4"));
        assert_eq!(
            output(&record, "session"),
            Some(session_a.to_string().as_str())
        );
        agent.shutdown().await;
    }

    /// A key never waits: the action run directly (as a key runs it) only
    /// starts the session, `completion: wait` or not, and nothing pauses.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_key_never_waits() {
        let dir = TempDir::new("deckpilot-terminal-key-wait");
        let mut profile = Profile::new("Work");
        let action = sh(&mut profile, "read line", Some(terminal::COMPLETION_WAIT));
        let agent = start_agent(&dir, &profile).await;
        let Response::ActionResult { result } =
            agent.request(Request::RunAction { action }).await.unwrap()
        else {
            panic!()
        };
        assert!(result.is_success(), "{result:?}");
        assert_eq!(result.data["status"], "started");
        let Response::PendingInteractions { runs } = agent
            .client()
            .await
            .request(Request::ListPendingInteractions)
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(runs, Vec::new());
        agent.shutdown().await;
    }

    /// Without `completion` (every action saved before it existed) or with
    /// `launch`, the node only starts the session and goes on (`started`):
    /// the run never waits.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn launch_mode_never_waits() {
        let dir = TempDir::new("deckpilot-terminal-launch");
        let mut profile = Profile::new("Work");
        let old = sh(&mut profile, "read line", None);
        let launch = sh(&mut profile, "read line", Some(terminal::COMPLETION_LAUNCH));
        let workflows = [
            workflow(&mut profile, "old", old),
            workflow(&mut profile, "launch", launch),
        ];
        let agent = start_agent(&dir, &profile).await;
        for workflow in workflows {
            let run = agent.start_workflow(workflow).await.unwrap().id;
            let record = over(&agent, run).await;
            assert_eq!(record.summary.state, ExecutionState::Succeeded);
            assert!(took(&record, "ok"), "{record:#?}");
            assert_eq!(output(&record, "status"), Some("started"));
            assert_eq!(output(&record, "exitCode"), None);
            assert!(output(&record, "startedAt").is_some());
            assert_eq!(output(&record, "durationMs"), None);
        }
        agent.shutdown().await;
    }
}
