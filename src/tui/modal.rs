//! The big reading panel, for a response body or the log.

use std::cell::{Cell, RefCell};

use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use super::syntax_highlight::{html, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Json,
    Html,
    Text,
    /// The app log; colored per line, see [`super::log`].
    Log,
}

impl Kind {
    pub fn detect(text: &str) -> Kind {
        if json::try_pretty(text).is_some() {
            Kind::Json
        } else if html::looks_like_html(text) {
            Kind::Html
        } else {
            Kind::Text
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Json => "JSON",
            Kind::Html => "HTML",
            Kind::Text => "text",
            Kind::Log => "log",
        }
    }
}

struct Wrapped {
    width: usize,
    formatted: bool,
    lines: Vec<Line<'static>>,
}

/// A response body open for reading. JSON starts pretty-printed, anything else as received;
/// `F` toggles between the formatted and the received text.
pub struct Modal {
    title: &'static str,
    raw: String,
    formatted: Option<String>,
    show_formatted: bool,
    kind: Kind,
    pub scroll: usize,
    /// Set by the renderer, which knows the size: how far the text can scroll and how many
    /// rows a page is.
    max_scroll: Cell<usize>,
    page: Cell<usize>,
    /// Mouse selection as (anchor, head), each (wrapped row, display column).
    selection: Option<((usize, usize), (usize, usize))>,
    wrapped: RefCell<Option<Wrapped>>,
    /// The `/` find prompt, while open.
    search: Option<Search>,
    /// Matches of the searched text in the wrapped rows, as (row, from col, to col).
    found: RefCell<Option<(FoundKey, Vec<Match>)>>,
}

/// The `/` find prompt: what is typed, what was last searched, and the match shown.
#[derive(Default)]
struct Search {
    input: String,
    query: String,
    current: usize,
}

/// What `found` was computed for: the query, the wrap width and whether the view is formatted.
type FoundKey = (String, usize, bool);

/// A match of the searched text: (wrapped row, from display col, to display col).
type Match = (usize, usize, usize);

impl Modal {
    pub fn new(raw: String) -> Self {
        let kind = Kind::detect(&raw);
        let mut modal = Self::with("Response body", raw, kind);
        // JSON opens pretty-printed; `F` switches to the text as received.
        if kind == Kind::Json {
            let _ = modal.toggle_format();
        }
        modal
    }

    /// The log text from [`super::log::Log::to_text`] under `title`; never formatted.
    pub fn log(title: &'static str, raw: String) -> Self {
        Self::with(title, raw, Kind::Log)
    }

    fn with(title: &'static str, raw: String, kind: Kind) -> Self {
        Self {
            title,
            raw,
            formatted: None,
            show_formatted: false,
            kind,
            scroll: 0,
            max_scroll: Cell::new(0),
            page: Cell::new(1),
            selection: None,
            wrapped: RefCell::new(None),
            search: None,
            found: RefCell::new(None),
        }
    }

    pub fn title(&self) -> &'static str {
        self.title
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn is_formatted(&self) -> bool {
        self.show_formatted
    }

    /// The text as currently shown (and as copied).
    pub fn displayed(&self) -> &str {
        match (&self.formatted, self.show_formatted) {
            (Some(text), true) => text,
            _ => &self.raw,
        }
    }

    /// Switches between the received text and its formatted form. `Err` explains why the
    /// body cannot be formatted.
    pub fn toggle_format(&mut self) -> Result<(), String> {
        if self.show_formatted {
            self.show_formatted = false;
        } else {
            if self.formatted.is_none() {
                self.formatted = Some(match self.kind {
                    Kind::Json => json::try_pretty(&self.raw).unwrap_or_else(|| self.raw.clone()),
                    Kind::Html => html::format(&self.raw),
                    Kind::Text | Kind::Log => {
                        return Err("not JSON or HTML, nothing to format".into());
                    }
                });
            }
            self.show_formatted = true;
        }
        self.scroll = 0;
        self.selection = None;
        *self.wrapped.borrow_mut() = None;
        Ok(())
    }

    /// The first visible row; `scroll` may exceed the end until the next render.
    pub fn top(&self) -> usize {
        self.scroll.min(self.max_scroll.get())
    }

    /// Starts a selection at a cell of the viewport (0-based, relative to its corner).
    pub fn select_start(&mut self, x: usize, y: usize) {
        let at = (self.top() + y, x);
        self.selection = Some((at, at));
    }

    /// Extends the selection to a cell of the viewport.
    pub fn select_to(&mut self, x: usize, y: usize) {
        let head = (self.top() + y, x);
        if let Some((_, h)) = &mut self.selection {
            *h = head;
        }
    }

    /// True once the pointer moved off the cell where the selection started.
    pub fn has_range(&self) -> bool {
        self.selection.is_some_and(|(a, b)| a != b)
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    /// Per wrapped row, the display columns `[from, to)` that are selected.
    pub fn selected_cols(&self, row: usize) -> Option<(usize, usize)> {
        let (a, b) = self.selection?;
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        if row < start.0 || row > end.0 {
            return None;
        }
        let from = if row == start.0 { start.1 } else { 0 };
        let to = if row == end.0 { end.1 + 1 } else { usize::MAX };
        Some((from, to))
    }

    /// The selected text, rows joined by newlines; `None` when nothing is selected.
    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let cache = self.wrapped.borrow();
        let lines = &cache.as_ref()?.lines;
        let rows: Vec<String> = (start.0..=end.0.min(lines.len().checked_sub(1)?))
            .filter_map(|r| {
                let (from, to) = self.selected_cols(r)?;
                Some(slice_cols(lines.get(r)?, from, to))
            })
            .collect();
        let text = rows.join("\n");
        (!text.trim().is_empty()).then_some(text)
    }

    pub fn scroll_by(&mut self, delta: isize) {
        self.scroll = self
            .scroll
            .saturating_add_signed(delta)
            .min(self.max_scroll.get());
    }

    pub fn scroll_page(&mut self, direction: isize) {
        self.scroll_by(direction * self.page.get().max(1) as isize);
    }

    pub fn scroll_to_end(&mut self) {
        self.scroll = self.max_scroll.get();
    }

    /// Runs `f` on the highlighted text wrapped to `width` columns. The wrapped lines are
    /// cached, so a large body is only processed again when the width or the view changes.
    pub fn with_lines<R>(&self, width: usize, f: impl FnOnce(&[Line<'static>]) -> R) -> R {
        let mut cache = self.wrapped.borrow_mut();
        let stale = cache
            .as_ref()
            .is_none_or(|w| w.width != width || w.formatted != self.show_formatted);
        if stale {
            let lines = self
                .displayed()
                .lines()
                .map(|l| match self.kind {
                    Kind::Json => json::highlight_line(l),
                    Kind::Html => html::highlight_line(l),
                    Kind::Text => Line::raw(l.to_owned()),
                    Kind::Log => super::log::highlight_line(l),
                })
                .flat_map(|l| wrap_line(l, width))
                .collect();
            *cache = Some(Wrapped {
                width,
                formatted: self.show_formatted,
                lines,
            });
        }
        let wrapped = cache.as_ref().expect("filled above");
        self.update_found(wrapped);
        f(&wrapped.lines)
    }

    // ---- find ------------------------------------------------------------

    /// Opens the find prompt (keeping the text typed before).
    pub fn start_search(&mut self) {
        self.search.get_or_insert_with(Search::default);
    }

    pub fn search_open(&self) -> bool {
        self.search.is_some()
    }

    /// Closes the prompt and the highlights.
    pub fn close_search(&mut self) {
        self.search = None;
    }

    pub fn search_push(&mut self, c: char) {
        if let Some(s) = &mut self.search {
            s.input.push(c);
        }
    }

    pub fn search_backspace(&mut self) {
        if let Some(s) = &mut self.search {
            s.input.pop();
        }
    }

    /// The text typed in the prompt.
    pub fn search_input(&self) -> &str {
        self.search.as_ref().map_or("", |s| s.input.as_str())
    }

    /// `Enter` in the prompt: searches the typed text, or moves to the next match when it
    /// is the text already searched (`backwards` moves to the previous one).
    pub fn search_submit(&mut self, backwards: bool) {
        let Some(s) = &mut self.search else {
            return;
        };
        let fresh = s.input != s.query;
        if fresh {
            s.query = s.input.clone();
            s.current = 0;
        }
        let (query, current) = (s.query.clone(), s.current);
        self.refresh_found();
        let matches = self.search_highlights();
        let total = matches.len();
        let Some(s) = &mut self.search else {
            return;
        };
        if total == 0 || query.is_empty() {
            s.current = 0;
            return;
        }
        s.current = if fresh {
            0
        } else if backwards {
            (current + total - 1) % total
        } else {
            (current + 1) % total
        };
        let row = matches[s.current].0;
        let context = self.page.get() / 2;
        self.scroll = row.saturating_sub(context).min(self.max_scroll.get());
    }

    /// (current match 1-based, total) of the searched text; `None` before anything was searched.
    pub fn search_status(&self) -> Option<(usize, usize)> {
        let s = self.search.as_ref()?;
        if s.query.is_empty() {
            return None;
        }
        let total = self.search_highlights().len();
        Some((if total == 0 { 0 } else { s.current + 1 }, total))
    }

    /// The matches as (wrapped row, from col, to col, is the current one).
    pub fn search_highlights(&self) -> Vec<(usize, usize, usize, bool)> {
        let Some(s) = &self.search else {
            return Vec::new();
        };
        let found = self.found.borrow();
        let Some((key, matches)) = found.as_ref().filter(|(k, _)| k.0 == s.query) else {
            return Vec::new();
        };
        let _ = key;
        matches
            .iter()
            .enumerate()
            .map(|(i, &(row, from, to))| (row, from, to, i == s.current))
            .collect()
    }

    fn refresh_found(&self) {
        if let Some(wrapped) = self.wrapped.borrow().as_ref() {
            self.update_found(wrapped);
        }
    }

    fn update_found(&self, wrapped: &Wrapped) {
        let query = self.search.as_ref().map_or("", |s| s.query.as_str());
        let key = (query.to_owned(), wrapped.width, wrapped.formatted);
        let mut found = self.found.borrow_mut();
        if found.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let matches = find_matches(&wrapped.lines, query);
        *found = Some((key, matches));
    }

    /// Records the viewport so scrolling stops at the end of the text.
    pub fn set_viewport(&self, total_rows: usize, height: usize) {
        self.max_scroll.set(total_rows.saturating_sub(height));
        self.page.set(height.saturating_sub(1).max(1));
    }
}

/// Where `query` occurs in `lines`, ignoring case, as (row, from col, to col).
fn find_matches(lines: &[Line<'static>], query: &str) -> Vec<Match> {
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let needle: Vec<char> = query.chars().map(fold).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (row, line) in lines.iter().enumerate() {
        let mut cells: Vec<(char, usize, usize)> = Vec::new();
        let mut col = 0;
        for c in line.spans.iter().flat_map(|s| s.content.chars()) {
            let w = c.width().unwrap_or(0);
            cells.push((fold(c), col, w));
            col += w;
        }
        let mut i = 0;
        while i + needle.len() <= cells.len() {
            if cells[i..i + needle.len()]
                .iter()
                .zip(&needle)
                .all(|(cell, n)| cell.0 == *n)
            {
                let last = cells[i + needle.len() - 1];
                out.push((row, cells[i].1, last.1 + last.2.max(1)));
                i += needle.len();
            } else {
                i += 1;
            }
        }
    }
    out
}

/// `line` with `style` laid over the cells in display columns `[from, to)`.
pub fn style_cols(
    line: Line<'static>,
    from: usize,
    to: usize,
    style: ratatui::style::Style,
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut col = 0;
    for span in line.spans {
        let mut run = String::new();
        let mut run_hit = false;
        for c in span.content.chars() {
            let hit = col >= from && col < to;
            if hit != run_hit && !run.is_empty() {
                let st = if run_hit {
                    span.style.patch(style)
                } else {
                    span.style
                };
                spans.push(Span::styled(std::mem::take(&mut run), st));
            }
            run_hit = hit;
            run.push(c);
            col += c.width().unwrap_or(0);
        }
        if !run.is_empty() {
            let st = if run_hit {
                span.style.patch(style)
            } else {
                span.style
            };
            spans.push(Span::styled(run, st));
        }
    }
    Line::from(spans).style(line.style)
}

/// The text of `line` whose cells start in display columns `[from, to)`.
fn slice_cols(line: &Line<'static>, from: usize, to: usize) -> String {
    let mut out = String::new();
    let mut col = 0;
    for c in line.spans.iter().flat_map(|s| s.content.chars()) {
        if col >= from && col < to {
            out.push(c);
        }
        col += c.width().unwrap_or(0);
    }
    out.trim_end().to_owned()
}

/// `line` with the cells in display columns `[from, to)` shown reversed.
pub fn reverse_cols(line: Line<'static>, from: usize, to: usize) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut col = 0;
    for span in line.spans {
        let mut run = String::new();
        let mut run_selected = false;
        for c in span.content.chars() {
            let selected = col >= from && col < to;
            if selected != run_selected && !run.is_empty() {
                spans.push(styled_run(
                    std::mem::take(&mut run),
                    span.style,
                    run_selected,
                ));
            }
            run_selected = selected;
            run.push(c);
            col += c.width().unwrap_or(0);
        }
        if !run.is_empty() {
            spans.push(styled_run(run, span.style, run_selected));
        }
    }
    Line::from(spans).style(line.style)
}

fn styled_run(text: String, style: ratatui::style::Style, selected: bool) -> Span<'static> {
    let style = if selected {
        style.add_modifier(Modifier::REVERSED)
    } else {
        style
    };
    Span::styled(text, style)
}

/// Splits a styled line into rows of at most `width` display columns, keeping styles.
pub fn wrap_line(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    if width == 0 {
        return vec![line];
    }
    let mut rows: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    let mut used = 0;

    for span in line.spans {
        let style = span.style;
        let mut chunk = String::new();
        for c in span.content.chars() {
            let c_width = if c == '\t' { 4 } else { c.width().unwrap_or(0) };
            if used + c_width > width && used > 0 {
                if !chunk.is_empty() {
                    rows.last_mut()
                        .expect("never empty")
                        .push(Span::styled(std::mem::take(&mut chunk), style));
                }
                rows.push(Vec::new());
                used = 0;
            }
            if c == '\t' {
                chunk.push_str("    ");
            } else {
                chunk.push(c);
            }
            used += c_width;
        }
        if !chunk.is_empty() {
            rows.last_mut()
                .expect("never empty")
                .push(Span::styled(chunk, style));
        }
    }
    rows.into_iter()
        .map(|spans| Line::from(spans).style(line.style))
        .collect()
}

#[cfg(test)]
mod tests {
    use ratatui::style::{Color, Style};

    use super::*;

    fn text(lines: &[Line<'static>]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn selection_covers_the_dragged_cells_across_rows() {
        let mut m = Modal::log("t", "hello world\nsecond line".into());
        m.with_lines(40, |_| ());
        m.select_start(6, 0);
        m.select_to(2, 1);
        assert_eq!(m.selected_text().unwrap(), "world\nsec");
        // dragging backwards selects the same cells
        m.select_start(2, 1);
        m.select_to(6, 0);
        assert_eq!(m.selected_text().unwrap(), "world\nsec");
        m.clear_selection();
        assert!(m.selected_text().is_none());
    }

    #[test]
    fn reversing_columns_splits_spans_and_keeps_text() {
        let line = reverse_cols(Line::raw("abcdef"), 2, 4);
        assert_eq!(text(std::slice::from_ref(&line)), ["abcdef"]);
        let reversed: Vec<_> = line
            .spans
            .iter()
            .filter(|s| s.style.add_modifier.contains(Modifier::REVERSED))
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(reversed, ["cd"]);
    }

    #[test]
    fn detects_the_kind() {
        assert_eq!(Kind::detect("{\"a\":1}"), Kind::Json);
        assert_eq!(Kind::detect("[1,2]"), Kind::Json);
        assert_eq!(Kind::detect("<html><p>x</p></html>"), Kind::Html);
        assert_eq!(Kind::detect("42"), Kind::Text);
        assert_eq!(Kind::detect("hello"), Kind::Text);
    }

    #[test]
    fn json_opens_formatted_and_f_shows_raw() {
        let mut m = Modal::new("{\"a\":[1,2]}".into());
        assert!(m.is_formatted());
        assert_eq!(m.displayed(), "{\n  \"a\": [\n    1,\n    2\n  ]\n}");
        m.toggle_format().unwrap();
        assert!(!m.is_formatted());
        assert_eq!(m.displayed(), "{\"a\":[1,2]}");
    }

    #[test]
    fn f_formats_html() {
        let mut m = Modal::new("<div><p>hi</p></div>".into());
        m.toggle_format().unwrap();
        assert_eq!(m.displayed(), "<div>\n  <p>\n    hi\n  </p>\n</div>");
    }

    #[test]
    fn other_text_is_not_formattable() {
        let mut m = Modal::new("just words".into());
        let err = m.toggle_format().unwrap_err();
        assert!(err.contains("nothing to format"), "{err}");
        assert!(!m.is_formatted());
        assert_eq!(m.displayed(), "just words");
    }

    #[test]
    fn wrapping_keeps_styles_and_respects_width() {
        let red = Style::new().fg(Color::Red);
        let line = Line::from(vec![
            Span::raw("ab"),
            Span::styled("cdef", red),
            Span::raw("g"),
        ]);
        let rows = wrap_line(line, 3);
        assert_eq!(text(&rows), ["abc", "def", "g"]);
        assert_eq!(rows[0].spans[1].style, red);
        assert_eq!(rows[1].spans[0].style, red);
        assert_eq!(rows[2].spans[0].style, Style::new());
    }

    #[test]
    fn wrapping_counts_wide_characters_as_two_columns() {
        let rows = wrap_line(Line::raw("\u{4e2d}\u{6587}\u{5b57}"), 4);
        assert_eq!(text(&rows), ["\u{4e2d}\u{6587}", "\u{5b57}"]);
        assert_eq!(text(&wrap_line(Line::raw(""), 5)), [""]);
    }

    #[test]
    fn scrolling_stops_at_the_end_and_the_start() {
        let mut m = Modal::new((0..100).map(|i| format!("line {i}\n")).collect());
        let total = m.with_lines(20, |l| l.len());
        assert_eq!(total, 100);
        m.set_viewport(total, 10);
        m.scroll_by(-5);
        assert_eq!(m.scroll, 0);
        m.scroll_by(1000);
        assert_eq!(m.scroll, 90);
        m.scroll_to_end();
        assert_eq!(m.scroll, 90);
        m.scroll_to_end();
        m.scroll_page(-1);
        assert_eq!(
            m.scroll, 81,
            "a page is the viewport minus one row of overlap"
        );
    }

    #[test]
    fn wrapped_lines_are_recomputed_when_width_or_view_changes() {
        let mut m = Modal::new("{\"key\":\"a long value that wraps\"}".into());
        m.toggle_format().unwrap(); // JSON opens formatted; look at the raw text first
        let narrow = m.with_lines(10, |l| l.len());
        let wide = m.with_lines(80, |l| l.len());
        assert!(narrow > wide);
        m.toggle_format().unwrap();
        assert!(m.is_formatted());
        assert_eq!(m.with_lines(80, |l| l.len()), 3);
    }

    #[test]
    fn find_counts_matches_and_cycles_on_enter() {
        let mut m = Modal::new("one two\nTwo three\ntwo".into());
        m.with_lines(40, |_| {});
        m.start_search();
        for c in "two".chars() {
            m.search_push(c);
        }
        assert_eq!(m.search_status(), None);
        m.search_submit(false);
        assert_eq!(m.search_status(), Some((1, 3)));
        m.search_submit(false);
        assert_eq!(m.search_status(), Some((2, 3)));
        m.search_submit(false);
        m.search_submit(false);
        assert_eq!(m.search_status(), Some((1, 3)));
        m.search_submit(true);
        assert_eq!(m.search_status(), Some((3, 3)));
    }

    #[test]
    fn find_without_matches_reports_zero() {
        let mut m = Modal::new("hello".into());
        m.with_lines(40, |_| {});
        m.start_search();
        m.search_push('z');
        m.search_submit(false);
        assert_eq!(m.search_status(), Some((0, 0)));
        m.close_search();
        assert!(m.search_highlights().is_empty());
    }
}
