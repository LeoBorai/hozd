//! Path completion list under the schema box.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState};

use crate::client::BodyKind;
use crate::tui::app::{App, SuggestTarget};

use super::super::layout::*;
use super::*;

/// The most suggestion rows shown at once.
pub(crate) const SUGGESTION_ROWS: u16 = 6;

/// The rect the suggestion list hangs under: the Schema box for the schema file, and the
/// line of the `@file` input in the body box (`body` is its outer rect).
pub fn suggestions_anchor(app: &App, schema: Rect, body: Rect) -> Rect {
    if app.suggestions.target == SuggestTarget::Schema {
        return schema;
    }
    let inner = inner(body);
    let line = match app.body_kind {
        BodyKind::Multipart => {
            let grid = header_grid(inner, app.multipart.rows.len(), app.multipart.row);
            grid.rows
                .iter()
                .find(|c| c.row == app.multipart.row)
                .map_or(inner.y, |c| c.value.y)
        }
        _ => inner.y,
    };
    Rect::new(body.x, line, body.width, 1)
}

/// The suggestion list: right under the Schema box (`schema` is its outer rect), as wide
/// as it, over whatever is below.
pub fn suggestions_area(schema: Rect, count: usize) -> Rect {
    let rows = (count as u16).min(SUGGESTION_ROWS);
    Rect::new(schema.x, schema.bottom(), schema.width, rows + 2)
}

/// `text` cut from the left to fit `width` columns, so the end of a long path (the part
/// being completed) stays visible.
pub(crate) fn tail(text: &str, width: usize) -> String {
    let count = text.chars().count();
    if count <= width || width == 0 {
        return text.to_owned();
    }
    let kept: String = text.chars().skip(count - (width - 1)).collect();
    format!("…{kept}")
}

pub(crate) fn draw_suggestions(frame: &mut Frame, app: &App, anchor: Rect) {
    let items = &app.suggestions.items;
    let area = suggestions_area(anchor, items.len());
    let area = area.intersection(frame.area());
    if area.height < 3 {
        return;
    }
    frame.render_widget(Clear, area);
    let title = Line::styled(
        " Tab accept | Up/Down | Enter ",
        Style::new().fg(Color::DarkGray),
    );
    let outer = block_titled(title, true);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    let rows: Vec<ListItem> = items
        .iter()
        .map(|s| {
            let style = if s.dir {
                Style::new().fg(Color::Cyan)
            } else {
                Style::new()
            };
            ListItem::new(Line::styled(tail(&s.text, inner.width as usize), style))
        })
        .collect();
    let mut state = ListState::default()
        .with_selected(app.suggestions.sel)
        .with_offset(list_offset(app.suggestions.sel, inner.height));
    frame.render_stateful_widget(
        List::new(rows).highlight_style(
            Style::new()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        ),
        inner,
        &mut state,
    );
}

/// Most rows the variable menu shows at once.
const MENU_ROWS: usize = 10;

/// Where the variable menu opens: under the `$` being typed, or above the line when the
/// screen has no room below. `body` is the request box's outer rect.
pub fn var_menu_area(app: &App, body: Rect, screen: Rect) -> Rect {
    let items = &app.suggestions.items;
    let name_w = items
        .iter()
        .map(|s| s.text.chars().count())
        .max()
        .unwrap_or(0);
    let detail_w = items
        .iter()
        .map(|s| s.detail.chars().count())
        .max()
        .unwrap_or(0);
    let width = (name_w + detail_w + 4)
        .clamp(24, 60)
        .min(screen.width as usize) as u16;

    let text = inner(body);
    let scroll = app.body_scroll.get();
    let cursor = app.body.cursor();
    let prefix = items
        .first()
        .map_or(0, |_| app.var_prefix_len().unwrap_or(0));
    let dollar = cursor.1.saturating_sub(prefix + 1);
    let x = (text.x + scroll.gutter + dollar.saturating_sub(scroll.left) as u16)
        .min(screen.right().saturating_sub(width));
    let cursor_y =
        text.y + (cursor.0.saturating_sub(scroll.top) as u16).min(text.height.saturating_sub(1));

    let want = items.len().min(MENU_ROWS) as u16 + 2;
    let below_room = screen.bottom().saturating_sub(cursor_y + 1);
    if below_room >= want.min(5) {
        Rect::new(x, cursor_y + 1, width, want.min(below_room))
    } else {
        let h = want.min(cursor_y.saturating_sub(screen.y));
        Rect::new(x, cursor_y - h, width, h)
    }
}

/// The variable menu: names with the typed letters marked and where each comes from.
pub(crate) fn draw_var_menu(frame: &mut Frame, app: &App, body: Rect) {
    let screen = frame.area();
    let rect = var_menu_area(app, body, screen).intersection(screen);
    if rect.height < 3 {
        return;
    }
    let dim = Style::new().fg(Color::DarkGray);
    let block = Block::default().borders(Borders::ALL).border_style(dim);
    let inner = block.inner(rect);
    let items = &app.suggestions.items;
    let name_w = items
        .iter()
        .map(|s| s.text.chars().count())
        .max()
        .unwrap_or(0);
    let rows: Vec<ListItem> = items
        .iter()
        .map(|s| {
            let mut spans: Vec<Span> = s
                .text
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    let style = if s.matched.contains(&i) {
                        Style::new().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
                    } else {
                        Style::new()
                    };
                    Span::styled(c.to_string(), style)
                })
                .collect();
            let pad = name_w.saturating_sub(s.text.chars().count()) + 2;
            spans.push(Span::raw(" ".repeat(pad)));
            let room = (inner.width as usize).saturating_sub(name_w + 2);
            spans.push(Span::styled(tail_head(&s.detail, room), dim));
            ListItem::new(Line::from(spans))
        })
        .collect();
    let mut state = ListState::default()
        .with_selected(app.suggestions.sel)
        .with_offset(list_offset(app.suggestions.sel, inner.height));
    frame.render_widget(Clear, rect);
    frame.render_stateful_widget(
        List::new(rows)
            .block(block)
            .highlight_style(Style::new().bg(Color::Cyan).fg(Color::Black)),
        rect,
        &mut state,
    );
}

/// `text` cut from the right to fit `width` columns.
fn tail_head(text: &str, width: usize) -> String {
    if text.chars().count() <= width || width == 0 {
        return text.to_owned();
    }
    let kept: String = text.chars().take(width - 1).collect();
    format!("{kept}…")
}
