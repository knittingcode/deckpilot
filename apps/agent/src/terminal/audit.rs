//! The audit log of terminal sessions (`docs/terminal.md`, "Audit log"):
//! one JSON line per start, refusal, interrupt, stop and exit, in
//! `<log dir>/terminal-audit.jsonl`, kept below [`MAX_BYTES`] by moving
//! the full file to `terminal-audit.1.jsonl` (one older file is kept).
//!
//! A record says who started the session (`app` or `action`), the
//! executable, the working folder, when it started and ended and how. It
//! never holds arguments, input (typed or secure), environment values or
//! output.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use deckpilot_ipc::terminal::{TerminalExit, TerminalOrigin};
use serde_json::{Value, json};
use tracing::warn;

/// Size at which the log moves to its one older file.
pub const MAX_BYTES: u64 = 1 << 20;

/// File name of the audit log in the log directory.
pub const FILE: &str = "terminal-audit.jsonl";
const OLDER: &str = "terminal-audit.1.jsonl";

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Started,
    Refused,
    Interrupted,
    Terminated,
    Exited,
    /// A workflow's command ran out of time.
    TimedOut,
    /// A workflow's command stopped with its run.
    Cancelled,
    /// The user allowed a workflow's program.
    Consented,
    /// The user did not allow it.
    Declined,
}

impl Event {
    fn name(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Refused => "refused",
            Self::Interrupted => "interrupted",
            Self::Terminated => "terminated",
            Self::Exited => "exited",
            Self::TimedOut => "timedOut",
            Self::Cancelled => "cancelled",
            Self::Consented => "consented",
            Self::Declined => "declined",
        }
    }
}

/// One record; empty fields are left out.
#[derive(Debug, Default)]
pub struct Record<'a> {
    pub session: Option<u64>,
    pub origin: Option<TerminalOrigin>,
    pub executable: Option<&'a str>,
    pub cwd: Option<&'a str>,
    pub started_at: Option<u64>,
    pub exit: Option<&'a TerminalExit>,
    /// Why a start was refused (`terminal.*`, `command-*`).
    pub reason: Option<&'a str>,
    /// Who started it, when not a terminal session: `workflowCommand` for
    /// a workflow's Run Command node.
    pub origin_name: Option<&'static str>,
    /// A Run Command's exit code (its own record has no session).
    pub code: Option<i32>,
    /// A Run Command's workflow, run and node (ids, never values).
    pub workflow: Option<&'a str>,
    pub execution: Option<&'a str>,
    pub node: Option<&'a str>,
}

/// The audit log, or none (tests of the service alone).
#[derive(Debug)]
pub struct AuditLog {
    dir: Option<PathBuf>,
    lock: Mutex<()>,
}

impl AuditLog {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            lock: Mutex::new(()),
        }
    }

    pub fn record(&self, event: Event, record: &Record<'_>) {
        let Some(dir) = &self.dir else { return };
        let mut line = json!({ "at": super::now_ms(), "event": event.name() });
        let fields = line.as_object_mut().expect("an object");
        let mut put = |key: &str, value: Value| {
            fields.insert(key.to_owned(), value);
        };
        if let Some(session) = record.session {
            put("session", json!(session));
        }
        if let Some(origin) = record.origin {
            put(
                "origin",
                serde_json::to_value(origin).unwrap_or(Value::Null),
            );
        }
        if let Some(name) = record.origin_name {
            put("origin", json!(name));
        }
        if let Some(code) = record.code {
            put("code", json!(code));
        }
        for (key, value) in [
            ("workflow", record.workflow),
            ("execution", record.execution),
            ("node", record.node),
        ] {
            if let Some(value) = value {
                put(key, json!(value));
            }
        }
        if let Some(executable) = record.executable {
            put("executable", json!(executable));
        }
        if let Some(cwd) = record.cwd {
            put("cwd", json!(cwd));
        }
        if let Some(started) = record.started_at {
            put("startedAt", json!(started));
        }
        if let Some(exit) = record.exit {
            put("endedAt", json!(exit.ended_at));
            if let Some(code) = exit.code {
                put("code", json!(code));
            }
            if let Some(signal) = &exit.signal {
                put("signal", json!(signal));
            }
            put("terminated", json!(exit.terminated));
        }
        if let Some(reason) = record.reason {
            put("reason", json!(reason));
        }
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(error) = append(dir, &line) {
            warn!(%error, "the terminal audit log could not be written");
        }
    }
}

fn append(dir: &std::path::Path, line: &Value) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(FILE);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() >= MAX_BYTES) {
        std::fs::rename(&path, dir.join(OLDER))?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    let mut text = serde_json::to_string(line).map_err(std::io::Error::other)?;
    text.push('\n');
    file.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_json_lines_and_the_log_stays_bounded() {
        let dir = std::env::temp_dir().join(format!("deckpilot-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = AuditLog::new(Some(dir.clone()));
        let exit = TerminalExit {
            code: Some(3),
            signal: None,
            terminated: false,
            ended_at: 7,
        };
        log.record(
            Event::Started,
            &Record {
                session: Some(1),
                origin: Some(TerminalOrigin::Action),
                executable: Some("/usr/bin/bonprix"),
                cwd: Some("/home/u"),
                started_at: Some(5),
                ..Record::default()
            },
        );
        log.record(
            Event::Exited,
            &Record {
                session: Some(1),
                exit: Some(&exit),
                ..Record::default()
            },
        );
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0]["event"], "started");
        assert_eq!(lines[0]["origin"], "action");
        assert_eq!(lines[0]["executable"], "/usr/bin/bonprix");
        assert_eq!(lines[1]["event"], "exited");
        assert_eq!(lines[1]["code"], 3);
        // Past the bound the file moves aside; one older file is kept.
        std::fs::write(
            dir.join(FILE),
            vec![b'x'; usize::try_from(MAX_BYTES).unwrap()],
        )
        .unwrap();
        log.record(Event::Refused, &Record::default());
        assert!(std::fs::metadata(dir.join(FILE)).unwrap().len() < 200);
        assert!(dir.join(OLDER).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
