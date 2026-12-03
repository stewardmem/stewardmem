//! Bounded NDJSON line reassembly (rp8-replan W4): the frame layer under
//! the newline-delimited JSON wires (Ollama's `/api/chat`). The SSE parser's
//! counterpart: raw bytes in, in whatever chunks the transport yields;
//! complete lines out; a partial tail retained for the next feed.
//!
//! The bounds law (W-L3): no line may exceed [`MAX_NDJSON_LINE_BYTES`]
//! (the same 64 KiB the kernel's pump enforces on any unbroken run of
//! bytes). The parser enforces it on its own, so a caller that skips the
//! kernel's pump still cannot grow the buffer past the cap: an overflow is
//! a typed protocol error, and the parser stays failed after it (fail
//! closed: nothing after an overflow is read as a line).
//!
//! Line discipline: LF ends a line, a CR before it is dropped (CRLF
//! tolerated), a line that is blank after trimming ASCII whitespace is
//! skipped (keep-alives and trailing newlines), and the final line may
//! arrive without a terminator ([`NdjsonParser::finish`]). A line that is
//! not UTF-8 is a typed error, never a lossy decode.

use crate::stream::StreamError;

/// The per-line cap: 64 KiB, the kernel's `MAX_SSE_LINE_BYTES`.
pub const MAX_NDJSON_LINE_BYTES: usize = 64 * 1024;

/// The incremental NDJSON line parser.
#[derive(Debug)]
pub struct NdjsonParser {
    buf: Vec<u8>,
    /// Bytes of `buf` already scanned for a line break (no LF before it).
    scanned: usize,
    max_line_bytes: usize,
    failed: bool,
}

impl Default for NdjsonParser {
    fn default() -> Self {
        Self::new()
    }
}

impl NdjsonParser {
    /// A parser under the default cap.
    pub fn new() -> Self {
        Self::with_max_line_bytes(MAX_NDJSON_LINE_BYTES)
    }

    /// A parser under a caller-chosen cap (tests; a zero cap admits only
    /// blank lines).
    pub fn with_max_line_bytes(max_line_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            scanned: 0,
            max_line_bytes,
            failed: false,
        }
    }

    /// Feed bytes; return every complete non-blank line, trimmed. An
    /// over-long line (complete or still open) or a non-UTF-8 line is a
    /// typed error, and every later call fails the same way.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<String>, StreamError> {
        if self.failed {
            return Err(self.fail("the ndjson stream already failed"));
        }
        self.buf.extend_from_slice(bytes);
        let mut lines = Vec::new();
        let mut start = 0usize;
        let mut i = self.scanned;
        while i < self.buf.len() {
            if self.buf[i] == b'\n' {
                let line = self.take_line(start, i)?;
                if let Some(line) = line {
                    lines.push(line);
                }
                start = i + 1;
            }
            i += 1;
        }
        self.buf.drain(..start);
        self.scanned = self.buf.len();
        // The open tail is a line too: it may not outgrow the cap while it
        // waits for its terminator. A trailing CR may be the first half of
        // a CRLF split across feeds; it is not counted, as it is not in a
        // complete line.
        let open = self.buf.len() - usize::from(self.buf.last() == Some(&b'\r'));
        if open > self.max_line_bytes {
            return Err(self.fail("an ndjson line exceeds the line cap"));
        }
        Ok(lines)
    }

    /// The source ended: the unterminated final line, if any (trimmed,
    /// `None` when blank). The buffer is emptied.
    pub fn finish(&mut self) -> Result<Option<String>, StreamError> {
        if self.failed {
            return Err(self.fail("the ndjson stream already failed"));
        }
        let end = self.buf.len();
        let line = self.take_line(0, end)?;
        self.buf.clear();
        self.scanned = 0;
        Ok(line)
    }

    /// Whether a partial (unterminated, non-blank) line is buffered.
    pub fn has_partial_line(&self) -> bool {
        self.buf.iter().any(|b| !b.is_ascii_whitespace())
    }

    fn take_line(&mut self, start: usize, end: usize) -> Result<Option<String>, StreamError> {
        let mut end = end;
        if end > start && self.buf[end - 1] == b'\r' {
            end -= 1;
        }
        if end - start > self.max_line_bytes {
            return Err(self.fail("an ndjson line exceeds the line cap"));
        }
        let Ok(text) = std::str::from_utf8(&self.buf[start..end]) else {
            return Err(self.fail("an ndjson line is not UTF-8"));
        };
        let trimmed = text.trim_matches(|c: char| c.is_ascii_whitespace());
        if trimmed.is_empty() {
            return Ok(None);
        }
        Ok(Some(trimmed.to_string()))
    }

    fn fail(&mut self, why: &str) -> StreamError {
        self.failed = true;
        self.buf.clear();
        self.scanned = 0;
        StreamError::Protocol(why.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line discipline: LF and CRLF both end a line, blank lines are
    /// skipped, a line split across feeds is retained until complete, and
    /// the final unterminated line comes out of `finish`.
    #[test]
    fn pinned_ndjson_lines_reassemble_across_feeds() {
        let mut p = NdjsonParser::new();
        assert_eq!(
            p.feed(b"{\"a\":1}\n\n  \r\n{\"b\":").expect("feeds"),
            vec!["{\"a\":1}".to_string()]
        );
        assert!(p.has_partial_line());
        assert_eq!(
            p.feed(b"2}\r\n{\"c\":3}").expect("feeds"),
            vec!["{\"b\":2}".to_string()]
        );
        assert_eq!(p.finish().expect("finishes"), Some("{\"c\":3}".to_string()));
        assert!(!p.has_partial_line());
        assert_eq!(p.finish().expect("finishes"), None, "nothing left");

        let mut p = NdjsonParser::new();
        assert!(p.feed(b"  \n\t\r\n").expect("feeds").is_empty());
        assert_eq!(
            p.finish().expect("finishes"),
            None,
            "a blank tail is no line"
        );
    }

    /// The cap: a complete line one byte over is refused; an open tail over
    /// the cap is refused before its terminator arrives; a line exactly at
    /// the cap passes; the parser stays failed after a refusal.
    #[test]
    fn pinned_ndjson_line_cap_fails_closed_and_stays_failed() {
        let mut p = NdjsonParser::with_max_line_bytes(8);
        assert_eq!(
            p.feed(b"12345678\n").expect("at the cap"),
            vec!["12345678".to_string()]
        );
        assert_eq!(
            p.feed(b"12345678\r\n").expect("the CR is not counted"),
            vec!["12345678".to_string()]
        );
        assert!(matches!(
            p.feed(b"123456789\n"),
            Err(StreamError::Protocol(_))
        ));
        assert!(
            matches!(p.feed(b"{}\n"), Err(StreamError::Protocol(_))),
            "a failed parser reads nothing more"
        );
        assert!(matches!(p.finish(), Err(StreamError::Protocol(_))));

        let mut p = NdjsonParser::with_max_line_bytes(8);
        assert!(
            p.feed(b"12345678\r")
                .expect("a CR may be half a CRLF")
                .is_empty(),
            "the open CR is not counted"
        );
        assert_eq!(
            p.feed(b"\n").expect("completes"),
            vec!["12345678".to_string()]
        );

        let mut p = NdjsonParser::with_max_line_bytes(8);
        assert!(p.feed(b"1234").expect("under").is_empty());
        assert!(
            matches!(p.feed(b"56789"), Err(StreamError::Protocol(_))),
            "an open tail over the cap is refused without its terminator"
        );

        let mut p = NdjsonParser::new();
        let long = vec![b'x'; MAX_NDJSON_LINE_BYTES + 1];
        assert!(matches!(p.feed(&long), Err(StreamError::Protocol(_))));
    }

    /// A non-UTF-8 line is a typed error, never a lossy decode.
    #[test]
    fn pinned_ndjson_refuses_non_utf8() {
        let mut p = NdjsonParser::new();
        assert!(matches!(
            p.feed(b"{\"a\":\"\xff\"}\n"),
            Err(StreamError::Protocol(_))
        ));
        let mut p = NdjsonParser::new();
        assert!(p.feed(b"\xfe").expect("open tail").is_empty());
        assert!(matches!(p.finish(), Err(StreamError::Protocol(_))));
    }

    /// Seeded fuzz (xorshift64*, the stream.rs pattern): arbitrary bytes at
    /// arbitrary splits never panic, give the same outcome as one whole
    /// feed, and no returned line is ever longer than the cap or contains
    /// a line break.
    #[test]
    fn pinned_ndjson_parser_never_panics_on_arbitrary_bytes() {
        let mut state = 0x853C49E6748FEA9Bu64;
        let mut next = move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545F4914F6CDD1D)
        };
        let alphabet = b"{}\":,ab \r\n\t\xff\xc3\xa9";
        // The whole outcome of one input: its lines, or the error.
        fn outcome(p: &mut NdjsonParser, chunks: &[&[u8]]) -> Result<Vec<String>, StreamError> {
            let mut lines = Vec::new();
            for chunk in chunks {
                lines.extend(p.feed(chunk)?);
            }
            lines.extend(p.finish()?);
            Ok(lines)
        }
        for _ in 0..5_000 {
            let cap = (next() % 16) as usize;
            let n = (next() % 64) as usize;
            let bytes: Vec<u8> = (0..n)
                .map(|_| alphabet[(next() as usize) % alphabet.len()])
                .collect();
            let mut chunks: Vec<&[u8]> = Vec::new();
            let mut rest: &[u8] = &bytes;
            while !rest.is_empty() {
                let cut = 1 + (next() as usize) % rest.len();
                let (a, b) = rest.split_at(cut);
                chunks.push(a);
                rest = b;
            }
            let split = outcome(&mut NdjsonParser::with_max_line_bytes(cap), &chunks);
            let whole = outcome(&mut NdjsonParser::with_max_line_bytes(cap), &[&bytes]);
            // Chunk boundaries carry no meaning: the same bytes, the same
            // outcome, however they are split.
            assert_eq!(split.is_ok(), whole.is_ok(), "{bytes:?} split {chunks:?}");
            if let (Ok(split), Ok(whole)) = (&split, &whole) {
                assert_eq!(split, whole);
                for line in split {
                    assert!(line.len() <= cap && !line.contains('\n'), "{line:?}");
                }
            }
        }
    }
}
