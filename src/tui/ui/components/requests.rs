//! The left panel: stored requests and history.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Tabs};

use crate::client::{Kind, Method, status_name};
use crate::project::TemplateKind;

use crate::history::Summary;
use crate::tui::app::{App, Focus, HistoryRow, NameKind, PanelRow, ProjectRowKind, Tab};

use super::super::layout::*;
use super::*;

pub(crate) fn draw_left(frame: &mut Frame, app: &App, area: Rect) {
    let (requests, log) = left_split(area);
    draw_requests(frame, app, requests);
    draw_log(frame, app, log);
}

pub(crate) fn draw_requests(frame: &mut Frame, app: &App, area: Rect) {
    let focused = app.focus == Focus::List;
    let mut outer = block(&numbered(app, Focus::List, "Requests"), focused);
    // the filter shows on the bottom border, so the rows keep their place
    let searching = matches!(app.tab, Tab::Projects | Tab::History)
        && (app.search_input().is_some() || !app.search_text().is_empty());
    if searching {
        let hint = if app.search_input().is_some() {
            ""
        } else {
            "  Esc clears"
        };
        outer = outer.title_bottom(Line::from(vec![
            Span::styled(" / ", Style::new().fg(Color::Yellow)),
            Span::raw(app.search_text().to_owned()),
            Span::styled(format!("{hint} "), Style::new().fg(Color::DarkGray)),
        ]));
    }
    frame.render_widget(outer, area);
    if searching
        && focused
        && let Some(input) = app.search_input()
    {
        let x = (area.x + 3 + input.cursor().1 as u16).min(area.right().saturating_sub(2));
        frame.set_cursor_position(ratatui::layout::Position::new(
            x,
            area.bottom().saturating_sub(1),
        ));
    }

    let (tabs, list) = left_areas(area);
    // The Stored tab is hidden; Projects and History are shown.
    let selected = match app.tab {
        Tab::Projects | Tab::Stored => 0,
        Tab::History => 1,
    };
    frame.render_widget(
        Tabs::new(["Projects", "History"])
            .select(selected)
            .highlight_style(
                Style::new()
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
                    .fg(Color::Yellow),
            )
            .divider("|"),
        tabs,
    );

    let (items, selected_row) = match app.tab {
        Tab::Projects => project_rows(app),
        Tab::Stored => stored_rows(app),
        Tab::History => history_rows(app, list.width as usize),
    };
    let mut state = ListState::default()
        .with_selected(selected_row)
        .with_offset(app.left_offset(selected_row, list.height));
    let highlight = match (focused, app.tab) {
        // the same colors as selected text
        (true, Tab::Projects) => SELECTION.add_modifier(Modifier::BOLD),
        (true, _) => Style::new()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
        (false, _) => Style::new().add_modifier(Modifier::BOLD),
    };
    frame.render_stateful_widget(
        List::new(items).highlight_style(highlight),
        list,
        &mut state,
    );
    if let (Tab::Projects, Some(name)) = (app.tab, &app.naming)
        && focused
        && let Some(sel) = selected_row
    {
        // the name is typed on the create row, after the two-column "+ " marker
        let col = name.cursor().1 as u16;
        let depth = match app.panel_rows().get(sel) {
            Some(PanelRow::Naming { depth }) => *depth as u16 * 2,
            _ => 0,
        };
        let x = (list.x + 2 + depth + col).min(list.right().saturating_sub(1));
        let y = list.y + sel.saturating_sub(state.offset()) as u16;
        frame.set_cursor_position(ratatui::layout::Position::new(x, y));
    }
}

/// The row a name is typed on: `+ name ⏎`, with a soft placeholder while empty.
fn naming_line(app: &App, kind: NameKind, indent: usize) -> Option<Line<'static>> {
    let name = app.naming.as_ref().filter(|_| app.naming_kind == kind)?;
    let typed = name.lines().join(" ");
    let soft = Style::new().fg(Color::DarkGray);
    let mut spans = vec![
        Span::raw("  ".repeat(indent)),
        Span::styled("+ ", Style::new().fg(Color::Green)),
    ];
    if typed.is_empty() {
        spans.push(Span::styled(
            match kind {
                NameKind::Project => "Project name",
                NameKind::Directory => "Directory name",
                NameKind::Request => "Request name",
            },
            soft,
        ));
    } else {
        spans.push(Span::raw(typed));
    }
    spans.push(Span::styled(" \u{23ce}", Style::new().fg(Color::Gray)));
    Some(Line::from(spans))
}

pub(crate) fn project_rows(app: &App) -> (Vec<ListItem<'static>>, Option<usize>) {
    let green = Style::new().fg(Color::Green);
    // light enough to read on the blue selection
    let gray = Style::new().fg(Color::Gray);
    let rows = app
        .panel_rows()
        .into_iter()
        .map(|row| -> Line<'static> {
            let r = match row {
                PanelRow::CreateProject => {
                    return match naming_line(app, NameKind::Project, 0) {
                        Some(line) => line,
                        None => Line::styled("+ Create project", green),
                    };
                }
                PanelRow::CreateDirectory => {
                    return Line::from(vec![
                        Span::styled("+ Create directory", green),
                        Span::styled("  Ctrl+Shift+D", gray),
                    ]);
                }
                PanelRow::CreateRequest => {
                    return Line::from(vec![
                        Span::styled("+ Create request", green),
                        Span::styled("  Ctrl+Shift+R", gray),
                    ]);
                }
                PanelRow::Naming { depth } => {
                    return naming_line(app, app.naming_kind, depth).unwrap_or_default();
                }
                PanelRow::Node(r) => r,
            };
            let indent = Span::raw("  ".repeat(r.depth));
            let name = if r.name.is_empty() {
                "(untitled)".to_owned()
            } else {
                r.name.clone()
            };
            let folder = |open: bool, bold: bool, icon: &str| {
                let style = Style::new().fg(Color::Cyan);
                let style = if bold {
                    style.add_modifier(Modifier::BOLD)
                } else {
                    style
                };
                vec![
                    indent.clone(),
                    Span::raw(if open { "\u{25bc} " } else { "\u{25b6} " }),
                    Span::styled(format!("{icon} {name}"), style),
                ]
            };
            Line::from(match &r.kind {
                ProjectRowKind::Project { open } => folder(*open, true, "\u{2731}"),
                ProjectRowKind::Directory { open } => folder(*open, false, "\u{2756}"),
                ProjectRowKind::Request { method } => {
                    let m = match method.parse::<Method>() {
                        Ok(m) => method_span(m),
                        Err(_) => Span::raw(format!("{method:<6}")),
                    };
                    let active = app.active_request_id() == Some(r.id.as_str());
                    let name_style = if active {
                        Style::new().fg(Color::Green).add_modifier(Modifier::BOLD)
                    } else {
                        Style::new()
                    };
                    vec![
                        indent,
                        Span::styled(
                            if active { "\u{25cf} " } else { "\u{269b} " },
                            Style::new().fg(if active { Color::Green } else { Color::Yellow }),
                        ),
                        m,
                        Span::styled(format!(" {name}"), name_style),
                    ]
                }
            })
        })
        .enumerate()
        .map(|(i, line)| {
            // the selected row takes the highlight's colors, as selected text does
            ListItem::new(if app.focus == Focus::List && i == app.projects_sel {
                uncolored(line)
            } else {
                line
            })
        })
        .collect();
    (rows, Some(app.projects_sel))
}

/// `line` without its colors, so the highlight's own colors show.
fn uncolored(line: Line<'static>) -> Line<'static> {
    Line::from(
        line.spans
            .into_iter()
            .map(|mut span| {
                span.style.fg = None;
                span
            })
            .collect::<Vec<_>>(),
    )
}

pub(crate) fn stored_rows(app: &App) -> (Vec<ListItem<'static>>, Option<usize>) {
    if app.templates.is_empty() {
        return (vec![dim("no templates in ~/.hozd/projects")], None);
    }
    let mut rows = Vec::new();
    let mut selected = None;
    let mut last_project: Option<&str> = None;
    for (i, t) in app.templates.iter().enumerate() {
        if last_project != Some(t.project.as_str()) {
            rows.push(ListItem::new(Line::styled(
                format!("{}/", t.project),
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            )));
            last_project = Some(&t.project);
        }
        if i == app.stored_sel {
            selected = Some(rows.len());
        }
        rows.push(ListItem::new(Line::from(vec![
            Span::raw("  "),
            match &t.template.kind {
                TemplateKind::Http(h) => method_span(h.method),
                TemplateKind::Grpc(_) => Span::styled("gRPC  ", Style::new().fg(Color::Magenta)),
                TemplateKind::Ws(_) => Span::styled("WS   ", Style::new().fg(Color::Green)),
                TemplateKind::Graphql(_) => {
                    Span::styled("GQL  ", Style::new().fg(Color::LightMagenta))
                }
                TemplateKind::Kafka(_) => Span::styled("Kafka ", Style::new().fg(Color::Blue)),
            },
            Span::raw(format!(" {}", t.template.name)),
        ])));
    }
    (rows, selected)
}

pub(crate) fn history_rows(app: &App, width: usize) -> (Vec<ListItem<'static>>, Option<usize>) {
    if app.history.is_empty() {
        return (vec![dim("no requests sent yet")], None);
    }
    let selected = app.history_sel;
    // the path of the group whose entries are being listed
    let mut group_dir: Option<String> = None;
    let rows = app
        .history_rows()
        .into_iter()
        .enumerate()
        .map(|(at, row)| {
            // only the highlighted row scrolls its long text
            let tick = (at == selected).then_some(app.frame);
            match &row {
                HistoryRow::Path { dir, .. } => group_dir = Some(dir.clone()),
                HistoryRow::Entry(_) => {}
                _ => group_dir = None,
            }
            let line = match row {
                HistoryRow::Day { day, open } => Line::from(vec![
                    Span::raw(if open { "\u{25bc} " } else { "\u{25b6} " }),
                    Span::styled(day, Style::new().add_modifier(Modifier::BOLD)),
                ]),
                HistoryRow::Host { host, open, .. } => Line::from(vec![
                    Span::raw("  "),
                    Span::raw(if open { "\u{25bc} " } else { "\u{25b6} " }),
                    Span::styled(
                        host,
                        Style::new()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                    ),
                ]),
                HistoryRow::Path { dir, open, .. } => {
                    let head = 4;
                    Line::from(vec![
                        Span::raw("    "),
                        Span::raw(if open { "\u{25bc} " } else { "\u{25b6} " }),
                        Span::styled(
                            marquee(&dir, width.saturating_sub(head + 2), tick),
                            Style::new().fg(Color::Cyan),
                        ),
                    ])
                }
                HistoryRow::Entry(i) => {
                    // under a path group only the last segment is shown
                    let grouped =
                        group_dir.is_some() && app.history[i].path_dir() == group_dir.as_deref();
                    let indent = if grouped { 6 } else { 4 };
                    let mut line =
                        entry_line(&app.history[i], grouped, width.saturating_sub(indent), tick);
                    line.spans.insert(0, Span::raw(" ".repeat(indent)));
                    line
                }
            };
            ListItem::new(line)
        })
        .collect();
    (rows, Some(selected))
}

/// One request under its host: status, method, and the URI instead of the full URL.
fn entry_line(s: &Summary, grouped: bool, room: usize, tick: Option<usize>) -> Line<'static> {
    let status = |code: Option<u16>| match code {
        Some(code) => Span::styled(code.to_string(), status_style(code)),
        None => Span::styled("ERR", Style::new().fg(Color::Red)),
    };
    let (status, tag, target) = match s.kind {
        Kind::Http => {
            let method = match s.method.parse::<Method>() {
                Ok(method) => method_span(method),
                Err(_) => Span::raw(format!("{:<6}", s.method)),
            };
            let target = if grouped { s.last_segment() } else { s.uri() };
            (status(s.status), method, format!(" {target}"))
        }
        Kind::Graphql => (
            status(s.status),
            Span::styled("GQL  ", Style::new().fg(Color::LightMagenta)),
            s.uri().to_owned(),
        ),
        Kind::Ws => (
            status(s.status),
            Span::styled("WS   ", Style::new().fg(Color::Green)),
            s.uri().to_owned(),
        ),
        Kind::Kafka => (
            match s.status {
                Some(_) => Span::styled("OK", Style::new().fg(Color::Green)),
                None => Span::styled("ERR", Style::new().fg(Color::Red)),
            },
            Span::styled("Kafka ", Style::new().fg(Color::Blue)),
            s.method.clone(),
        ),
        Kind::Grpc => {
            let status = match s.status {
                Some(0) => Span::styled("OK", Style::new().fg(Color::Green)),
                Some(code) => {
                    Span::styled(status_name(i32::from(code)), Style::new().fg(Color::Red))
                }
                None => Span::styled("ERR", Style::new().fg(Color::Red)),
            };
            (
                status,
                Span::styled("gRPC ", Style::new().fg(Color::Magenta)),
                short_method(&s.method).to_owned(),
            )
        }
    };
    // what is left of the row after the status and method
    let head = 2 + status.width() + 1 + tag.width();
    Line::from(vec![
        Span::raw("  "),
        status,
        Span::raw(" "),
        tag,
        Span::raw(marquee(&target, room.saturating_sub(head), tick)),
    ])
}

/// `text` as it fits `width` columns: whole when it fits, otherwise cut, or while `tick`
/// is given scrolled along, with a pause and a gap before it wraps around.
pub(crate) fn marquee(text: &str, width: usize, tick: Option<usize>) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= width || width == 0 {
        return text.to_owned();
    }
    let Some(tick) = tick else {
        let kept: String = chars.iter().take(width - 1).collect();
        return format!("{kept}…");
    };
    const GAP: usize = 4;
    const PAUSE: usize = 6;
    let cycle = chars.len() + GAP;
    // rest on the start for a moment, then move one column per tick
    let at = (tick % (cycle + PAUSE)).saturating_sub(PAUSE);
    (0..width)
        .map(|i| {
            let j = (at + i) % cycle;
            chars.get(j).copied().unwrap_or(' ')
        })
        .collect()
}

/// `user.v1.UserService/GetUser` -> `UserService/GetUser`.
pub(crate) fn short_method(full: &str) -> &str {
    let service_end = full.find('/').unwrap_or(full.len());
    let start = full[..service_end].rfind('.').map_or(0, |i| i + 1);
    &full[start..]
}

pub(crate) fn dim(text: &str) -> ListItem<'static> {
    ListItem::new(Line::styled(
        text.to_owned(),
        Style::new().fg(Color::DarkGray),
    ))
}

pub(crate) fn method_span(method: Method) -> Span<'static> {
    let color = match method {
        Method::Get => Color::Green,
        Method::Post => Color::Yellow,
        Method::Put | Method::Patch => Color::Blue,
        Method::Delete => Color::Red,
        Method::Head | Method::Options => Color::Magenta,
    };
    Span::styled(format!("{:<6}", method.as_str()), Style::new().fg(color))
}

/// The color a status code is drawn in (pill background and description text).
pub(crate) fn status_color(code: u16) -> Color {
    match code {
        200..=299 => Color::Rgb(46, 160, 67),
        300..=399 => Color::Rgb(0, 160, 190),
        400..=499 => Color::Rgb(210, 153, 34),
        _ => Color::Rgb(218, 54, 51),
    }
}

/// Black or white, whichever reads better on `bg` (WCAG relative luminance).
pub(crate) fn contrast_fg(bg: Color) -> Color {
    let Color::Rgb(r, g, b) = bg else {
        return Color::White;
    };
    let lin = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
    // contrast with white is 1.05 / (lum + .05); with black (lum + .05) / .05
    if (lum + 0.05) / 0.05 > 1.05 / (lum + 0.05) {
        Color::Black
    } else {
        Color::White
    }
}

pub(crate) fn status_style(code: u16) -> Style {
    Style::new().fg(match code {
        200..=299 => Color::Green,
        300..=399 => Color::Cyan,
        400..=499 => Color::Yellow,
        _ => Color::Red,
    })
}
