//! Text editor rendering with syntax highlighting.

use std::cell::Cell;

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui_textarea::TextArea;

use crate::tui::syntax_highlight::graphql;
use crate::tui::syntax_highlight::html;
use crate::tui::syntax_highlight::json::highlight_line;

use super::super::layout::*;

pub(crate) enum Syntax {
    HeaderName,
    Invalid,
    Plain,
    /// An `@path` to a file.
    File,
    Json,
    Graphql,
    Xml,
    /// Free text: JSON or XML/HTML is told by its first character, else plain.
    Auto,
}

/// How far a text editor is scrolled. The view follows the cursor only when the cursor
/// moved, so the mouse wheel can scroll away from it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EditorScroll {
    pub top: usize,
    pub left: usize,
    /// The cursor the offsets were last fitted to.
    cursor: (usize, usize),
    /// Rows the view showed last.
    height: usize,
    /// Columns the line numbers took last.
    pub gutter: u16,
}

impl EditorScroll {
    /// Scrolls `rows` down (up when negative), keeping at least one line in view.
    pub fn by_rows(&mut self, rows: isize, lines: usize) {
        self.top = self
            .top
            .saturating_add_signed(rows)
            .min(lines.saturating_sub(1));
    }

    /// Rows a Page Up or Page Down moves.
    pub fn page(&self) -> usize {
        self.height.saturating_sub(1).max(1)
    }

    pub fn by_cols(&mut self, cols: isize) {
        self.left = self.left.saturating_add_signed(cols);
    }

    /// The offsets for a `width` x `height` view of an editor with `lines` lines.
    fn fit(&mut self, cursor: (usize, usize), lines: usize, width: usize, height: usize) {
        self.height = height;
        if cursor != self.cursor {
            self.cursor = cursor;
            if cursor.0 < self.top {
                self.top = cursor.0;
            } else if cursor.0 >= self.top + height {
                self.top = cursor.0 + 1 - height;
            }
            if cursor.1 < self.left {
                self.left = cursor.1;
            } else if cursor.1 >= self.left + width {
                self.left = cursor.1 + 1 - width;
            }
        }
        self.top = self.top.min(lines.saturating_sub(1));
    }
}

/// The syntax a free-text body looks like.
fn sniff(lines: &[String]) -> Syntax {
    let first = lines
        .iter()
        .find_map(|l| l.trim_start().chars().next())
        .unwrap_or(' ');
    match first {
        '{' | '[' => Syntax::Json,
        '<' => Syntax::Xml,
        _ => Syntax::Plain,
    }
}

/// Styles every `$name` of a line as a variable, over the syntax colors.
fn mark_vars(line: Line<'static>) -> Line<'static> {
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    if !text.contains('$') {
        return line;
    }
    // char ranges of the `$name`s
    let chars: Vec<char> = text.chars().collect();
    let mut marked = vec![false; chars.len()];
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' {
            let rest: String = chars[i + 1..].iter().collect();
            let len = crate::vars::name_len(&rest);
            if len > 0 {
                let n = rest[..len].chars().count();
                marked[i..=i + n].iter_mut().for_each(|m| *m = true);
                i += n;
            }
        }
        i += 1;
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut col = 0;
    for span in line.spans {
        let mut run = String::new();
        let mut run_var = false;
        for c in span.content.chars() {
            let var = marked[col];
            col += 1;
            if var != run_var && !run.is_empty() {
                spans.push(Span::styled(
                    std::mem::take(&mut run),
                    var_style(span.style, run_var),
                ));
            }
            run_var = var;
            run.push(c);
        }
        if !run.is_empty() {
            spans.push(Span::styled(run, var_style(span.style, run_var)));
        }
    }
    Line::from(spans).style(line.style)
}

fn var_style(base: Style, var: bool) -> Style {
    if var {
        base.fg(Color::Magenta)
            .add_modifier(ratatui::style::Modifier::BOLD)
    } else {
        base
    }
}

/// Draws a `TextArea`'s lines ourselves (it has no syntax-highlight hook) and places
/// the terminal cursor when the editor has focus.
pub(crate) fn render_editor(
    frame: &mut Frame,
    ta: &TextArea<'static>,
    area: Rect,
    focused: bool,
    syntax: Syntax,
) {
    render_editor_scrolled(frame, ta, area, focused, syntax, None);
}

/// Like [`render_editor`], with a scroll position that outlives the frame. `$name`s are
/// marked as variables.
pub(crate) fn render_editor_scrolled(
    frame: &mut Frame,
    ta: &TextArea<'static>,
    area: Rect,
    focused: bool,
    syntax: Syntax,
    scroll: Option<&Cell<EditorScroll>>,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    // line numbers beside the text, when there is room for both
    let digits = ta.lines().len().to_string().len().max(2);
    let (gutter, area) = if scroll.is_some() && area.width as usize > digits + 5 {
        let w = digits as u16 + 1;
        (
            Some(Rect::new(area.x, area.y, w, area.height)),
            Rect::new(area.x + w, area.y, area.width - w, area.height),
        )
    } else {
        (None, area)
    };
    let cursor = ta.cursor();
    let (row, col) = (cursor.0, cursor.1);
    let (row_scroll, col_scroll) = match scroll {
        Some(cell) => {
            let mut s = cell.get();
            s.gutter = gutter.map_or(0, |g| g.width);
            s.fit(
                (row, col),
                ta.lines().len(),
                area.width as usize,
                area.height as usize,
            );
            cell.set(s);
            (s.top, s.left)
        }
        None => editor_scroll((row, col), area),
    };
    if let Some(gutter) = gutter {
        let total = ta.lines().len();
        let dim = Style::new().fg(Color::DarkGray);
        let marks: Vec<Line> = (row_scroll..total.min(row_scroll + area.height as usize))
            .map(|i| {
                let style = if i == row && focused {
                    Style::new().add_modifier(ratatui::style::Modifier::BOLD)
                } else {
                    dim
                };
                Line::styled(format!("{:>w$} ", i + 1, w = digits), style)
            })
            .collect();
        frame.render_widget(Paragraph::new(marks), gutter);
    }
    let syntax = if matches!(syntax, Syntax::Auto) {
        sniff(ta.lines())
    } else {
        syntax
    };
    // GraphQL has `$variables` of its own
    let vars = scroll.is_some() && !matches!(syntax, Syntax::Graphql);

    let lines: Vec<Line> = match syntax {
        // Block strings span lines, so the document is highlighted as a whole.
        Syntax::Graphql => graphql::highlight_lines(ta.lines().iter().map(String::as_str)),
        _ => ta
            .lines()
            .iter()
            .map(|l| match syntax {
                Syntax::Json => highlight_line(l),
                Syntax::Xml => html::highlight_line(l),
                Syntax::HeaderName => Line::styled(l.clone(), Style::new().fg(Color::Cyan)),
                Syntax::Invalid => Line::styled(l.clone(), Style::new().fg(Color::Red)),
                Syntax::File => Line::styled(l.clone(), Style::new().fg(Color::Green)),
                Syntax::Plain | Syntax::Graphql | Syntax::Auto => Line::raw(l.clone()),
            })
            .collect(),
    };
    let lines: Vec<Line> = if vars {
        lines.into_iter().map(mark_vars).collect()
    } else {
        lines
    };
    let lines = match ta.selection_range().filter(|_| focused) {
        Some((start, end)) => apply_selection(lines, start, end),
        None => lines,
    };
    frame.render_widget(
        Paragraph::new(lines).scroll((row_scroll as u16, col_scroll as u16)),
        area,
    );
    let on_screen = row >= row_scroll
        && row < row_scroll + area.height as usize
        && col >= col_scroll
        && col < col_scroll + area.width as usize;
    if focused && on_screen {
        frame.set_cursor_position(Position::new(
            area.x + (col - col_scroll) as u16,
            area.y + (row - row_scroll) as u16,
        ));
    }
}

/// Selected text: dark on light blue, distinct from the plain and focused-cell backgrounds.
pub(crate) const SELECTION: Style = Style::new().bg(Color::LightBlue).fg(Color::Black);

/// Paints the `[start, end)` selection (row, char column) over the highlighted lines.
fn apply_selection(
    lines: Vec<Line<'static>>,
    start: (usize, usize),
    end: (usize, usize),
) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .enumerate()
        .map(|(row, line)| {
            if row < start.0 || row > end.0 {
                return line;
            }
            let from = if row == start.0 { start.1 } else { 0 };
            let to = if row == end.0 { end.1 } else { usize::MAX };
            if from >= to {
                return line;
            }
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut col = 0;
            for span in line.spans {
                let base = line.style.patch(span.style);
                let mut run = String::new();
                let mut run_sel = false;
                for c in span.content.chars() {
                    let sel = col >= from && col < to;
                    if sel != run_sel && !run.is_empty() {
                        let style = if run_sel { base.patch(SELECTION) } else { base };
                        spans.push(Span::styled(std::mem::take(&mut run), style));
                    }
                    run_sel = sel;
                    run.push(c);
                    col += 1;
                }
                if !run.is_empty() {
                    let style = if run_sel { base.patch(SELECTION) } else { base };
                    spans.push(Span::styled(run, style));
                }
            }
            Line::from(spans)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_scroll_survives_until_the_cursor_moves() {
        let mut s = EditorScroll::default();
        s.fit((0, 0), 50, 10, 5);
        s.by_rows(20, 50);
        s.fit((0, 0), 50, 10, 5);
        assert_eq!(s.top, 20);
        s.fit((1, 0), 50, 10, 5);
        assert_eq!(s.top, 1);
        s.fit((9, 0), 50, 10, 5);
        assert_eq!(s.top, 5);
        s.by_rows(-100, 50);
        assert_eq!(s.top, 0);
    }

    #[test]
    fn sniffs_the_text_syntax() {
        let l = |t: &str| vec![String::new(), t.to_owned()];
        assert!(matches!(sniff(&l("  {\"a\":1}")), Syntax::Json));
        assert!(matches!(sniff(&l("<a/>")), Syntax::Xml));
        assert!(matches!(sniff(&l("hello")), Syntax::Plain));
    }

    #[test]
    fn variables_are_marked() {
        let out = mark_vars(Line::raw("{\"id\": \"$user_id\", \"p\": \"$5\"}"));
        let marked: String = out
            .spans
            .iter()
            .filter(|s| s.style.fg == Some(Color::Magenta))
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(marked, "$user_id");
    }

    #[test]
    fn selection_marks_only_selected_chars() {
        let out = apply_selection(vec![Line::raw("abcd")], (0, 1), (0, 3));
        let marked: String = out[0]
            .spans
            .iter()
            .filter(|s| s.style.bg == Some(Color::LightBlue))
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(marked, "bc");
    }
}
