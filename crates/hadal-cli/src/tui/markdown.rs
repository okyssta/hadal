//! Markdown as the transcript shows it. Small on purpose: no parser crate, one
//! row per source line except in tables, and whatever does not parse is left as
//! typed, because a reply is often half-written while it streams.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::palette;

/// The rows for `text` in a pane `width` columns wide, and how many of them
/// keep their height however much more text arrives.
pub fn render(text: &str, width: u16) -> (Vec<Line<'static>>, usize) {
    let source: Vec<String> = text
        .split('\n')
        .map(|line| line.trim_end_matches('\r').replace('\t', "    "))
        .collect();
    // The last line may still grow, and lines with `|` right above it may yet
    // become, or widen, a table.
    let mut open = source.len() - 1;
    while open > 0 && source[open - 1].contains('|') {
        open -= 1;
    }

    let mut out = Vec::new();
    let mut stable = 0;
    let mut fence: Option<String> = None;
    let mut i = 0;
    while i < source.len() {
        if i <= open {
            stable = out.len();
        }
        let line = source[i].as_str();
        let trimmed = line.trim_start();
        if let Some(marker) = &fence {
            let closes = trimmed.starts_with(marker.as_str())
                && trimmed.trim_end().chars().all(|c| marker.contains(c));
            if closes {
                fence = None;
                out.push(Line::from(faint("╰─")));
            } else {
                out.push(Line::from(vec![faint("│ "), Span::raw(line.to_string())]));
            }
        } else if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = Some(trimmed[..3].to_string());
            let language = trimmed.trim_start_matches(['`', '~']).trim();
            out.push(Line::from(faint(&format!("╭─ {language}"))));
        } else if let Some(used) = table(&source[i..], width, &mut out) {
            i += used;
            continue;
        } else {
            out.push(block(line, width));
        }
        i += 1;
    }
    (out, stable)
}

fn faint(text: &str) -> Span<'static> {
    Span::styled(text.to_string(), Style::default().fg(palette::FAINT))
}

/// A heading, list item, quote, rule or plain line.
fn block(line: &str, width: u16) -> Line<'static> {
    let trimmed = line.trim_start();
    let indent = " ".repeat(line.len() - trimmed.len());

    let hashes = trimmed.len() - trimmed.trim_start_matches('#').len();
    if let Some(title) = trimmed[hashes..].strip_prefix(' ') {
        if (1..=6).contains(&hashes) {
            let style = Style::default()
                .fg(palette::ACCENT)
                .add_modifier(Modifier::BOLD);
            return Line::from(inline(title.trim(), style));
        }
    }
    let ruled: String = trimmed.split_whitespace().collect();
    if ruled.len() >= 3
        && ['-', '*', '_']
            .iter()
            .any(|c| ruled.chars().all(|r| r == *c))
    {
        return Line::from(faint(&"─".repeat(usize::from(width.min(48)))));
    }
    if let Some(quote) = trimmed.strip_prefix('>') {
        let mut spans = vec![faint("▏ ")];
        spans.extend(inline(
            quote.trim_start(),
            Style::default().fg(palette::MUTED),
        ));
        return Line::from(spans);
    }
    if let Some(item) = ["- ", "* ", "+ "]
        .iter()
        .find_map(|mark| trimmed.strip_prefix(mark))
    {
        let (bullet, item) = if let Some(todo) = item.strip_prefix("[ ] ") {
            ("☐ ", todo)
        } else if let Some(done) = item.strip_prefix("[x] ") {
            ("☑ ", done)
        } else {
            ("• ", item)
        };
        let mut spans = vec![
            Span::raw(indent),
            Span::styled(bullet, Style::default().fg(palette::ACCENT)),
        ];
        spans.extend(inline(item, Style::default()));
        return Line::from(spans);
    }
    Line::from(inline(line, Style::default()))
}

/// Cells of a `| a | b |` row. A `|` in code or after `\` is text.
fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let mut cells = vec![String::new()];
    let (mut code, mut escaped) = (false, false);
    for c in line.chars() {
        if c == '|' && !code && !escaped {
            cells.push(String::new());
            continue;
        }
        code ^= c == '`' && !escaped;
        escaped = c == '\\' && !escaped;
        if let Some(cell) = cells.last_mut() {
            cell.push(c);
        }
    }
    // A closing `|` leaves an empty cell behind.
    if cells.len() > 1 && cells.last().is_some_and(|c| c.is_empty()) {
        cells.pop();
    }
    cells.iter().map(|c| c.trim().to_string()).collect()
}

/// Draws the table that starts `source`, if one does, and says how many source
/// lines it took.
fn table(source: &[String], width: u16, out: &mut Vec<Line<'static>>) -> Option<usize> {
    let [head, rule, rest @ ..] = source else {
        return None;
    };
    if !head.contains('|') || !rule.contains('|') {
        return None;
    }
    let rules = cells(rule);
    let columns = cells(head).len();
    let is_rule = |c: &String| {
        let dashes = c.trim_start_matches(':').trim_end_matches(':');
        !dashes.is_empty() && dashes.chars().all(|d| d == '-')
    };
    if rules.len() != columns || !rules.iter().all(is_rule) {
        return None;
    }
    let piped = head.trim_start().starts_with('|');
    let body = rest
        .iter()
        .take_while(|line| {
            if piped {
                line.trim_start().starts_with('|')
            } else {
                line.contains('|')
            }
        })
        .count();

    let rows: Vec<Vec<Vec<Span<'static>>>> = std::iter::once(head)
        .chain(&rest[..body])
        .enumerate()
        .map(|(n, line)| {
            let style = if n == 0 {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let mut row = cells(line);
            row.resize(columns, String::new());
            row.iter().map(|cell| inline(cell, style)).collect()
        })
        .collect();

    let room = usize::from(width).checked_sub(3 * (columns - 1))?;
    if room < 3 * columns {
        return None;
    }
    let natural: Vec<usize> = (0..columns)
        .map(|c| {
            let widest = rows.iter().map(|row| span_width(&row[c])).max();
            widest.unwrap_or(0).max(1)
        })
        .collect();
    // Too wide: the widest columns give way first and their cells wrap.
    let mut cap = room;
    while natural.iter().map(|w| (*w).min(cap)).sum::<usize>() > room {
        cap -= 1;
    }
    let widths: Vec<usize> = natural.iter().map(|w| (*w).min(cap)).collect();

    for (n, row) in rows.iter().enumerate() {
        let wrapped: Vec<_> = row
            .iter()
            .zip(&widths)
            .map(|(cell, w)| wrap(cell, *w))
            .collect();
        let height = wrapped.iter().map(Vec::len).max().unwrap_or(1);
        for k in 0..height {
            let mut spans = Vec::new();
            for (c, column) in wrapped.iter().enumerate() {
                if c > 0 {
                    spans.push(faint(" │ "));
                }
                let (cell, used) = column.get(k).cloned().unwrap_or_default();
                let gap = widths[c].saturating_sub(used);
                let left = match (rules[c].starts_with(':'), rules[c].ends_with(':')) {
                    (true, true) => gap / 2,
                    (false, true) => gap,
                    _ => 0,
                };
                spans.push(Span::raw(" ".repeat(left)));
                spans.extend(cell);
                spans.push(Span::raw(" ".repeat(gap - left)));
            }
            out.push(Line::from(spans));
        }
        if n == 0 {
            let rule: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
            out.push(Line::from(faint(&rule.join("─┼─"))));
        }
    }
    Some(2 + body)
}

fn span_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(Span::width).sum()
}

/// Word wrap that keeps each character's style. Returns every row and its width.
fn wrap(spans: &[Span<'static>], width: usize) -> Vec<(Vec<Span<'static>>, usize)> {
    let chars: Vec<(char, Style, usize)> = spans
        .iter()
        .flat_map(|span| {
            span.content.chars().map(|c| {
                let w = Span::raw(&*c.encode_utf8(&mut [0; 4])).width();
                (c, span.style, w)
            })
        })
        .collect();
    let mut out = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let (mut end, mut used) = (start, 0);
        while end < chars.len() && used + chars[end].2 <= width {
            used += chars[end].2;
            end += 1;
        }
        if end < chars.len() && chars[end].0 != ' ' {
            if let Some(space) = chars[start..end].iter().rposition(|c| c.0 == ' ') {
                if space > 0 {
                    end = start + space;
                }
            }
        }
        // A character wider than the column still has to go somewhere.
        end = end.max(start + 1);
        let mut row: Vec<Span<'static>> = Vec::new();
        for (c, style, _) in &chars[start..end] {
            match row.last_mut() {
                Some(last) if last.style == *style => last.content.to_mut().push(*c),
                _ => row.push(Span::styled(c.to_string(), *style)),
            }
        }
        out.push((row, chars[start..end].iter().map(|c| c.2).sum()));
        start = end;
        while start < chars.len() && chars[start].0 == ' ' {
            start += 1;
        }
    }
    out
}

/// Bold, italic, strikethrough, code and links within one line.
fn inline(text: &str, style: Style) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    spans(text, style, &mut out);
    out
}

fn spans(text: &str, style: Style, out: &mut Vec<Span<'static>>) {
    fn flush(plain: &mut String, style: Style, out: &mut Vec<Span<'static>>) {
        if !plain.is_empty() {
            out.push(Span::styled(std::mem::take(plain), style));
        }
    }
    let mut plain = String::new();
    let mut previous = None;
    let mut rest = text;
    'text: while let Some(c) = rest.chars().next() {
        if c == '\\' {
            if let Some(next) = rest[1..].chars().next() {
                if next.is_ascii_punctuation() {
                    plain.push(next);
                    previous = Some(next);
                    rest = &rest[2..];
                    continue;
                }
            }
        }
        if c == '`' {
            let ticks = rest.len() - rest.trim_start_matches('`').len();
            if let Some(end) = rest[ticks..].find(&rest[..ticks]) {
                flush(&mut plain, style, out);
                let code = rest[ticks..ticks + end].to_string();
                out.push(Span::styled(code, style.fg(palette::ACCENT)));
                rest = &rest[2 * ticks + end..];
                previous = Some('`');
                continue;
            }
            plain.push_str(&rest[..ticks]);
            previous = Some('`');
            rest = &rest[ticks..];
            continue;
        }
        if c == '[' {
            if let Some((label, url, used)) = link(rest) {
                flush(&mut plain, style, out);
                spans(label, style.add_modifier(Modifier::UNDERLINED), out);
                if url != label {
                    let url = format!(" ({url})");
                    out.push(Span::styled(url, Style::default().fg(palette::MUTED)));
                }
                rest = &rest[used..];
                previous = Some(')');
                continue;
            }
        }
        for (mark, modifier) in [
            ("**", Modifier::BOLD),
            ("__", Modifier::BOLD),
            ("~~", Modifier::CROSSED_OUT),
            ("*", Modifier::ITALIC),
            ("_", Modifier::ITALIC),
        ] {
            if let Some(inner) = enclosed(rest, mark, previous) {
                flush(&mut plain, style, out);
                spans(inner, style.add_modifier(modifier), out);
                rest = &rest[inner.len() + 2 * mark.len()..];
                previous = mark.chars().next();
                continue 'text;
            }
        }
        plain.push(c);
        previous = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    flush(&mut plain, style, out);
}

/// What `mark` … `mark` encloses at the start of `rest`. Globs (`*.rs`), names
/// (`snake_case`) and sums (`2 * 3`) are not emphasis.
fn enclosed<'a>(rest: &'a str, mark: &str, previous: Option<char>) -> Option<&'a str> {
    let body = rest.strip_prefix(mark)?;
    let symbol = mark.chars().next()?;
    let single = mark.len() == 1;
    let first = body.chars().next()?;
    if first.is_whitespace() || first == symbol {
        return None;
    }
    let in_word = previous.is_some_and(|p| p.is_alphanumeric() || p == symbol);
    if (single || symbol == '_') && in_word {
        return None;
    }
    if single && !(first.is_alphanumeric() || "\"'([`".contains(first)) {
        return None;
    }
    let mut from = 0;
    loop {
        let at = from + body[from..].find(mark)?;
        let before = body[..at].chars().next_back();
        let after = body[at + mark.len()..].chars().next();
        let closes = before.is_some_and(|b| !b.is_whitespace() && !(single && b == symbol))
            && !(single && after == Some(symbol))
            && !((single || symbol == '_') && after.is_some_and(char::is_alphanumeric));
        if closes {
            return Some(&body[..at]);
        }
        from = at + mark.len();
    }
}

/// `[label](url)` at the start of `rest`: both parts and the bytes they took.
fn link(rest: &str) -> Option<(&str, &str, usize)> {
    let middle = rest.find("](")?;
    let label = &rest[1..middle];
    let end = middle + 2 + rest[middle + 2..].find(')')?;
    let url = &rest[middle + 2..end];
    if label.contains('[') || url.is_empty() || url.contains(' ') {
        return None;
    }
    Some((label, url, end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str, width: u16) -> Vec<String> {
        render(text, width)
            .0
            .iter()
            .map(|line| {
                let row: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                row.trim_end().to_string()
            })
            .collect()
    }

    #[test]
    fn markers_become_styles() {
        let (rows, _) = render("# Title\nI have **subagent delegation** and `code`.", 80);
        assert_eq!(rows[0].spans[0].content, "Title");
        let bold = &rows[1].spans[1];
        assert_eq!(bold.content, "subagent delegation");
        assert!(bold.style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(rows[1].spans[3].content, "code");
        assert_eq!(
            plain("- one\n  * two\n> said", 80),
            ["• one", "  • two", "▏ said"]
        );
        assert_eq!(
            plain("see [docs](https://a.dev)", 80),
            ["see docs (https://a.dev)"]
        );
        assert_eq!(
            plain("```sh\nls **x**\n```", 80),
            ["╭─ sh", "│ ls **x**", "╰─"]
        );
    }

    #[test]
    fn code_names_and_sums_are_left_alone() {
        for text in [
            "match **/*.rs and src/*.ts plus lib/*.js",
            "call my_var_name and __init",
            "2 * 3 * 4 = 24",
            "an **unfinished reply",
            "a | b is a pipe",
        ] {
            assert_eq!(plain(text, 80), [text]);
        }
    }

    #[test]
    fn tables_line_up_and_fit_the_pane() {
        let table = "| Agent | Responsibility |\n|---|---|\n| Agent 1 | Frontend |\n| Me | Coordination, integration and verification |";
        assert_eq!(
            plain(table, 80)[..3],
            [
                "Agent   │ Responsibility",
                "────────┼───────────────────────────────────────────",
                "Agent 1 │ Frontend",
            ]
        );
        let narrow = plain(table, 30);
        assert!(narrow.len() > 4, "long cell did not wrap: {narrow:?}");
        for row in &narrow {
            assert!(Span::raw(row.as_str()).width() <= 30, "{row:?}");
        }
    }

    #[test]
    fn streaming_never_changes_a_row_counted_as_stable() {
        let reply = "Plan:\n\n| a | b |\n|---|---|\n| one | a much longer cell that will wrap |\n\n```rs\nlet x = 1;\n```\nDone **now**.";
        let width = 24;
        let heights = |text: &str| -> (Vec<usize>, usize) {
            let (rows, stable) = render(text, width);
            let heights = rows.iter().map(|r| r.width().div_ceil(24).max(1)).collect();
            (heights, stable)
        };
        for cut in 0..reply.len() {
            let (before, stable) = heights(&reply[..cut]);
            let (after, _) = heights(&reply[..cut + 1]);
            assert_eq!(before[..stable], after[..stable], "at byte {cut}");
        }
    }
}
