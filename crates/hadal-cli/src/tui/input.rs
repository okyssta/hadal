//! The message box: telling a paste from typing, wrapping its text, and
//! bringing back earlier messages.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::text::Span;

/// Keys closer together than this were not typed by hand.
const BURST: Duration = Duration::from_millis(40);
/// How long the rest of a paste may take to arrive.
const REST: Duration = Duration::from_millis(15);

/// The Windows console delivers a paste as ordinary key presses, so an Enter
/// inside one looks like the user sending the message. What gives a paste away
/// is its speed.
#[derive(Default)]
pub(super) struct Paste {
    last: Option<Instant>,
    /// The latest key came right after the one before it.
    burst: bool,
    /// A line break has already been taken as part of this burst.
    lines: bool,
}

impl Paste {
    /// Note a key press.
    pub(super) fn key(&mut self) {
        let now = Instant::now();
        self.burst = self.last.is_some_and(|last| now - last < BURST);
        self.lines &= self.burst;
        self.last = Some(now);
    }

    /// Whether the Enter just noted belongs to a paste. Events read to find out
    /// are left in `ahead`.
    pub(super) fn goes_on(&mut self, ahead: &mut VecDeque<Event>) -> std::io::Result<bool> {
        if !self.burst {
            return Ok(false);
        }
        // The line break that ends a paste of several lines has nothing after it.
        let more = self.lines || key_follows(ahead)?;
        self.lines |= more;
        self.last = Some(Instant::now());
        Ok(more)
    }
}

fn key_follows(ahead: &mut VecDeque<Event>) -> std::io::Result<bool> {
    let pressed = |ev: &Event| matches!(ev, Event::Key(key) if key.kind != KeyEventKind::Release);
    if ahead.iter().any(pressed) {
        return Ok(true);
    }
    let until = Instant::now() + REST;
    while event::poll(until.saturating_duration_since(Instant::now()))? {
        let ev = event::read()?;
        let found = pressed(&ev);
        ahead.push_back(ev);
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Pasted text as the keys that would type it. Its line breaks are kept only
/// where a message is being written.
pub(super) fn typed(text: &str, multiline: bool) -> Vec<Event> {
    text.replace("\r\n", "\n")
        .chars()
        .filter_map(|c| match c {
            '\n' | '\r' if multiline => Some(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)),
            '\t' => Some(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE)),
            c if c.is_control() => None,
            c => Some(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)),
        })
        .map(Event::Key)
        .collect()
}

/// Earlier messages brought back with the arrow keys.
#[derive(Default)]
pub(super) struct Recall {
    /// Newest first.
    pub(super) prompts: Vec<String>,
    /// The one in the box, until it is edited.
    pub(super) at: Option<usize>,
    /// What was in the box before.
    draft: String,
}

impl Recall {
    /// Start from the newest of `prompts`, keeping what is in the box.
    pub(super) fn begin(&mut self, mut prompts: Vec<String>, draft: &str) {
        prompts.dedup();
        self.prompts = prompts;
        self.draft = draft.to_string();
    }

    pub(super) fn older(&mut self) -> Option<String> {
        let next = self.at.map_or(0, |at| at + 1);
        let prompt = self.prompts.get(next)?.clone();
        self.at = Some(next);
        Some(prompt)
    }

    /// The next newer message, then what was in the box before.
    pub(super) fn newer(&mut self) -> Option<String> {
        let at = self.at?;
        self.at = at.checked_sub(1);
        Some(match self.at {
            Some(at) => self.prompts[at].clone(),
            None => std::mem::take(&mut self.draft),
        })
    }
}

/// Room for text in a box this wide, beside its border and prompt.
pub(super) fn text_width(area: u16) -> usize {
    (area as usize).saturating_sub(4).max(8)
}

/// One row of the box.
pub(super) struct Row {
    pub(super) text: String,
    /// Index of its first character in the message.
    pub(super) start: usize,
}

fn cells(c: char) -> usize {
    Span::raw(c.to_string()).width()
}

/// Break a message into rows of at most `width` cells.
pub(super) fn wrap(message: &str, width: usize) -> Vec<Row> {
    let mut rows = vec![Row {
        text: String::new(),
        start: 0,
    }];
    let mut used = 0;
    for (i, c) in message.chars().enumerate() {
        let wide = cells(c);
        if c == '\n' || used + wide > width {
            rows.push(Row {
                text: String::new(),
                start: if c == '\n' { i + 1 } else { i },
            });
            used = 0;
        }
        if c != '\n' {
            rows.last_mut().expect("one row").text.push(c);
            used += wide;
        }
    }
    rows
}

/// Row and cell of the cursor, given as a character index.
pub(super) fn cursor(rows: &[Row], at: usize) -> (usize, usize) {
    let row = rows.iter().rposition(|r| r.start <= at).unwrap_or(0);
    let before = rows[row].text.chars().take(at - rows[row].start);
    (row, before.map(cells).sum())
}

/// The cursor one row up or down in the same column, if there is such a row.
pub(super) fn step(rows: &[Row], at: usize, up: bool) -> Option<usize> {
    let (row, col) = cursor(rows, at);
    let to = rows.get(if up { row.checked_sub(1)? } else { row + 1 })?;
    let mut used = 0;
    let before = to.text.chars().take_while(|c| {
        used += cells(*c);
        used <= col
    });
    Some(to.start + before.count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_wraps_by_line_and_width_and_finds_the_cursor() {
        let rows = wrap("ab\n\nabcdefghij漢字", 8);
        let text: Vec<_> = rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(text, ["ab", "", "abcdefgh", "ij漢字"]);
        assert_eq!(cursor(&rows, 0), (0, 0));
        assert_eq!(cursor(&rows, 2), (0, 2));
        assert_eq!(cursor(&rows, 3), (1, 0));
        assert_eq!(cursor(&rows, 4), (2, 0));
        assert_eq!(cursor(&rows, 12), (3, 0));
        assert_eq!(cursor(&rows, 16), (3, 6));
        assert_eq!(cursor(&wrap("", 8), 0), (0, 0));
    }

    #[test]
    fn the_cursor_moves_between_rows() {
        let rows = wrap("abcd\nx\nefgh", 8);
        assert_eq!(step(&rows, 3, true), None);
        assert_eq!(step(&rows, 3, false), Some(6), "a shorter row: its end");
        assert_eq!(step(&rows, 6, false), Some(8));
        assert_eq!(step(&rows, 10, false), None);
    }

    #[test]
    fn earlier_messages_come_back_and_the_draft_returns() {
        let mut recall = Recall::default();
        let prompts = ["new", "new", "old"].map(String::from).to_vec();
        recall.begin(prompts, "draft");
        assert_eq!(recall.newer(), None);
        assert_eq!(recall.older().as_deref(), Some("new"));
        assert_eq!(recall.older().as_deref(), Some("old"));
        assert_eq!(recall.older(), None);
        assert_eq!(recall.newer().as_deref(), Some("new"));
        assert_eq!(recall.newer().as_deref(), Some("draft"));
        assert_eq!(recall.newer(), None);
    }

    #[test]
    fn a_paste_is_a_burst_with_a_line_break_inside() {
        let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let mut paste = Paste::default();
        // Enter pressed by hand, whatever else is waiting.
        paste.key();
        let mut ahead = VecDeque::from([press(KeyCode::Char('x'))]);
        assert!(!paste.goes_on(&mut ahead).unwrap());
        // Enter in the middle of a burst, then the one that ends it.
        paste.key();
        assert!(paste.goes_on(&mut ahead).unwrap());
        ahead.clear();
        paste.key();
        assert!(paste.goes_on(&mut ahead).unwrap());
        // Once the burst is over Enter sends again.
        std::thread::sleep(BURST * 2);
        paste.key();
        assert!(!paste.goes_on(&mut ahead).unwrap());
    }

    #[test]
    fn pasted_text_keeps_its_lines_only_in_a_message() {
        let keys = |multiline| -> Vec<(KeyCode, bool)> {
            typed("a\r\nb\x1b", multiline)
                .into_iter()
                .map(|ev| match ev {
                    Event::Key(k) => (k.code, k.modifiers.contains(KeyModifiers::SHIFT)),
                    _ => unreachable!(),
                })
                .collect()
        };
        let (a, b) = ((KeyCode::Char('a'), false), (KeyCode::Char('b'), false));
        assert_eq!(keys(true), [a, (KeyCode::Enter, true), b]);
        assert_eq!(keys(false), [a, b]);
    }
}
