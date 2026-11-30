//! The escape filter of terminal output (`docs/terminal.md`, "Escape
//! sequences").
//!
//! A program's output reaches a terminal widget in the app. Most escape
//! sequences only change what the widget draws (colours, the cursor,
//! erasing), and they pass. The string sequences can reach outside the
//! widget, so every one of them is removed, with its content, before the
//! output is kept or sent:
//!
//! - OSC, operating system commands (`ESC ]`): clipboard writes and reads
//!   (OSC 52), window and icon titles (OSC 0, 1, 2), hyperlinks (OSC 8),
//!   notifications (OSC 9, 777), the working folder (OSC 7), palette
//!   changes and queries (OSC 4, 10, 11, …).
//! - DCS, device control strings (`ESC P`): terminal queries and
//!   settings, sixel images, multiplexer pass-through.
//! - SOS, PM and APC (`ESC X`, `ESC ^`, `ESC _`): private strings that
//!   some terminals act on.
//!
//! Each also has an 8-bit C1 form; in UTF-8 output these are the two-byte
//! sequences `C2 90` (DCS), `C2 98` (SOS), `C2 9D` (OSC), `C2 9E` (PM) and
//! `C2 9F` (APC), removed in the same way. A string ends at BEL, at ST
//! (`ESC \` or `C2 9C`), at CAN or SUB, or at an `ESC` that starts the next
//! sequence. A string that never ends is dropped up to [`MAX_STRING`]
//! bytes; what follows is passed as text.
//!
//! The filter keeps its state between chunks, so a sequence split across
//! two reads is still recognised.

/// Bytes of one string sequence that are dropped before the filter gives
/// up on finding its end.
pub const MAX_STRING: usize = 64 * 1024;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;
/// The lead byte of the UTF-8 encoding of U+0080 to U+00BF, the C1 range.
const C1_LEAD: u8 = 0xc2;
/// ST, string terminator, as the second byte of its UTF-8 encoding.
const C1_ST: u8 = 0x9c;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum State {
    #[default]
    Text,
    /// After `ESC` in text.
    Escape,
    /// After `C2` in text.
    Lead,
    /// Inside a string sequence, dropping.
    Str,
    /// After `ESC` inside a string.
    StrEscape,
    /// After `C2` inside a string.
    StrLead,
}

/// The filter of one session's output.
#[derive(Debug, Default)]
pub struct EscapeFilter {
    state: State,
    /// Bytes dropped of the current string.
    dropped: usize,
}

impl EscapeFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Filters `input`, appending what passes to `out`.
    pub fn filter(&mut self, input: &[u8], out: &mut Vec<u8>) {
        for &byte in input {
            self.push(byte, out);
        }
    }

    fn push(&mut self, byte: u8, out: &mut Vec<u8>) {
        match self.state {
            State::Text => match byte {
                ESC => self.state = State::Escape,
                C1_LEAD => self.state = State::Lead,
                _ => out.push(byte),
            },
            State::Escape => {
                if introduces_string(byte) {
                    self.begin_string();
                } else {
                    out.push(ESC);
                    self.state = State::Text;
                    self.push(byte, out);
                }
            }
            State::Lead => {
                if c1_introduces_string(byte) {
                    self.begin_string();
                } else {
                    out.push(C1_LEAD);
                    self.state = State::Text;
                    self.push(byte, out);
                }
            }
            State::Str => match byte {
                BEL | CAN | SUB => self.state = State::Text,
                ESC => self.state = State::StrEscape,
                C1_LEAD => self.state = State::StrLead,
                _ => self.drop_byte(),
            },
            State::StrEscape => {
                if byte == b'\\' {
                    self.state = State::Text;
                } else {
                    // The ESC ends the string and starts what follows.
                    self.state = State::Escape;
                    self.push(byte, out);
                }
            }
            State::StrLead => {
                if byte == C1_ST {
                    self.state = State::Text;
                } else {
                    self.state = State::Str;
                    self.drop_byte();
                }
            }
        }
    }

    fn begin_string(&mut self) {
        self.state = State::Str;
        self.dropped = 0;
    }

    fn drop_byte(&mut self) {
        self.dropped += 1;
        if self.dropped >= MAX_STRING {
            self.state = State::Text;
        }
    }
}

/// `ESC ]` (OSC), `ESC P` (DCS), `ESC X` (SOS), `ESC ^` (PM), `ESC _` (APC).
fn introduces_string(byte: u8) -> bool {
    matches!(byte, b']' | b'P' | b'X' | b'^' | b'_')
}

/// The same as C1 controls, the second byte of their UTF-8 encoding.
fn c1_introduces_string(byte: u8) -> bool {
    matches!(byte, 0x90 | 0x98 | 0x9d | 0x9e | 0x9f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&[u8]]) -> Vec<u8> {
        let mut filter = EscapeFilter::new();
        let mut out = Vec::new();
        for chunk in chunks {
            filter.filter(chunk, &mut out);
        }
        out
    }

    #[test]
    fn text_colours_and_cursor_moves_pass() {
        let input = "zażółć \x1b[31mred\x1b[0m\x1b[2J\x1b[H\r\n\x1b(B\x1b7\x1b8".as_bytes();
        assert_eq!(run(&[input]), input);
    }

    #[test]
    fn clipboard_titles_and_hyperlinks_are_removed() {
        let cases: &[(&[u8], &[u8])] = &[
            (b"a\x1b]52;c;aGVsbG8=\x07b", b"ab"),
            (b"a\x1b]0;evil title\x1b\\b", b"ab"),
            (b"a\x1b]2;title\x07b", b"ab"),
            (
                b"\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\",
                b"link",
            ),
            (b"a\x1bPq#0;2;0;0;0\x1b\\b", b"ab"),
            (b"a\x1b_apc\x1b\\b", b"ab"),
            (b"a\x1b^pm\x07b", b"ab"),
            (b"a\x1bXsos\x07b", b"ab"),
            (b"a\x1b]7;file:///etc\x07b", b"ab"),
            (b"a\x1b]9;notify\x07b", b"ab"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                run(&[input]),
                *expected,
                "{}",
                String::from_utf8_lossy(input)
            );
        }
    }

    #[test]
    fn eight_bit_forms_are_removed_and_other_c2_characters_kept() {
        // C2 9D = U+009D (OSC), ended by C2 9C (ST).
        assert_eq!(run(&[b"a\xc2\x9d52;c;eA==\xc2\x9cb"]), b"ab");
        assert_eq!(run(&[b"a\xc2\x90dcs\x07b"]), b"ab");
        // U+00A0 and U+00B5 are ordinary characters.
        assert_eq!(run(&["a\u{a0}µb".as_bytes()]), "a\u{a0}µb".as_bytes());
    }

    #[test]
    fn sequences_split_across_reads_are_recognised() {
        let input: &[u8] = b"x\x1b]52;c;aGVsbG8=\x1b\\y\x1b[1mz";
        for split in 0..input.len() {
            let (a, b) = input.split_at(split);
            assert_eq!(run(&[a, b]), b"xy\x1b[1mz", "split at {split}");
        }
    }

    #[test]
    fn an_escape_inside_a_string_ends_it_and_starts_the_next_sequence() {
        assert_eq!(run(&[b"\x1b]0;t\x1b[31mred"]), b"\x1b[31mred");
        assert_eq!(run(&[b"\x1b]0;t\x1b]52;c;x\x07ok"]), b"ok");
    }

    #[test]
    fn cancel_ends_a_string() {
        assert_eq!(run(&[b"\x1b]0;t\x18after"]), b"after");
    }

    #[test]
    fn a_string_that_never_ends_is_dropped_up_to_the_limit() {
        let mut input = b"\x1b]52;c;".to_vec();
        input.extend(std::iter::repeat_n(b'A', MAX_STRING + 10));
        let out = run(&[&input]);
        assert!(out.len() <= 16, "{} bytes passed", out.len());
    }
}
