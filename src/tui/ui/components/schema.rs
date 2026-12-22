//! The schema box and the selected method / operation boxes.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::client::kafka::redact_url;
use crate::client::{SchemaSource, ValueFormat};

use crate::tui::app::{App, Focus, SchemaMode};

use super::*;

/// gRPC: where the schema comes from, and what was loaded from it.
pub(crate) fn draw_schema(
    frame: &mut Frame,
    app: &App,
    request: &crate::tui::app::RequestView,
    previewing: bool,
    area: Rect,
) {
    let status = if previewing {
        None
    } else {
        Some(app.schema_status())
    };
    let mut block = block(
        &numbered(app, Focus::Schema, "Schema"),
        app.focus == Focus::Schema,
    );
    if let Some(status) = status {
        block = block.title_top(
            Line::styled(format!(" {status} "), Style::new().fg(Color::DarkGray)).right_aligned(),
        );
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let file_mode = match (previewing, &request.grpc.schema) {
        (true, SchemaSource::File(_)) => true,
        (true, SchemaSource::Reflection) => false,
        (false, _) => app.schema_mode == SchemaMode::File,
    };
    if file_mode && !previewing {
        if app.schema_path_text().is_empty() && app.focus != Focus::Schema {
            frame.render_widget(
                Paragraph::new(Line::styled(
                    "file: path to a .proto, .bin, .pb or .desc (Ctrl+O: reflection)",
                    Style::new().fg(Color::DarkGray),
                )),
                inner,
            );
        } else {
            render_editor(
                frame,
                &app.schema_path,
                inner,
                app.focus == Focus::Schema,
                Syntax::Plain,
            );
        }
    } else if let (true, SchemaSource::File(path)) = (previewing, &request.grpc.schema) {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("file: ", Style::new().fg(Color::Cyan)),
                Span::raw(path.to_string_lossy().into_owned()),
            ])),
            inner,
        );
    } else {
        let hint = if previewing {
            ""
        } else {
            "  (Ctrl+O: use a file, Ctrl+L: load)"
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("reflection", Style::new().fg(Color::Cyan)),
                Span::styled(hint, Style::new().fg(Color::DarkGray)),
            ])),
            inner,
        );
    }
}

/// gRPC: the selected `service/method` and its call kind.
pub(crate) fn draw_rpc(
    frame: &mut Frame,
    app: &App,
    request: &crate::tui::app::RequestView,
    previewing: bool,
    area: Rect,
) {
    let title = if previewing {
        "Method (preview)"
    } else {
        "Method (Enter: pick)"
    };
    let block = block(
        &numbered(app, Focus::Method, title),
        app.focus == Focus::Method,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let line = if request.grpc.method.is_empty() {
        Line::styled(
            "none selected: load the schema, then pick a method",
            Style::new().fg(Color::DarkGray),
        )
    } else {
        let mut spans = vec![Span::styled(
            request.grpc.method.clone(),
            Style::new().fg(Color::Yellow),
        )];
        if let Some(kind) = app.method_kind(&request.grpc.method) {
            spans.push(Span::styled(
                format!("  [{}]", kind.label()),
                Style::new().fg(Color::Magenta),
            ));
        }
        Line::from(spans)
    };
    frame.render_widget(Paragraph::new(line), inner);
}

/// GraphQL: the selected `Query/field`, picked from the introspected schema.
pub(crate) fn draw_operation(
    frame: &mut Frame,
    app: &App,
    request: &crate::tui::app::RequestView,
    previewing: bool,
    area: Rect,
) {
    let title = if previewing {
        "Operation (preview)"
    } else {
        "Operation (Enter: pick, Ctrl+L: introspect)"
    };
    let mut block = block(
        &numbered(app, Focus::Method, title),
        app.focus == Focus::Method,
    );
    if !previewing {
        block = block.title_top(
            Line::styled(
                format!(" {} ", app.schema_status()),
                Style::new().fg(Color::DarkGray),
            )
            .right_aligned(),
        );
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let line = if request.grpc.method.is_empty() {
        Line::styled(
            "none selected: introspect the endpoint, then pick a query or mutation",
            Style::new().fg(Color::DarkGray),
        )
    } else {
        Line::styled(request.grpc.method.clone(), Style::new().fg(Color::Yellow))
    };
    frame.render_widget(Paragraph::new(line), inner);
}

/// Kafka: the topic, typed or picked.
pub(crate) fn draw_topic(
    frame: &mut Frame,
    app: &App,
    request: &crate::tui::app::RequestView,
    previewing: bool,
    area: Rect,
) {
    let title = if previewing {
        "Topic (preview)"
    } else {
        "Topic"
    };
    let focused = app.focus == Focus::Method;
    let block = block(&numbered(app, Focus::Method, title), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let hint = |text: &'static str| Line::styled(text, Style::new().fg(Color::DarkGray));
    if previewing {
        frame.render_widget(Paragraph::new(request.kafka.topic.clone()), inner);
    } else if app.topic_text().is_empty() && !focused {
        frame.render_widget(
            Paragraph::new(hint("type a name (Ctrl+L, Ctrl+P: pick)")),
            inner,
        );
    } else {
        render_editor(frame, &app.kafka.topic, inner, focused, Syntax::Plain);
    }
}

/// Kafka: `auto` or a partition number, with the partition count once discovered.
pub(crate) fn draw_partition(
    frame: &mut Frame,
    app: &App,
    request: &crate::tui::app::RequestView,
    previewing: bool,
    area: Rect,
) {
    let block = block(
        &numbered(app, Focus::Partition, "Partition"),
        app.focus == Focus::Partition,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut spans = vec![Span::styled(
        request
            .kafka
            .partition
            .map_or_else(|| "auto".to_owned(), |p| p.to_string()),
        Style::new().fg(Color::Yellow),
    )];
    if let Some(count) = app.partition_count().filter(|_| !previewing) {
        spans.push(Span::styled(
            format!(" of {count}"),
            Style::new().fg(Color::DarkGray),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), inner);
}

/// Kafka: the value format, and the schema file or registry it encodes with.
pub(crate) fn draw_format(
    frame: &mut Frame,
    app: &App,
    request: &crate::tui::app::RequestView,
    previewing: bool,
    area: Rect,
) {
    let format = &request.kafka.format;
    let focused = app.focus == Focus::Schema;
    let title = format!("Format: {}", format.label());
    let mut block = block(&numbered(app, Focus::Schema, &title), focused);
    if let ValueFormat::AvroRegistry { subject, .. } = format {
        let subject = subject.as_deref().unwrap_or("<topic>-value");
        block = block.title_bottom(
            Line::styled(
                format!(" subject: {subject} "),
                Style::new().fg(Color::DarkGray),
            )
            .right_aligned(),
        );
    }
    if matches!(
        format,
        ValueFormat::AvroFile(_) | ValueFormat::AvroRegistry { .. }
    ) {
        let state = if request.kafka.human_readable {
            "on"
        } else {
            "off"
        };
        block = block.title_bottom(Line::styled(
            format!(" human-readable: {state} (Ctrl+Y) "),
            Style::new().fg(Color::DarkGray),
        ));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let (editor, shown, hint) = match format {
        ValueFormat::Text => (None, String::new(), "sent as typed (Ctrl+O: next format)"),
        ValueFormat::Json => (
            None,
            String::new(),
            "validated, sent compact (Ctrl+O: next format)",
        ),
        ValueFormat::AvroFile(path) => (
            Some(&app.kafka.avro_path),
            path.to_string_lossy().into_owned(),
            "path to an .avsc file (Enter: load)",
        ),
        ValueFormat::AvroRegistry { url, .. } => (
            Some(&app.kafka.registry),
            redact_url(url),
            "http://localhost:8081 (Enter: load)",
        ),
    };
    // a password in the registry URL is only shown while it is being edited
    let masked = matches!(format, ValueFormat::AvroRegistry { url, .. } if redact_url(url) != *url);
    match editor {
        Some(editor) if !previewing && (focused || (!shown.is_empty() && !masked)) => {
            render_editor(frame, editor, inner, focused, Syntax::Plain);
        }
        _ if !shown.is_empty() => frame.render_widget(Paragraph::new(shown), inner),
        _ => frame.render_widget(
            Paragraph::new(Line::styled(hint, Style::new().fg(Color::DarkGray))),
            inner,
        ),
    }
}
