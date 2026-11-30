//! Interactive terminal sessions in the IPC, protocol
//! [`TERMINAL_PROTOCOL`](crate::TERMINAL_PROTOCOL) (capability `terminal`,
//! `docs/terminal.md`).
//!
//! A session is a program the agent runs in a pseudo terminal (a PTY on
//! macOS and Linux, a ConPTY on Windows). The agent owns it: it keeps
//! running when the window that shows it is hidden, closed or reopened,
//! and it ends only when the program exits, the user stops it, or the
//! agent stops.
//!
//! - `startTerminal` runs [`TerminalStart`]: a program and its arguments,
//!   never a shell unless the program *is* one; the answer is the
//!   [`TerminalSession`].
//! - `listTerminals` lists every session the agent keeps, running or
//!   ended.
//! - `attachTerminal` makes this connection receive the session's output
//!   as [`TerminalMessage::Output`] messages: first what the session kept
//!   (its scrollback, at most [`MAX_SCROLLBACK`] bytes), then what follows,
//!   in order and without gaps the connection could miss, then
//!   [`TerminalMessage::Exited`]. `detachTerminal` stops that; closing
//!   the connection detaches from everything and never stops a session.
//! - `terminalInput` writes text to the program; `terminalSecureInput`
//!   writes a secret (a password) as a [`SecureText`], which is redacted
//!   from `Debug` and zeroized when dropped, and which the agent writes to
//!   the program only, never to a log. The agent refuses it while the
//!   terminal echoes what is typed (Unix) and wherever it cannot tell
//!   (Windows), so the program does not show it and it does not reach the
//!   scrollback; a program that turns echo on again between that check and
//!   its read could still show it. The final `SecureText` is zeroized; the
//!   frame it arrived in and the JSON it was parsed from are not.
//! - `resolveTerminalProgram` says which file a program is and whether the
//!   user allowed it, so the app can offer to allow it.
//! - `resizeTerminal`, `interruptTerminal` (Ctrl+C), `terminateTerminal`
//!   (the program and what it started) and `closeTerminal` (forgets an
//!   ended session and its scrollback).
//!
//! Output is the program's bytes after the agent removed the escape
//! sequences that reach outside a terminal widget (operating system
//! commands such as clipboard writes, window titles and hyperlinks, and
//! device control strings): nothing a program prints can make the app act.
//! It travels base64-encoded, in chunks of at most [`MAX_OUTPUT_CHUNK`]
//! bytes, so a message always fits a frame.
//!
//! Only the configuration app (a `desktop` client) uses these requests and
//! receives `terminalsChanged`; that is hygiene, the IPC token is the
//! access boundary.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Bytes of output a session keeps for a window that attaches later.
pub const MAX_SCROLLBACK: usize = 1 << 20;
/// Most bytes of output in one [`TerminalMessage::Output`].
pub const MAX_OUTPUT_CHUNK: usize = 16 * 1024;
/// Most bytes of text one `terminalInput` or `terminalSecureInput` sends.
pub const MAX_INPUT: usize = 16 * 1024;
/// Most sessions running at once.
pub const MAX_RUNNING: usize = 8;
/// Most sessions kept, running and ended; the oldest ended one is
/// forgotten to make room.
pub const MAX_KEPT: usize = 32;
/// Longest program, argument, working folder or environment value, in
/// bytes.
pub const MAX_TEXT: usize = 4096;
/// Most arguments.
pub const MAX_ARGS: usize = 256;
/// Most environment entries a start adds.
pub const MAX_ENV: usize = 64;
/// Longest environment name.
pub const MAX_ENV_NAME: usize = 128;
/// Longest session title, in characters.
pub const MAX_TITLE: usize = 80;
/// Columns and rows a terminal may have.
pub const MAX_COLS: u16 = 1000;
pub const MAX_ROWS: u16 = 500;

/// Machine-readable reasons of refused terminal requests
/// ([`crate::IpcError::reason`]).
pub mod reason {
    /// No session with this id (never started, or closed).
    pub const NOT_FOUND: &str = "terminal.notFound";
    /// The session has ended; it takes no input.
    pub const ENDED: &str = "terminal.ended";
    /// The session still runs (`closeTerminal`).
    pub const RUNNING: &str = "terminal.running";
    /// [`super::MAX_RUNNING`] sessions run already.
    pub const LIMIT: &str = "terminal.limit";
    /// The program was not found, or is not a file the agent may run.
    pub const PROGRAM_NOT_FOUND: &str = "terminal.programNotFound";
    /// The user has not allowed this executable on this computer; it can be
    /// allowed (`resolveTerminalProgram` says which file it is).
    pub const NOT_ALLOWED: &str = "terminal.notAllowed";
    /// Never runs: privilege escalation, container runtimes, virtual
    /// machines; no setting allows it.
    pub const DENIED: &str = "terminal.denied";
    /// Secure input where the agent cannot tell whether the terminal echoes
    /// (Windows): refused, so a secret never reaches the screen.
    pub const ECHO_UNKNOWN: &str = "terminal.echoUnknown";
    /// The working folder is not an existing absolute folder.
    pub const INVALID_CWD: &str = "terminal.invalidCwd";
    /// An environment entry the agent does not set.
    pub const INVALID_ENV: &str = "terminal.invalidEnv";
    /// The terminal or the program could not be started.
    pub const SPAWN_FAILED: &str = "terminal.spawnFailed";
    /// Secure input while the terminal shows what is typed.
    pub const ECHO_ON: &str = "terminal.echoOn";
    /// Only the configuration app uses terminal sessions.
    pub const DESKTOP_ONLY: &str = "terminal.desktopOnly";
    /// Terminal sessions are not available on this system (Windows, for
    /// now).
    pub const UNAVAILABLE: &str = "terminal.unavailable";
}

/// What `resolveTerminalProgram` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalProgram {
    /// The file the program is (absolute, links followed).
    pub path: String,
    /// The user allowed it on this computer.
    pub allowed: bool,
    /// Why it never runs, if it may not; then it cannot be allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub denied: Option<String>,
}

/// A terminal's size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSize {
    pub cols: u16,
    pub rows: u16,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

impl TerminalSize {
    pub fn is_valid(self) -> bool {
        (1..=MAX_COLS).contains(&self.cols) && (1..=MAX_ROWS).contains(&self.rows)
    }
}

/// What `startTerminal` runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalStart {
    /// An absolute path, or a program name looked up on the agent's
    /// `PATH`. Never a command line: no shell parses it.
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// An absolute, existing folder; the user's home folder when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Added to the agent's minimal environment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub size: TerminalSize,
    /// Shown in the app; the program's name when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

impl TerminalStart {
    /// Checks the shape (lengths, characters, names); the agent checks
    /// the program, the folder and the names it refuses.
    pub fn validate(&self) -> Result<(), String> {
        let text = |what: &str, value: &str| {
            if value.len() > MAX_TEXT || value.contains('\0') {
                Err(format!(
                    "{what} must be at most {MAX_TEXT} bytes without NUL"
                ))
            } else {
                Ok(())
            }
        };
        if self.program.trim().is_empty() {
            return Err("the program is empty".into());
        }
        text("the program", &self.program)?;
        if self.args.len() > MAX_ARGS {
            return Err(format!("at most {MAX_ARGS} arguments"));
        }
        for arg in &self.args {
            text("an argument", arg)?;
        }
        if let Some(cwd) = &self.cwd {
            text("the working folder", cwd)?;
        }
        if self.env.len() > MAX_ENV {
            return Err(format!("at most {MAX_ENV} environment entries"));
        }
        for (name, value) in &self.env {
            if !is_env_name(name) {
                return Err(format!("`{name}` is not an environment name"));
            }
            text("an environment value", value)?;
        }
        if !self.size.is_valid() {
            return Err(format!(
                "the size must be 1 to {MAX_COLS} columns and 1 to {MAX_ROWS} rows"
            ));
        }
        if let Some(title) = &self.title
            && (title.chars().count() > MAX_TITLE || title.chars().any(char::is_control))
        {
            return Err(format!(
                "the title must be at most {MAX_TITLE} characters without control characters"
            ));
        }
        Ok(())
    }
}

/// An environment name: `[A-Za-z_][A-Za-z0-9_]*`, at most
/// [`MAX_ENV_NAME`] bytes.
pub fn is_env_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= MAX_ENV_NAME
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// Who started a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TerminalOrigin {
    /// The user, in the configuration app.
    App,
    /// A key bound to a `terminal.run` action.
    Action,
    /// An origin this client does not know.
    #[serde(other)]
    Other,
}

/// How a session ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalExit {
    /// The exit code; absent when a signal ended the program.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i64>,
    /// The signal that ended it (Unix), e.g. `Hangup`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    /// The user stopped it (`terminateTerminal`) or the agent stopped.
    #[serde(default)]
    pub terminated: bool,
    /// When it ended, in milliseconds since the Unix epoch.
    pub ended_at: u64,
}

/// One session, as the app lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSession {
    /// Unique within one run of the agent.
    pub id: u64,
    pub title: String,
    /// The program as started (resolved to its path) and its arguments.
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: String,
    pub origin: TerminalOrigin,
    /// When it started, in milliseconds since the Unix epoch.
    pub started_at: u64,
    pub size: TerminalSize,
    /// Absent while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<TerminalExit>,
}

impl TerminalSession {
    pub fn running(&self) -> bool {
        self.exit.is_none()
    }
}

/// A secret typed into a terminal (`terminalSecureInput`). Redacted from
/// `Debug` output and zeroized when dropped; the agent writes it to the
/// program and nowhere else.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecureText(zeroize::Zeroizing<String>);

impl SecureText {
    pub fn new(text: impl Into<String>) -> Self {
        Self(zeroize::Zeroizing::new(text.into()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecureText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecureText(<redacted>)")
    }
}

/// Output bytes, base64 on the wire.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct OutputBytes(pub Vec<u8>);

impl std::fmt::Debug for OutputBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OutputBytes({} bytes)", self.0.len())
    }
}

impl Serialize for OutputBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use base64::Engine as _;
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for OutputBytes {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use base64::Engine as _;
        let text = String::deserialize(deserializer)?;
        base64::engine::general_purpose::STANDARD
            .decode(text.as_bytes())
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

/// What an attached connection receives about a session (a `terminal`
/// message). Since protocol [`crate::TERMINAL_PROTOCOL`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TerminalMessage {
    /// Output from `offset` (bytes since the session started). An offset
    /// beyond the end of the previous message means output was dropped
    /// from the scrollback before this connection read it.
    Output {
        session: u64,
        offset: u64,
        data: OutputBytes,
        /// Whether the terminal echoes what is typed when this was read:
        /// `false` while a program reads a password. Absent where the
        /// agent cannot tell (Windows).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        echo: Option<bool>,
    },
    /// The session ended, after all of its output.
    Exited { session: u64, exit: TerminalExit },
}

impl TerminalMessage {
    pub fn session(&self) -> u64 {
        match self {
            Self::Output { session, .. } | Self::Exited { session, .. } => *session,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(program: &str) -> TerminalStart {
        TerminalStart {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            size: TerminalSize::default(),
            title: None,
        }
    }

    #[test]
    fn starts_are_checked_for_shape() {
        assert!(start("bonprix").validate().is_ok());
        assert!(start("  ").validate().is_err());
        assert!(start("a\0b").validate().is_err());
        let mut many = start("x");
        many.args = vec![String::new(); MAX_ARGS + 1];
        assert!(many.validate().is_err());
        let mut env = start("x");
        env.env.insert("1BAD".into(), "v".into());
        assert!(env.validate().is_err());
        let mut env = start("x");
        env.env.insert("GOOD_NAME".into(), "v".into());
        assert!(env.validate().is_ok());
        let mut size = start("x");
        size.size = TerminalSize { cols: 0, rows: 24 };
        assert!(size.validate().is_err());
        let mut title = start("x");
        title.title = Some("a\u{1b}]0;x".into());
        assert!(title.validate().is_err());
    }

    #[test]
    fn secure_text_never_shows_in_debug() {
        let secret = SecureText::new("hunter2");
        assert_eq!(format!("{secret:?}"), "SecureText(<redacted>)");
        let json = serde_json::to_string(&secret).unwrap();
        assert_eq!(json, "\"hunter2\"");
    }

    #[test]
    fn output_is_base64_on_the_wire() {
        let message = TerminalMessage::Output {
            session: 3,
            offset: 10,
            data: OutputBytes(b"\x1b[31mza\xc5\xbc\xc3".to_vec()),
            echo: Some(false),
        };
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["type"], "output");
        assert!(json["data"].is_string());
        let back: TerminalMessage = serde_json::from_value(json).unwrap();
        assert_eq!(back, message);
    }

    #[test]
    fn unknown_origins_read_as_other() {
        let origin: TerminalOrigin = serde_json::from_str("\"plugin\"").unwrap();
        assert_eq!(origin, TerminalOrigin::Other);
    }
}
