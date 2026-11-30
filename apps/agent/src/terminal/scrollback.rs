//! A session's kept output: the last [`MAX_SCROLLBACK`] bytes, addressed by
//! their offset since the session started, so a connection can read on
//! from where it is and see when output it did not read was dropped.

use std::collections::VecDeque;

use deckpilot_ipc::terminal::MAX_SCROLLBACK;

/// How far past the cut the scrollback looks for a line end to start at,
/// so a window that attaches later starts on a line of its own rather than
/// inside an escape sequence or a character.
const ALIGN_WINDOW: usize = 4096;

#[derive(Debug)]
pub struct Scrollback {
    bytes: VecDeque<u8>,
    /// Offset of `bytes[0]`.
    start: u64,
    capacity: usize,
}

impl Default for Scrollback {
    fn default() -> Self {
        Self::with_capacity(MAX_SCROLLBACK)
    }
}

impl Scrollback {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            bytes: VecDeque::new(),
            start: 0,
            capacity,
        }
    }

    /// Offset of the oldest kept byte.
    pub fn start(&self) -> u64 {
        self.start
    }

    /// Offset after the newest byte: every byte the session wrote.
    pub fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }

    pub fn append(&mut self, data: &[u8]) {
        self.bytes.extend(data);
        if self.bytes.len() > self.capacity {
            let mut cut = self.bytes.len() - self.capacity;
            // Start after a line end close past the cut, when there is one.
            if let Some(newline) = self
                .bytes
                .range(cut..(cut + ALIGN_WINDOW).min(self.bytes.len()))
                .position(|&b| b == b'\n')
            {
                cut += newline + 1;
            }
            self.bytes.drain(..cut);
            self.start += cut as u64;
        }
    }

    /// At most `max` bytes from `from`, or from the oldest kept byte when
    /// `from` was dropped: the offset they start at, and the bytes. Empty
    /// at the end.
    pub fn read(&self, from: u64, max: usize) -> (u64, Vec<u8>) {
        let from = from.max(self.start);
        if from >= self.end() {
            return (self.end(), Vec::new());
        }
        let skip = usize::try_from(from - self.start).unwrap_or(usize::MAX);
        let bytes = self.bytes.range(skip..).take(max).copied().collect();
        (from, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_go_on_from_an_offset() {
        let mut scrollback = Scrollback::with_capacity(100);
        scrollback.append(b"hello ");
        scrollback.append(b"world");
        assert_eq!(scrollback.read(0, 5), (0, b"hello".to_vec()));
        assert_eq!(scrollback.read(5, 100), (5, b" world".to_vec()));
        assert_eq!(scrollback.read(11, 100), (11, Vec::new()));
        assert_eq!(scrollback.end(), 11);
    }

    #[test]
    fn memory_is_bounded_and_dropped_output_is_skipped() {
        let mut scrollback = Scrollback::with_capacity(64);
        for _ in 0..1000 {
            scrollback.append(&[b'x'; 33]);
        }
        assert!(scrollback.bytes.len() <= 64);
        assert_eq!(scrollback.end(), 33_000);
        let (offset, bytes) = scrollback.read(0, 1000);
        assert_eq!(offset, scrollback.start());
        assert!(offset > 0);
        assert_eq!(offset + bytes.len() as u64, 33_000);
    }

    #[test]
    fn the_kept_output_starts_on_a_line() {
        let mut scrollback = Scrollback::with_capacity(16);
        scrollback.append(b"0123456789\nabcdef\nghij");
        let (_, bytes) = scrollback.read(0, 100);
        assert_eq!(bytes, b"abcdef\nghij");
    }
}
