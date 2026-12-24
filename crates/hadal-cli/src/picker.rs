//! One typed picker used by /models, /connect, the custom endpoint wizard and
//! /settings. Drawing, hit testing and Enter all read the same visible row map,
//! so headings can never be selected and a click can never pick a hidden row.
//!
//! Geometry follows the ships-with design: 60 columns below 100, otherwise 88,
//! capped at W-2; panel starts at floor(H/4) and grows down, height
//! floor(H/2)+1. Text cells reserve 4 on the left and 4 on the right. In 16
//! colours the selection is reverse video rather than colour alone.

use crate::palette;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    widgets::Clear,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// A group heading. Never selectable.
    Heading,
    /// A selectable row.
    Item,
    /// A non-selectable note / empty state.
    Note,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub kind: RowKind,
    /// Left text, e.g. display name or provider ID.
    pub label: String,
    /// Right-aligned muted text, e.g. provider or context window.
    pub detail: String,
    /// The exact IDs this row commits. Headings have none.
    pub route: Option<(String, String)>,
    /// The session's current choice.
    pub current: bool,
    /// Starred favourite.
    pub starred: bool,
    /// Disabled rows are drawn muted and skipped by the keyboard.
    pub enabled: bool,
}

impl Row {
    pub fn heading(label: impl Into<String>) -> Self {
        Self {
            kind: RowKind::Heading,
            label: label.into(),
            detail: String::new(),
            route: None,
            current: false,
            starred: false,
            enabled: false,
        }
    }

    pub fn note(label: impl Into<String>) -> Self {
        Self {
            kind: RowKind::Note,
            label: label.into(),
            detail: String::new(),
            route: None,
            current: false,
            starred: false,
            enabled: false,
        }
    }

    pub fn item(
        label: impl Into<String>,
        detail: impl Into<String>,
        route: (String, String),
        current: bool,
    ) -> Self {
        Self {
            kind: RowKind::Item,
            label: label.into(),
            detail: detail.into(),
            route: Some(route),
            current,
            starred: false,
            enabled: true,
        }
    }

    pub fn selectable(&self) -> bool {
        self.kind == RowKind::Item && self.enabled
    }
}

/// Accent used for titles, group headings and the search cursor.
pub fn accent() -> Style {
    Style::default()
        .fg(palette::ACCENT)
        .add_modifier(Modifier::BOLD)
}

/// Muted text: rules and right-hand detail columns.
pub fn dim() -> Style {
    Style::default().fg(palette::MUTED)
}

/// Draw an opaque panel with a visible one-cell border and the title embedded
/// in the top edge. Used by every dialog so no heading floats on the
/// transcript with no frame around it.
pub fn frame_panel(frame: &mut ratatui::Frame<'_>, panel: Rect, title: &str) {
    if panel.width < 2 || panel.height < 2 {
        return;
    }
    let x0 = panel.x;
    let x1 = panel.x + panel.width - 1;
    let y0 = panel.y;
    let y1 = panel.y + panel.height - 1;
    let buf = frame.buffer_mut();
    let border = Style::default().fg(palette::BORDER);
    buf[(x0, y0)].set_symbol("┌").set_style(border);
    buf[(x1, y0)].set_symbol("┐").set_style(border);
    buf[(x0, y1)].set_symbol("└").set_style(border);
    buf[(x1, y1)].set_symbol("┘").set_style(border);
    for x in x0 + 1..x1 {
        buf[(x, y0)].set_symbol("─").set_style(border);
        buf[(x, y1)].set_symbol("─").set_style(border);
    }
    for y in y0 + 1..y1 {
        buf[(x0, y)].set_symbol("│").set_style(border);
        buf[(x1, y)].set_symbol("│").set_style(border);
    }
    // `┌─ Title ─────────┐`: readable even when the terminal has one colour.
    let inner = panel.width.saturating_sub(4) as usize;
    let label = truncate(title, inner.max(1));
    let start = x0 + 2;
    // divider after the corner
    buf[(x0 + 1, y0)].set_symbol("─").set_style(border);
    for (i, ch) in label.chars().enumerate() {
        let x = start + 1 + i as u16;
        if x < x1 {
            buf[(x, y0)].set_symbol(&ch.to_string()).set_style(accent());
        }
    }
    let after = start + 1 + label.chars().count() as u16 + 1;
    for x in after..x1 {
        buf[(x, y0)].set_symbol("─").set_style(border);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    pub panel: Rect,
    pub inner: Rect,
    /// First list row (absolute Y).
    pub list_top: u16,
    /// How many list rows fit.
    pub list_height: usize,
    /// Last row that may render a detail line.
    pub detail_y: u16,
}

/// Move a dialog up so that, where there is room, it clears the input box and
/// status lines at the bottom of the screen.
pub fn above_editor(area: Rect, y: u16, h: u16) -> u16 {
    y.min(area.y + area.height.saturating_sub(h + 5))
        .max(area.y)
}

pub fn geometry(area: Rect) -> Geometry {
    let w = if area.width < 100 { 60 } else { 88 }
        .min(area.width.saturating_sub(2))
        .max(1);
    let h = (area.height / 2 + 1)
        .min(area.height.saturating_sub(1))
        .max(3);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = above_editor(area, area.y + area.height / 4, h);
    let panel = Rect {
        x,
        y,
        width: w,
        height: h,
    };
    let inner = Rect {
        x: panel.x + 4,
        y: panel.y,
        width: panel.width.saturating_sub(8),
        height: panel.height,
    };
    let list_height = (area.height / 2).saturating_sub(6).max(1) as usize;
    let list_top = panel.y + 3;
    let detail_y = panel.y + list_height as u16 + 3;
    Geometry {
        panel,
        inner,
        list_top,
        list_height,
        detail_y,
    }
}

#[derive(Debug, Clone)]
pub struct View<'a> {
    pub title: &'a str,
    /// Focused search field. The caller owns the cursor.
    pub query: &'a str,
    pub placeholder: &'a str,
    pub rows: &'a [Row],
    /// Selected row index into `rows`. Always points at a selectable row or 0.
    pub index: usize,
    pub scroll: usize,
    pub detail: &'a str,
    pub footer: &'a [&'a str],
    pub error: Option<&'a str>,
}

/// Draw the picker and return a hit rect for every row index (`None` for
/// headings/notes/really hidden rows).
pub fn draw(frame: &mut ratatui::Frame<'_>, area: Rect, view: &View<'_>) -> Vec<Option<Rect>> {
    let geo = geometry(area);
    let mut hits = vec![None; view.rows.len()];
    frame.render_widget(Clear, geo.panel);
    // Opaque panel: blank every cell so the transcript behind never bleeds.
    let buf: &mut Buffer = frame.buffer_mut();
    for y in geo.panel.y..geo.panel.y + geo.panel.height {
        for x in geo.panel.x..geo.panel.x + geo.panel.width {
            let cell = &mut buf[(x, y)];
            cell.set_symbol(" ");
            cell.set_style(Style::default());
        }
    }

    let left_pad = 4u16;
    let text_w = geo.inner.width;
    // Row 0 top border (title lives in it), row 1 padding, row 2 search.
    let search_y = geo.panel.y + 2;
    let esc = "[esc]";
    if search_y < geo.panel.y + geo.panel.height {
        let esc_x = geo.panel.x + geo.panel.width.saturating_sub(left_pad + esc.len() as u16);
        put_styled(frame, esc_x, search_y, esc, esc.len() as u16, dim());
        let field = geo.panel.x + left_pad;
        let field_w = geo
            .panel
            .width
            .saturating_sub(left_pad * 2 + esc.len() as u16 + 2);
        let cursor = Style::default()
            .fg(palette::ACCENT)
            .add_modifier(Modifier::BOLD);
        let end = put_styled(frame, field, search_y, "› ", 2, cursor);
        if view.query.is_empty() {
            let e = put_styled(
                frame,
                end,
                search_y,
                view.placeholder,
                field_w.saturating_sub(2),
                Style::default()
                    .fg(palette::MUTED)
                    .add_modifier(Modifier::ITALIC),
            );
            put_styled(frame, e, search_y, "▌", 1, cursor);
        } else {
            // Scroll the focused query horizontally: keep the tail visible.
            let q = view.query;
            let room = field_w.saturating_sub(3) as usize;
            let shown: String = if q.chars().count() > room {
                q.chars().skip(q.chars().count() - room).collect()
            } else {
                q.to_string()
            };
            let e = put_styled(
                frame,
                end,
                search_y,
                &shown,
                room as u16,
                Style::default()
                    .fg(palette::TEXT)
                    .add_modifier(Modifier::BOLD),
            );
            put_styled(frame, e, search_y, "▌", 1, cursor);
        }
    }

    // List rows. A blank line separates groups so headings never collide with
    // the row above; headings themselves are uppercase and carry a rule.
    let rows = view.rows;
    let selected = view.index.min(rows.len().saturating_sub(1));
    let mut scroll = view.scroll.min(selected);
    if selected >= scroll + geo.list_height {
        scroll = selected + 1 - geo.list_height;
    }
    let mut drawn = 0usize;
    let mut prev_heading = false;
    for (i, row) in rows.iter().enumerate().skip(scroll) {
        if row.kind == RowKind::Heading && drawn > 0 && !prev_heading {
            drawn += 1;
        }
        if drawn >= geo.list_height {
            break;
        }
        let y = geo.list_top + drawn as u16;
        if y >= geo.detail_y {
            break;
        }
        drawn += 1;
        prev_heading = row.kind == RowKind::Heading;
        match row.kind {
            RowKind::Heading => {
                let label = row.label.to_uppercase();
                let end = put_styled(frame, geo.inner.x, y, &label, text_w, accent());
                let rule_x = (end + 1).min(geo.inner.x + text_w);
                let buf = frame.buffer_mut();
                for x in rule_x..geo.inner.x + text_w {
                    buf[(x, y)].set_symbol("─").set_style(dim());
                }
            }
            RowKind::Note => {
                put_styled(
                    frame,
                    geo.inner.x,
                    y,
                    &row.label,
                    text_w,
                    dim().add_modifier(Modifier::ITALIC),
                );
            }
            RowKind::Item => {
                let is_sel = i == selected;
                let bar = if is_sel { "┃" } else { " " };
                let mark = if row.current {
                    "▪"
                } else if row.starred {
                    "★"
                } else {
                    " "
                };
                let left = format!("{bar}  {mark} {}", row.label);
                let detail_w = row.detail.chars().count() as u16;
                let left_w = text_w.saturating_sub(detail_w + 1);
                let left_txt = truncate(&left, left_w as usize);
                if is_sel {
                    // Full-width reverse bar: one style, so no colour is lost.
                    let pad = left_w.saturating_sub(left_txt.chars().count() as u16);
                    let line = format!("{left_txt}{}{}", " ".repeat(pad as usize), row.detail);
                    let line = truncate(&line, text_w as usize);
                    let style = Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
                    let buf = frame.buffer_mut();
                    for (j, ch) in line.chars().enumerate() {
                        let x = geo.inner.x + j as u16;
                        if x < geo.inner.x + text_w {
                            let cell = &mut buf[(x, y)];
                            cell.set_symbol(&ch.to_string());
                            cell.set_style(style);
                        }
                    }
                } else {
                    let style = if row.current {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else if row.enabled {
                        Style::default()
                    } else {
                        Style::default().add_modifier(Modifier::DIM)
                    };
                    put_styled(frame, geo.inner.x, y, &left_txt, left_w, style);
                    if !row.detail.is_empty() {
                        let dx = geo.inner.x.saturating_add(text_w.saturating_sub(detail_w));
                        put_styled(frame, dx, y, &row.detail, detail_w, dim());
                    }
                }
                hits[i] = Some(Rect {
                    x: geo.panel.x,
                    y,
                    width: geo.panel.width,
                    height: 1,
                });
            }
        }
    }

    // Detail / error line.
    if geo.detail_y < geo.panel.y + geo.panel.height {
        let text = view.error.unwrap_or(view.detail);
        if !text.is_empty() {
            let style = if view.error.is_some() {
                Style::default()
                    .fg(palette::TEXT)
                    .add_modifier(Modifier::BOLD)
            } else {
                dim()
            };
            put_styled(frame, geo.inner.x, geo.detail_y, text, text_w, style);
        }
    }

    // Footer band: shortcuts one row above the bottom border.
    let footer_y = geo.panel.y + geo.panel.height.saturating_sub(2);
    let key_style = Style::default().add_modifier(Modifier::BOLD);
    let sep_style = dim();
    let names: Vec<(&str, &str)> = view
        .footer
        .iter()
        .copied()
        .filter(|s| !s.is_empty())
        .map(|s| match s.split_once(' ') {
            Some((key, label)) => (key, label),
            None => (s, ""),
        })
        .collect();
    let total: usize = names
        .iter()
        .map(|(k, l)| k.chars().count() + l.chars().count() + 1)
        .sum::<usize>()
        + names.len().saturating_sub(1) * 3;
    let mut x = geo.panel.x + (geo.panel.width as usize).saturating_sub(total) as u16 / 2;
    for (i, (key, label)) in names.iter().enumerate() {
        if i > 0 {
            x = put_styled(frame, x, footer_y, " · ", 3, sep_style);
        }
        x = put_styled(
            frame,
            x,
            footer_y,
            key,
            key.chars().count() as u16,
            key_style,
        );
        if !label.is_empty() {
            x = put_styled(frame, x, footer_y, " ", 1, sep_style);
            x = put_styled(
                frame,
                x,
                footer_y,
                label,
                label.chars().count() as u16,
                dim(),
            );
        }
    }

    // Border last, so the footer band can never erase its edges.
    frame_panel(frame, geo.panel, view.title);
    hits
}

fn put_styled(
    frame: &mut ratatui::Frame<'_>,
    x: u16,
    y: u16,
    text: &str,
    max: u16,
    style: Style,
) -> u16 {
    let buf = frame.buffer_mut();
    let mut end = x;
    for (j, ch) in truncate(text, max as usize).chars().enumerate() {
        let xx = x + j as u16;
        if xx < buf.area().right() {
            let cell = &mut buf[(xx, y)];
            cell.set_symbol(&ch.to_string());
            cell.set_style(style);
            end = xx + 1;
        }
    }
    end
}

pub fn truncate(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.to_string();
    }
    if max == 1 {
        return "…".to_string();
    }
    let mut out: String = chars.into_iter().take(max - 1).collect();
    out.push('…');
    out
}

/// Next selectable row at or after `from`, moving `dir` (+1/-1) with wrapping.
pub fn step(rows: &[Row], from: usize, dir: isize) -> usize {
    let n = rows.len();
    if n == 0 {
        return 0;
    }
    let mut i = from.min(n - 1) as isize;
    for _ in 0..n {
        i += dir;
        if i < 0 {
            i = n as isize - 1;
        } else if i >= n as isize {
            i = 0;
        }
        if rows[i as usize].selectable() {
            return i as usize;
        }
    }
    from.min(n - 1)
}

/// First selectable row, or 0.
pub fn first_selectable(rows: &[Row]) -> usize {
    rows.iter().position(Row::selectable).unwrap_or(0)
}

/// Selected row map entry, if it is an item.
pub fn selected_route(rows: &[Row], index: usize) -> Option<(String, String)> {
    rows.get(index).and_then(|r| r.route.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_matches_the_design_table() {
        let g = geometry(Rect::new(0, 0, 80, 24));
        assert_eq!(
            (g.panel.x, g.panel.y, g.panel.width, g.panel.height),
            (10, 6, 60, 13)
        );
        assert_eq!(g.inner.x, 14);
        assert_eq!(g.inner.width, 52);
        assert_eq!(g.list_height, 6);

        let g = geometry(Rect::new(0, 0, 120, 40));
        assert_eq!(
            (g.panel.x, g.panel.y, g.panel.width, g.panel.height),
            (16, 10, 88, 21)
        );
        assert_eq!(g.inner.x, 20);
        assert_eq!(g.inner.width, 80);
        assert_eq!(g.list_height, 14);

        let g = geometry(Rect::new(0, 0, 100, 30));
        assert_eq!(
            (g.panel.x, g.panel.y, g.panel.width, g.panel.height),
            (6, 7, 88, 16)
        );
        assert_eq!(g.list_height, 9);
    }

    #[test]
    fn panel_is_opaque_over_old_content() {
        use ratatui::Terminal;
        use ratatui::widgets::Paragraph;
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let rows = vec![Row::item(
            "lab/code.1",
            "Desk",
            ("desk".into(), "lab/code.1".into()),
            false,
        )];
        let mut inside = Vec::new();
        term.draw(|f| {
            f.render_widget(Paragraph::new("█".repeat(70)), Rect::new(0, 0, 80, 24));
            let view = View {
                title: "Select model",
                query: "",
                placeholder: "Search models",
                rows: &rows,
                index: 1,
                scroll: 0,
                detail: "",
                footer: &[],
                error: None,
            };
            crate::picker::draw(f, f.area(), &view);
            let buf = f.buffer_mut();
            let geo = geometry(Rect::new(0, 0, 80, 24));
            for y in geo.panel.y..geo.panel.y + geo.panel.height {
                for x in geo.panel.x..geo.panel.x + geo.panel.width {
                    inside.push(buf[(x, y)].symbol().to_string());
                }
            }
        })
        .unwrap();
        let text = inside.join("");
        assert!(
            !text.contains('█'),
            "old content bled through the panel: {text:?}"
        );
    }

    #[test]
    fn headings_are_never_selectable() {
        let rows = vec![
            Row::heading("Favorites"),
            Row::item(
                "Sonnet",
                "Anthropic",
                ("anthropic".into(), "s".into()),
                false,
            ),
            Row::heading("OpenAI"),
            Row::item("GPT Mini", "OpenAI", ("openai".into(), "g".into()), false),
        ];
        assert_eq!(first_selectable(&rows), 1);
        assert_eq!(step(&rows, 1, 1), 3);
        assert_eq!(step(&rows, 3, 1), 1);
        assert_eq!(step(&rows, 1, -1), 3);
        assert_eq!(selected_route(&rows, 2), None);
    }

    #[test]
    fn headings_and_details_are_visually_distinct() {
        use ratatui::Terminal;
        let rows = vec![
            Row::heading("Favorites"),
            Row::item(
                "Sonnet",
                "Anthropic",
                ("anthropic".into(), "s".into()),
                false,
            ),
        ];
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| {
            let view = View {
                title: "Select model",
                query: "son",
                placeholder: "Search models",
                rows: &rows,
                index: 0,
                scroll: 0,
                detail: "1/1",
                footer: &["enter select", "esc back"],
                error: None,
            };
            crate::picker::draw(f, f.area(), &view);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let geo = geometry(Rect::new(0, 0, 80, 24));
        assert_eq!(buf[(geo.panel.x, geo.panel.y)].symbol(), "┌");
        assert_eq!(
            buf[(geo.panel.x + geo.panel.width - 1, geo.panel.y)].symbol(),
            "┐"
        );
        // Heading: uppercase label plus a rule, so it reads without colour.
        let heading: String = (geo.inner.x..geo.inner.x + 20)
            .map(|x| buf[(x, geo.list_top)].symbol())
            .collect();
        assert!(heading.contains("FAVORITES"), "{heading:?}");
        assert!(heading.contains('─'), "{heading:?}");
        assert_eq!(
            buf[(geo.inner.x, geo.list_top)].fg,
            palette::ACCENT,
            "heading is not accented"
        );
        // Item detail is muted, label is not.
        let detail_x = geo.inner.x + geo.inner.width - "Anthropic".len() as u16;
        assert_eq!(buf[(detail_x, geo.list_top + 1)].fg, palette::MUTED);
        assert_ne!(buf[(geo.inner.x, geo.list_top + 1)].fg, palette::MUTED);
    }

    #[test]
    fn truncation_keeps_the_marker_readable() {
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abc", 4), "abc");
    }
}
