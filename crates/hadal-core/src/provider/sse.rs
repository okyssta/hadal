//! Incremental Server-Sent Events decoder.
//!
//! Providers emit `data:` lines separated by blank lines. Chunks can split anywhere,
//! including inside a UTF-8 code point, so buffering happens on bytes and is only
//! decoded once a complete event is available.

#[derive(Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        loop {
            let Some((end, sep_len)) = find_separator(&self.buf) else {
                break;
            };
            let raw = self.buf[..end].to_vec();
            self.buf.drain(..end + sep_len);
            if let Some(ev) = parse_event(&raw) {
                out.push(ev);
            }
        }
        out
    }

    /// Flush a trailing event that was not followed by a blank line.
    pub fn finish(&mut self) -> Option<SseEvent> {
        if self.buf.is_empty() {
            return None;
        }
        let raw = std::mem::take(&mut self.buf);
        parse_event(&raw)
    }
}

fn find_separator(buf: &[u8]) -> Option<(usize, usize)> {
    for i in 0..buf.len() {
        if buf[i] == b'\n' {
            if i + 1 < buf.len() && buf[i + 1] == b'\n' {
                return Some((i, 2));
            }
            if i + 2 < buf.len() && buf[i + 1] == b'\r' && buf[i + 2] == b'\n' {
                return Some((i, 3));
            }
        }
    }
    None
}

fn parse_event(raw: &[u8]) -> Option<SseEvent> {
    let text = String::from_utf8_lossy(raw);
    let mut event = None;
    let mut data_lines: Vec<&str> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(v) = line.strip_prefix("event:") {
            event = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("data:") {
            data_lines.push(v.strip_prefix(' ').unwrap_or(v));
        }
    }
    if data_lines.is_empty() {
        return None;
    }
    Some(SseEvent {
        event,
        data: data_lines.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_parses_an_unterminated_tail() {
        let mut d = SseDecoder::new();
        assert!(d.push(b"event: tail\ndata: {\"a\":1}").is_empty());
        let ev = d.finish().expect("tail event");
        assert_eq!(ev.event.as_deref(), Some("tail"));
        assert_eq!(ev.data, "{\"a\":1}");
        assert!(d.finish().is_none());
    }

    #[test]
    fn splits_across_chunks() {
        let mut d = SseDecoder::new();
        assert!(d.push(b"data: {\"a\":").is_empty());
        let ev = d.push(b"1}\n\n");
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].data, "{\"a\":1}");
    }

    #[test]
    fn handles_crlf_and_comments() {
        let mut d = SseDecoder::new();
        let ev = d.push(b": keepalive\r\nevent: ping\r\ndata: hi\r\n\r\n");
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].event.as_deref(), Some("ping"));
        assert_eq!(ev[0].data, "hi");
    }

    #[test]
    fn handles_multiline_data() {
        let mut d = SseDecoder::new();
        let ev = d.push(b"data: a\ndata: b\n\n");
        assert_eq!(ev[0].data, "a\nb");
    }

    #[test]
    fn every_split_point_reassembles_utf8_events() {
        let payload = "event: one\ndata: héllo 🐟\n\nevent: two\ndata: {\"ok\":true}\n\n";
        let bytes = payload.as_bytes();
        for split in 0..=bytes.len() {
            let mut d = SseDecoder::new();
            let mut events = d.push(&bytes[..split]);
            events.extend(d.push(&bytes[split..]));
            assert_eq!(events.len(), 2, "split {split}");
            assert_eq!(events[0].event.as_deref(), Some("one"));
            assert_eq!(events[0].data, "héllo 🐟");
            assert_eq!(events[1].event.as_deref(), Some("two"));
            assert_eq!(events[1].data, "{\"ok\":true}");
        }
    }

    #[test]
    fn byte_at_a_time_handles_multibyte_codepoints() {
        let payload = "data: 日本語\n\ndata: ok\n\n";
        let mut d = SseDecoder::new();
        let mut events = Vec::new();
        for b in payload.as_bytes() {
            events.extend(d.push(std::slice::from_ref(b)));
        }
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].data, "日本語");
        assert_eq!(events[1].data, "ok");
    }
}
