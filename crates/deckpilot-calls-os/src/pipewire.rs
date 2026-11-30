//! Whether some app records from a microphone on Linux, from `PipeWire`'s
//! graph: `pw-dump` run directly (no shell), its JSON parsed by
//! [`deckpilot_calls::os_signals::parse_pw_dump`]; an audio capture stream
//! (`Stream/Input/Audio`) in the `running` state is a recording. Reading the
//! graph asks for no permission; a Flatpak sandbox may hide other apps'
//! streams.
//!
//! - `pw-dump` missing (no `PipeWire`, `PulseAudio` alone) is
//!   `pw-dump-unavailable`; a failed run `pw-dump-failed`; one that takes
//!   longer than [`TIMEOUT`] is killed (`pw-dump-timeout`). None of them is
//!   ever taken for "not in use".
//! - At most [`MAX_RECORD_BYTES`] of output are read; a larger dump is
//!   refused.
//! - Only the stream classes and states leave: the names the parser reads
//!   to attribute streams are dropped here ([`crate::microphone`]).
//!
//! Compiled on every Unix so its tests run on macOS too; only Linux uses
//! it live.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use deckpilot_calls::FailureCode;
use deckpilot_calls::os_signals::{MAX_RECORD_BYTES, Signals, SourceError, parse_pw_dump};

use crate::microphone;

/// The program, found on `PATH`.
pub const PW_DUMP: &str = "pw-dump";
/// Longest a run may take.
pub const TIMEOUT: Duration = Duration::from_secs(5);

fn failed(code: &str) -> SourceError {
    SourceError(FailureCode::new(code))
}

/// One sample: runs `program` and says whether some app records.
pub fn sample(program: &Path, timeout: Duration) -> Result<Signals, SourceError> {
    let mut child = Command::new(program)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                failed("pw-dump-unavailable")
            } else {
                failed("pw-dump-failed")
            }
        })?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(failed("pw-dump-failed"));
    };
    // Read on a thread, so a run that hangs is killed at the timeout.
    let (sent, output) = mpsc::channel();
    std::thread::Builder::new()
        .name("calls-pw-dump".into())
        .spawn(move || {
            let mut text = String::new();
            let limit = u64::try_from(MAX_RECORD_BYTES).unwrap_or(u64::MAX) + 1;
            let read = stdout.take(limit).read_to_string(&mut text);
            let _ = sent.send(read.map(|_| text));
        })
        .map_err(|_| failed("pw-dump-failed"))?;
    let text = match output.recv_timeout(timeout) {
        Ok(Ok(text)) => text,
        Ok(Err(_)) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed("pw-dump-failed"));
        }
        Err(_) => {
            // Killing it closes its output, which ends the reader too.
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed("pw-dump-timeout"));
        }
    };
    if text.len() > MAX_RECORD_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        return Err(failed("pw-dump-invalid"));
    }
    let status = child.wait().map_err(|_| failed("pw-dump-failed"))?;
    if !status.success() {
        return Err(failed("pw-dump-failed"));
    }
    let signals = parse_pw_dump(&text)?;
    Ok(microphone(signals.microphone_in_use))
}
