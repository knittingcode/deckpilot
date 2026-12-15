//! Frames: 4-byte big-endian length, then that many bytes of UTF-8 JSON.
//!
//! The reader checks the length against the caller's limit before it
//! allocates, and treats a truncated frame, invalid JSON or a message that
//! does not match the expected type as malformed.
//!
//! A malformed frame is reported as a [`FrameProblem`]: the kind of
//! problem, its line and column and the frame's length, never what the
//! frame says. serde's own messages repeat the values and field names they
//! refuse (`invalid type: string "…"`, ``unknown field `…` ``), and frames
//! carry action parameters and plugin settings; the error reaches the
//! host's `fatal` detail, the supervisor's errors and the agent's log.

use std::fmt;
use std::io::{self, Read, Write};

use serde::Serialize;
use serde::de::DeserializeOwned;

#[derive(Debug)]
pub enum FrameError {
    /// I/O failed (including EOF in the middle of a frame).
    Io(io::Error),
    /// The length prefix exceeds the limit; nothing was allocated.
    TooLarge { len: usize, max: usize },
    /// The body is not valid JSON of the expected message type.
    Malformed(FrameProblem),
}

/// Why a frame could not be read (or a message not written), without the
/// frame's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameProblem {
    pub kind: FrameProblemKind,
    /// 1-based; 0 when the position is not known.
    pub line: usize,
    pub column: usize,
    /// The frame's length in bytes (`None` for a message being written).
    pub len: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameProblemKind {
    /// Not valid JSON (including invalid UTF-8 and trailing data).
    Syntax,
    /// The JSON ends before the frame's message does.
    Truncated,
    /// A value has the wrong type.
    WrongType,
    /// A value of the right type that is not allowed (out of range,
    /// a wrong length, an unknown message or enum variant).
    InvalidValue,
    /// A field the message does not have.
    UnknownField,
    /// A field the message needs is missing.
    MissingField,
    /// A field appears twice.
    DuplicateField,
    /// Any other mismatch with the message's shape.
    Shape,
    /// The message could not be serialized or read.
    Io,
}

impl FrameProblem {
    fn new(error: &serde_json::Error, len: Option<usize>) -> Self {
        use serde_json::error::Category;
        let kind = match error.classify() {
            Category::Syntax => FrameProblemKind::Syntax,
            Category::Eof => FrameProblemKind::Truncated,
            Category::Io => FrameProblemKind::Io,
            Category::Data => data_kind(error),
        };
        Self {
            kind,
            line: error.line(),
            column: error.column(),
            len,
        }
    }
}

/// The kind of a data error, from the fixed start of serde's message
/// (`serde::de::Error`'s provided constructors); only this word is looked
/// at, the rest of the message (which quotes the frame) is dropped.
fn data_kind(error: &serde_json::Error) -> FrameProblemKind {
    let message = error.to_string();
    let starts = |prefix: &str| message.starts_with(prefix);
    if starts("invalid type: ") {
        FrameProblemKind::WrongType
    } else if starts("invalid value: ") || starts("invalid length ") || starts("unknown variant ") {
        FrameProblemKind::InvalidValue
    } else if starts("unknown field ") {
        FrameProblemKind::UnknownField
    } else if starts("missing field ") {
        FrameProblemKind::MissingField
    } else if starts("duplicate field ") {
        FrameProblemKind::DuplicateField
    } else {
        FrameProblemKind::Shape
    }
}

impl fmt::Display for FrameProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.kind {
            FrameProblemKind::Syntax => "not valid JSON",
            FrameProblemKind::Truncated => "it ends too early",
            FrameProblemKind::WrongType => "a value has the wrong type",
            FrameProblemKind::InvalidValue => "a value is not one of the allowed ones",
            FrameProblemKind::UnknownField => "a field is not allowed",
            FrameProblemKind::MissingField => "a field is missing",
            FrameProblemKind::DuplicateField => "a field appears twice",
            FrameProblemKind::Shape => "it does not have the message's shape",
            FrameProblemKind::Io => "it could not be read or written",
        })?;
        match (self.line, self.len) {
            (0, None) => Ok(()),
            (0, Some(len)) => write!(f, " ({len} bytes)"),
            (line, None) => write!(f, " (line {line}, column {})", self.column),
            (line, Some(len)) => write!(f, " (line {line}, column {}; {len} bytes)", self.column),
        }
    }
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "i/o: {e}"),
            Self::TooLarge { len, max } => write!(f, "frame of {len} bytes exceeds {max}"),
            Self::Malformed(p) => write!(f, "malformed frame: {p}"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<io::Error> for FrameError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Serializes `msg` and writes it as one frame, then flushes. Fails without
/// writing anything if the body would exceed `max`.
pub fn write_frame<W: Write, T: Serialize>(
    w: &mut W,
    msg: &T,
    max: usize,
) -> Result<(), FrameError> {
    let body =
        serde_json::to_vec(msg).map_err(|e| FrameError::Malformed(FrameProblem::new(&e, None)))?;
    if body.len() > max {
        return Err(FrameError::TooLarge {
            len: body.len(),
            max,
        });
    }
    let len = u32::try_from(body.len()).map_err(|_| FrameError::TooLarge {
        len: body.len(),
        max,
    })?;
    w.write_all(&len.to_be_bytes())?;
    w.write_all(&body)?;
    w.flush()?;
    Ok(())
}

/// Reads one frame. `Ok(None)` on a clean EOF before the first byte of a
/// frame; EOF inside a frame is an error.
pub fn read_frame<R: Read, T: DeserializeOwned>(
    r: &mut R,
    max: usize,
) -> Result<Option<T>, FrameError> {
    let mut prefix = [0u8; 4];
    let mut got = 0;
    while got < prefix.len() {
        match r.read(&mut prefix[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    let len = u32::from_be_bytes(prefix) as usize;
    if len > max {
        return Err(FrameError::TooLarge { len, max });
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| FrameError::Malformed(FrameProblem::new(&e, Some(len))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ToHost;

    fn frame(body: &[u8]) -> Vec<u8> {
        let mut v = (body.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &ToHost::Shutdown {}, 1024).unwrap();
        let mut r = buf.as_slice();
        let m: Option<ToHost> = read_frame(&mut r, 1024).unwrap();
        assert_eq!(m, Some(ToHost::Shutdown {}));
        let eof: Option<ToHost> = read_frame(&mut r, 1024).unwrap();
        assert_eq!(eof, None);
    }

    #[test]
    fn oversized_prefix_is_rejected_before_allocating() {
        let bytes = u32::MAX.to_be_bytes();
        let r = read_frame::<_, ToHost>(&mut bytes.as_slice(), 1024);
        assert!(matches!(r, Err(FrameError::TooLarge { max: 1024, .. })));
    }

    #[test]
    fn writer_refuses_oversized_bodies() {
        let mut buf = Vec::new();
        let r = write_frame(&mut buf, &"x".repeat(100), 10);
        assert!(matches!(r, Err(FrameError::TooLarge { .. })));
        assert!(buf.is_empty());
    }

    // --- frame errors never repeat what the frame says (#660) ---

    /// A message with one strict field, like the protocol's own.
    #[derive(Debug, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Msg {
        count: u32,
    }

    const SECRET: &str = "SYNTH-SECRET";

    /// The error for `body` as a frame, as Display and as Debug.
    fn shown<T: DeserializeOwned + fmt::Debug>(bytes: &[u8]) -> (String, String) {
        let e = read_frame::<_, T>(&mut &bytes[..], 4096).unwrap_err();
        (e.to_string(), format!("{e:?}"))
    }

    fn assert_quiet(display: &str, debug: &str) {
        for text in [display, debug] {
            assert!(
                !text.contains(SECRET),
                "the error repeats the frame: {text}"
            );
        }
    }

    #[test]
    fn a_wrong_type_is_not_repeated() {
        let (d, g) = shown::<Msg>(&frame(br#"{"count":"SYNTH-SECRET-TOKEN-12345"}"#));
        assert_quiet(&d, &g);
        assert_eq!(
            d,
            "malformed frame: a value has the wrong type (line 1, column 35; 36 bytes)"
        );
        // Also inside a protocol message (a tagged enum).
        let (d, g) = shown::<ToHost>(&frame(
            br#"{"type":"invoke","invocationId":"SYNTH-SECRET-ID-1","action":"a"}"#,
        ));
        assert_quiet(&d, &g);
    }

    #[test]
    fn an_unknown_field_is_not_repeated() {
        let (d, g) = shown::<Msg>(&frame(br#"{"SYNTH-SECRET-FIELD-67890":1}"#));
        assert_quiet(&d, &g);
        assert_eq!(
            d,
            "malformed frame: a field is not allowed (line 1, column 27; 30 bytes)"
        );
        let (d, g) = shown::<ToHost>(&frame(
            br#"{"type":"shutdown","SYNTH-SECRET-FIELD-2":"SYNTH-SECRET-VALUE-2"}"#,
        ));
        assert_quiet(&d, &g);
        // An unknown message type is an unknown variant.
        let (d, g) = shown::<ToHost>(&frame(br#"{"type":"SYNTH-SECRET-TYPE-3"}"#));
        assert_quiet(&d, &g);
        assert!(
            d.starts_with("malformed frame: a value is not one of the allowed ones"),
            "{d}"
        );
    }

    #[test]
    fn a_missing_field_is_reported_without_names() {
        let (d, g) = shown::<Msg>(&frame(br#"{}"#));
        assert_quiet(&d, &g);
        assert_eq!(
            d,
            "malformed frame: a field is missing (line 1, column 2; 2 bytes)"
        );
        let (d, g) = shown::<ToHost>(&frame(br#"{"type":"invoke","action":"SYNTH-SECRET-A"}"#));
        assert_quiet(&d, &g);
        assert!(d.starts_with("malformed frame: a field is missing"), "{d}");
    }

    #[test]
    fn invalid_json_is_not_repeated() {
        for body in [
            &br#"{"count": SYNTH-SECRET-BARE-1}"#[..],
            br#"SYNTH-SECRET-BARE-2"#,
            br#"{"count":1} SYNTH-SECRET-TRAILING-3"#,
            b"\xffSYNTH-SECRET-UTF8-4",
        ] {
            let (d, g) = shown::<Msg>(&frame(body));
            assert_quiet(&d, &g);
            assert!(
                d.starts_with("malformed frame: not valid JSON (line 1, column "),
                "{d}"
            );
        }
        let (d, _) = shown::<Msg>(&frame(br#"{"count": SYNTH-SECRET-BARE-1}"#));
        assert_eq!(
            d,
            "malformed frame: not valid JSON (line 1, column 11; 30 bytes)"
        );
    }

    #[test]
    fn truncated_frames_are_not_repeated() {
        // The JSON ends inside a complete frame.
        let (d, g) = shown::<Msg>(&frame(br#"{"count":"SYNTH-SECRET-CUT"#));
        assert_quiet(&d, &g);
        assert_eq!(
            d,
            "malformed frame: it ends too early (line 1, column 26; 26 bytes)"
        );
        // The frame ends before its length says.
        let mut cut = frame(br#"{"count":"SYNTH-SECRET-SHORT-1234567890"}"#);
        cut.truncate(20);
        let (d, g) = shown::<Msg>(&cut);
        assert_quiet(&d, &g);
        assert!(d.starts_with("i/o: "), "{d}");
    }

    #[test]
    fn oversize_frames_say_only_their_length() {
        let body = format!(r#"{{"count":"{SECRET}-BIG-{}"}}"#, "x".repeat(100));
        let bytes = frame(body.as_bytes());
        let e = read_frame::<_, Msg>(&mut bytes.as_slice(), 64).unwrap_err();
        let (d, g) = (e.to_string(), format!("{e:?}"));
        assert_quiet(&d, &g);
        assert_eq!(d, format!("frame of {} bytes exceeds 64", body.len()));
    }

    #[test]
    fn truncated_and_malformed_frames_fail() {
        let mut short = frame(br#"{"type":"shutdown"}"#);
        short.truncate(10);
        assert!(matches!(
            read_frame::<_, ToHost>(&mut short.as_slice(), 1024),
            Err(FrameError::Io(_))
        ));
        let partial_prefix = [0u8, 0];
        assert!(read_frame::<_, ToHost>(&mut partial_prefix.as_slice(), 1024).is_err());
        for body in [
            &b"not json"[..],
            b"{}",
            br#"{"type":"nope"}"#,
            b"\xff\xfe",
            b"",
        ] {
            let f = frame(body);
            assert!(
                matches!(
                    read_frame::<_, ToHost>(&mut f.as_slice(), 1024),
                    Err(FrameError::Malformed(_))
                ),
                "{body:?}"
            );
        }
    }
}
