//! The reading panel popup.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use super::super::layout::*;
use super::*;

pub(crate) fn draw_modal(frame: &mut Frame, modal: &crate::tui::modal::Modal, screen: Rect) {
    let area = modal_area(screen);
    frame.render_widget(Clear, area);
    let view = if modal.is_formatted() {
        "formatted"
    } else {
        "as received"
    };
    let title = Line::from(vec![
        Span::styled(
            match modal.kind() {
                crate::tui::modal::Kind::Log => format!(" {} ", modal.title()),
                kind => format!(" {} - {} ({view}) ", modal.title(), kind.label()),
            },
            Style::new().add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            match modal.kind() {
                crate::tui::modal::Kind::Log => {
                    "| / find | F raw/format | j/k PgUp/PgDn scroll | drag select+copy | y copy | Esc close "
                }
                _ => {
                    "| / find | F raw/format | j/k PgUp/PgDn scroll | drag select+copy | y copy | Ctrl+S save | Esc close "
                }
            },
            Style::new().fg(Color::DarkGray),
        ),
    ]);
    let outer = block_titled(title, true);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    // the find prompt takes the last row
    let (inner, prompt) = if modal.search_open() && inner.height > 1 {
        (
            Rect::new(inner.x, inner.y, inner.width, inner.height - 1),
            Some(Rect::new(inner.x, inner.bottom() - 1, inner.width, 1)),
        )
    } else {
        (inner, None)
    };
    let hits = |modal: &crate::tui::modal::Modal| modal.search_highlights();
    modal.with_lines(inner.width as usize, |lines| {
        modal.set_viewport(lines.len(), inner.height as usize);
        let start = modal.top().min(lines.len());
        let end = (start + inner.height as usize).min(lines.len());
        let hits = hits(modal);
        let visible: Vec<Line> = lines[start..end]
            .iter()
            .enumerate()
            .map(|(i, line)| {
                let row = start + i;
                let mut line = line.clone();
                for &(r, from, to, current) in hits.iter().filter(|h| h.0 == row) {
                    let _ = r;
                    let bg = if current {
                        Color::Rgb(255, 140, 0)
                    } else {
                        Color::Yellow
                    };
                    line = crate::tui::modal::style_cols(
                        line,
                        from,
                        to,
                        Style::new().bg(bg).fg(Color::Black),
                    );
                }
                match modal.selected_cols(row) {
                    Some((from, to)) => crate::tui::modal::reverse_cols(line, from, to),
                    None => line,
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(visible), inner);
    });
    if let Some(prompt) = prompt {
        let count = match modal.search_status() {
            Some((cur, total)) => format!(" ({cur}/{total}) "),
            None => String::new(),
        };
        let count_w = (count.chars().count() as u16).min(prompt.width);
        let input = Rect::new(prompt.x, prompt.y, prompt.width - count_w, 1);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("/", Style::new().fg(Color::Yellow)),
                Span::raw(modal.search_input().to_owned()),
                Span::styled("█", Style::new().fg(Color::DarkGray)),
            ])),
            input,
        );
        frame.render_widget(
            Paragraph::new(Line::styled(count, Style::new().fg(Color::Yellow))),
            Rect::new(prompt.right() - count_w, prompt.y, count_w, 1),
        );
    }
}
