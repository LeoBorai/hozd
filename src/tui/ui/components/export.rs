//! The compact popup that saves the response: the name to rename, the full path it is
//! written to, and the files the `@` helper finds.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, List, ListItem, ListState, Paragraph};

use crate::tui::app::Export;

use super::super::layout::*;
use super::*;

/// Most suggestion rows shown.
const ROWS: usize = 6;

/// Draws the prompt centered in `bounds`.
pub(crate) fn draw_export(frame: &mut Frame, export: &Export, bounds: Rect) {
    let width = 100.min(bounds.width);
    let rows = export.items.len().min(ROWS) as u16;
    let height = (6 + rows).min(bounds.height);
    let [_, row, _] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(height),
        Constraint::Fill(1),
    ])
    .areas(bounds);
    let [_, area, _] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(width),
        Constraint::Fill(1),
    ])
    .areas(row);

    frame.render_widget(Clear, area);
    let title = Line::styled(
        " Save response | Tab complete | Enter/Ctrl+S save | Esc cancel ",
        Style::new().fg(Color::DarkGray),
    );
    let outer = block_titled(title, true);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let [input, target, info, note, list] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(inner);
    let syntax = if export.input.lines().join("").starts_with('@') {
        Syntax::File
    } else {
        Syntax::Plain
    };
    render_editor(frame, &export.input, input, true, syntax);

    let dim = Style::new().fg(Color::DarkGray);
    let path = export.target().display().to_string();
    let label = "saves to ";
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(label, dim),
            Span::styled(
                tail(&path, (target.width as usize).saturating_sub(label.len())),
                Style::new().fg(Color::Green),
            ),
        ])),
        target,
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("type ", dim),
            Span::styled(
                export
                    .content_type
                    .clone()
                    .unwrap_or_else(|| "unknown".into()),
                Style::new().fg(Color::Cyan),
            ),
            Span::styled(format!(" -> .{}   ~ home | @ finds files", export.ext), dim),
        ])),
        info,
    );
    if let Some(error) = &export.error {
        frame.render_widget(
            Paragraph::new(Line::styled(error.clone(), Style::new().fg(Color::Yellow))),
            note,
        );
    }

    let items: Vec<ListItem> = export
        .items
        .iter()
        .map(|s| {
            let style = if s.dir {
                Style::new().fg(Color::Cyan)
            } else {
                Style::new()
            };
            ListItem::new(Line::styled(tail(&s.text, list.width as usize), style))
        })
        .collect();
    let mut state = ListState::default()
        .with_selected(export.sel)
        .with_offset(list_offset(export.sel, list.height));
    frame.render_stateful_widget(
        List::new(items).highlight_style(
            Style::new()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        ),
        list,
        &mut state,
    );
}
