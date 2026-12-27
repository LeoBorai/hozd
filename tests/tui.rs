use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
mod support;

use hozd::client::{FakeClient, FakeGrpc, Header, HttpRequest, HttpResponse, Method, Request};
use hozd::history::{History, Outcome};
use hozd::project::load_projects;
use hozd::tui::log::Level;
use hozd::tui::{App, CenterTab, Focus, Msg, Tab, ui};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

struct Harness {
    app: App,
    rx: UnboundedReceiver<Msg>,
    fake: Arc<FakeClient>,
    grpc: Arc<FakeGrpc>,
    store: History,
    _tmp: tempfile::TempDir,
}

fn ok_response() -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![Header::new("x-h", "1")],
        body: "{\"x\":1}".into(),
        elapsed: Duration::from_millis(7),
        image: None,
    }
}

async fn harness_with(
    reply: Result<HttpResponse, hozd::client::ClientError>,
    projects: Option<&str>,
) -> Harness {
    harness_full(reply, projects, FakeGrpc::default()).await
}

async fn harness_full(
    reply: Result<HttpResponse, hozd::client::ClientError>,
    projects: Option<&str>,
    grpc: FakeGrpc,
) -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let store = History::open(&tmp.path().join("db.sqlite3")).await.unwrap();
    let fake = Arc::new(FakeClient::new(reply));
    let grpc = Arc::new(grpc);
    let (tx, rx) = unbounded_channel();
    let loaded = projects
        .map(|_| load_projects(&tmp.path().join("projects")))
        .unwrap_or_default();
    let mut app = App::new(fake.clone(), grpc.clone(), store.clone(), loaded, tx);
    // Most tests predate the Projects tab and drive the History layout.
    app.set_tab(Tab::History);
    Harness {
        app,
        rx,
        fake,
        grpc,
        store,
        _tmp: tmp,
    }
}

async fn harness() -> Harness {
    harness_with(Ok(ok_response()), None).await
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        app.handle_key(key(KeyCode::Char(c)));
    }
}

/// Applies background messages until `done` holds.
async fn pump(h: &mut Harness, done: impl Fn(&App) -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !done(&h.app) {
            let msg = h.rx.recv().await.expect("channel open");
            h.app.update(msg);
        }
    })
    .await
    .expect("timed out waiting for app state");
}

fn render(app: &App, w: u16, h: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| ui::draw(f, app)).unwrap();
    terminal.backend().buffer().clone()
}

fn text(buf: &Buffer) -> String {
    let w = buf.area.width as usize;
    buf.content()
        .chunks(w)
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- layout ------------------------------------------------------------

#[test]
fn panels_are_3_6_3_of_12_columns() {
    let [l, c, r] = ui::panel_areas(Rect::new(0, 0, 120, 29));
    assert_eq!((l.width, c.width, r.width), (30, 60, 30));
    assert_eq!((l.x, c.x, r.x), (0, 30, 90));
}

#[tokio::test]
async fn left_panel_splits_50_50_with_logs_below() {
    let mut h = harness().await;
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("Requests") && out.contains("Logs") && out.contains("ready"));
    h.app.log.push(Level::Error, "boom");
    assert!(text(&render(&h.app, 120, 30)).contains("boom"));
    // 29 main rows: requests take 15 (2 borders + tab row leave 12 for the list)
    assert_eq!(ui::areas(SCREEN).list.height, 12);
}

#[tokio::test]
async fn ctrl_e_and_a_click_open_the_log_in_the_reading_panel() {
    let mut h = harness().await;
    for i in 0..60 {
        h.app.log.push(Level::Info, format!("event {i}"));
    }
    h.app
        .handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains(" Logs ") && out.contains("event 59"), "{out}");
    assert!(!out.contains("event 0\n"), "{out}");
    h.app.handle_key(key(KeyCode::Esc));
    assert!(h.app.modal.is_none());

    let a = ui::areas(SCREEN);
    click(&mut h.app, a.logs.x + 2, a.logs.y + 2);
    assert!(h.app.modal.is_some());
}

#[tokio::test]
async fn dragging_in_the_reading_panel_selects_and_copies() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let mut h = harness().await;
    h.app.log.push(Level::Info, "alpha beta gamma");
    h.app
        .handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL));
    render(&h.app, 120, 30); // sets the viewport
    let view = ui::inner(ui::modal_area(SCREEN));
    let mouse = |kind, x, y| MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    // the last logged line ("alpha beta gamma") sits after "HH:MM:SS INFO  " (15 cols)
    let rows = h.app.log.len() as u16;
    let y = view.y + rows - 1;
    let start = view.x + 15;
    h.app.handle_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), start, y),
        SCREEN,
    );
    h.app.handle_mouse(
        mouse(MouseEventKind::Drag(MouseButton::Left), start + 4, y),
        SCREEN,
    );
    assert!(text(&render(&h.app, 120, 30)).contains("alpha"));
    h.app.handle_mouse(
        mouse(MouseEventKind::Up(MouseButton::Left), start + 4, y),
        SCREEN,
    );
    assert_eq!(h.app.take_clipboard().as_deref(), Some("alpha"));
    assert!(h.app.modal.is_some());

    // a plain click copies nothing
    h.app.handle_mouse(
        mouse(MouseEventKind::Down(MouseButton::Left), start, y),
        SCREEN,
    );
    h.app.handle_mouse(
        mouse(MouseEventKind::Up(MouseButton::Left), start, y),
        SCREEN,
    );
    assert_eq!(h.app.take_clipboard(), None);
}

#[tokio::test]
async fn the_schema_file_input_suggests_paths_and_tab_accepts() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("demo.proto"), "").unwrap();
    std::fs::write(dir.path().join("notes.txt"), "").unwrap();
    std::fs::create_dir(dir.path().join("deps")).unwrap();
    let root = dir.path().to_str().unwrap().to_owned();

    let mut h = harness().await;
    h.app.handle_key(ctrl('g'));
    h.app.handle_key(ctrl('g'));
    h.app.handle_key(ctrl('o')); // file mode, focus on the path input
    assert_eq!(h.app.focus, Focus::Schema);
    type_text(&mut h.app, &format!("{root}/d"));

    let shown: Vec<&str> = h
        .app
        .suggestions
        .items
        .iter()
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(
        shown,
        [format!("{root}/deps/"), format!("{root}/demo.proto")]
    );
    // however long the directory is (macOS temp dirs are), the end of each path shows
    let drawn = text(&render(&h.app, 120, 30));
    assert!(
        drawn.contains("demo.proto") && drawn.contains("deps/"),
        "{drawn}"
    );

    // Down moves onto the list, Tab accepts that one instead of leaving the input
    h.app.handle_key(key(KeyCode::Down));
    h.app.handle_key(key(KeyCode::Down));
    h.app.handle_key(key(KeyCode::Tab));
    assert_eq!(h.app.schema_path_text(), format!("{root}/demo.proto"));
    assert_eq!(h.app.focus, Focus::Schema);
    assert!(
        h.app.suggestions.items.is_empty(),
        "nothing left to suggest"
    );

    // with no suggestions Tab moves on as usual
    h.app.handle_key(key(KeyCode::Tab));
    assert_ne!(h.app.focus, Focus::Schema);

    // leaving the input hides the list
    h.app.handle_key(key(KeyCode::BackTab));
    type_text(&mut h.app, "x");
    h.app.handle_key(key(KeyCode::Esc));
    assert!(h.app.suggestions.items.is_empty());
}

#[tokio::test]
async fn left_panel_shows_projects_and_history_tabs_with_empty_hints() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("Projects") && out.contains("History") && !out.contains("Stored"));
    assert!(out.contains("Create project"), "{out}");
    h.app.set_tab(Tab::History);
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("no requests sent yet"));

    h.app.handle_key(key(KeyCode::Char('[')));
    assert_eq!(h.app.tab, Tab::Projects, "`[` skips the hidden Stored tab");
    h.app.handle_key(key(KeyCode::Char(']')));
    assert_eq!(h.app.tab, Tab::History, "`]` skips the hidden Stored tab");
}

#[tokio::test]
async fn stored_tab_groups_templates_by_project() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("projects/api/users");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("create.toml"),
        "name = \"Create user\"\nmethod = \"POST\"\nurl = \"http://x/users\"\nbody = '''\n{\"n\": 1}\n'''\n",
    )
    .unwrap();
    let store = History::open(&tmp.path().join("db.sqlite3")).await.unwrap();
    let (tx, _rx) = unbounded_channel();
    let mut app = App::new(
        Arc::new(FakeClient::new(Ok(ok_response()))),
        Arc::new(FakeGrpc::default()),
        store,
        load_projects(&tmp.path().join("projects")),
        tx,
    );
    app.set_tab(Tab::Stored);
    let out = text(&render(&app, 120, 30));
    assert!(out.contains("api/") && out.contains("Create user"), "{out}");
}

#[tokio::test]
async fn slash_filters_projects_by_request_name() {
    use hozd::model::{Project, Request, RestRequest};

    let mut h = harness().await;
    let mut users = Project::new("users-api");
    users
        .requests
        .push(Request::rest("Create user", RestRequest::default()));
    let mut shop = Project::new("shop-api");
    shop.requests
        .push(Request::rest("List orders", RestRequest::default()));
    h.app.projects = vec![users, shop];
    h.app.set_tab(Tab::Projects);
    h.app.focus = Focus::List;
    assert_eq!(h.app.project_rows().len(), 2);

    h.app.handle_key(key(KeyCode::Char('/')));
    type_text(&mut h.app, "ORDER");
    let rows = h.app.project_rows();
    // the matching project opens to show its request
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].name, "shop-api");
    assert_eq!(rows[1].name, "List orders");
    assert!(text(&render(&h.app, 120, 30)).contains("/ ORDER"));

    // Enter keeps the filter, Esc clears it
    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!(h.app.project_rows().len(), 2);
    h.app.handle_key(key(KeyCode::Esc));
    assert_eq!(h.app.project_rows().len(), 2);
}

#[tokio::test]
async fn history_groups_requests_by_path_and_lists_last_segments() {
    use hozd::client::Kind;
    use hozd::history::Summary;
    use hozd::tui::{HistoryRow, Msg};

    let mut h = harness().await;
    let sum = |id: i64, url: &str, status: u16| Summary {
        id,
        kind: Kind::Http,
        method: "GET".into(),
        url: url.into(),
        status: Some(status),
        day: "2026-01-01".into(),
    };
    h.app.update(Msg::History(vec![
        sum(4, "http://h/goo/foo", 200),
        sum(3, "http://h/goo/bar?x=1", 404),
        sum(2, "http://h/other/one", 200),
        sum(1, "http://h/a/b/c/d", 200),
    ]));
    h.app.set_tab(Tab::History);
    let rows = h.app.history_rows();
    let groups: Vec<_> = rows
        .iter()
        .filter_map(|r| match r {
            HistoryRow::Path { dir, .. } => Some(dir.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(groups, ["/goo"], "{rows:?}");
    let out = text(&render(&h.app, 200, 30));
    assert!(
        out.contains("/goo") && out.contains("bar?x=1") && out.contains("/other/one"),
        "{out}"
    );
}

#[tokio::test]
async fn slash_filters_history_and_the_help_hints_it() {
    use hozd::client::Kind;
    use hozd::history::Summary;

    let mut h = harness().await;
    let sum = |id: i64, url: &str, status: u16| Summary {
        id,
        kind: Kind::Http,
        method: "GET".into(),
        url: url.into(),
        status: Some(status),
        day: "2026-01-01".into(),
    };
    h.app.update(Msg::History(vec![
        sum(2, "http://h/users/7", 200),
        sum(1, "http://h/orders/9", 404),
    ]));
    h.app.set_tab(Tab::History);
    h.app.focus = Focus::List;
    assert!(text(&render(&h.app, 140, 30)).contains("/ search"));

    h.app.handle_key(key(KeyCode::Char('/')));
    type_text(&mut h.app, "orders");
    let entries = |app: &App| {
        app.history_rows()
            .iter()
            .filter(|r| matches!(r, hozd::tui::HistoryRow::Entry(_)))
            .count()
    };
    assert_eq!(entries(&h.app), 1);
    assert!(text(&render(&h.app, 140, 30)).contains("/ orders"));
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(key(KeyCode::Esc));
    assert_eq!(entries(&h.app), 2);
}

#[tokio::test]
async fn ctrl_s_in_the_response_saves_it_to_a_file() {
    let mut h = harness().await;
    h.app.update(Msg::Sent(Outcome::Response(ok_response())));
    h.app.focus = Focus::Response;
    h.app.handle_key(ctrl('s'));
    let export = h.app.export.as_ref().expect("the export prompt opens");
    let name = export.input.lines().join("");
    assert!(name.ends_with(&format!(".{}", export.ext)), "{name}");
    let screen = text(&render(&h.app, 120, 30));
    assert!(screen.contains("Save response"));
    // the prompt keeps clear of the response column: the body is still in sight
    assert!(screen.contains("\"x\": 1"), "{screen}");
    // the full path it is written to: the working directory and the default name
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(export.target(), cwd.join(&name));
    assert!(screen.contains("saves to"), "{screen}");

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.txt");
    h.app.handle_key(ctrl('a'));
    type_text(&mut h.app, target.to_str().unwrap());
    assert_eq!(h.app.export.as_ref().unwrap().target(), target);
    // Ctrl+S saves, like Enter
    h.app.handle_key(ctrl('s'));
    assert!(h.app.export.is_none(), "{:?}", h.app.notice);
    assert!(target.exists());

    // an existing file is only replaced by a second Enter
    h.app.handle_key(ctrl('s'));
    h.app.handle_key(ctrl('a'));
    type_text(&mut h.app, target.to_str().unwrap());
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.export.as_ref().is_some_and(|e| e.error.is_some()));
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.export.is_none());
}

// ---- editor ------------------------------------------------------------

#[tokio::test]
async fn building_a_request_highlights_json_body() {
    let mut h = harness().await;
    h.app.method = Method::Post;
    h.app.handle_key(key(KeyCode::Tab)); // URL
    type_text(&mut h.app, "http://x/y");
    h.app.handle_key(key(KeyCode::Tab)); // Body
    assert_eq!(h.app.focus, Focus::Body);
    type_text(&mut h.app, "{\"a\": 1}");

    let req = h.app.editor_request();
    assert_eq!((req.method, req.url.as_str()), (Method::Post, "http://x/y"));
    assert_eq!(
        req.body.as_ref().and_then(hozd::client::Body::as_text),
        Some("{\"a\": 1}")
    );

    let buf = render(&h.app, 120, 30);
    let styled = |sym: &str, color: Color| {
        buf.content()
            .iter()
            .any(|c| c.symbol() == sym && c.fg == color)
    };
    assert!(styled("1", Color::Yellow), "number styled");
    assert!(styled("a", Color::Cyan), "key styled");
}

#[tokio::test]
async fn graphql_body_is_highlighted_as_graphql() {
    let mut h = harness().await;
    while h.app.kind != Kind::Graphql {
        h.app.handle_key(ctrl('g'));
    }
    while h.app.focus != Focus::Body {
        h.app.handle_key(key(KeyCode::Tab));
    }
    type_text(&mut h.app, "query Q($id: ID) @live { user }");

    let buf = render(&h.app, 120, 30);
    let styled = |sym: &str, color: Color| {
        buf.content()
            .iter()
            .any(|c| c.symbol() == sym && c.fg == color)
    };
    assert!(styled("q", Color::Magenta), "keyword styled");
    assert!(styled("$", Color::LightRed), "variable styled");
    assert!(styled("I", Color::LightBlue), "type styled");
    assert!(styled("@", Color::LightMagenta), "directive styled");
    assert!(styled("u", Color::Cyan), "field styled");
}

// ---- send ----------------------------------------------------------------

#[tokio::test]
async fn send_is_non_blocking_then_records_history_and_shows_response() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://x/y");
    h.app.handle_key(ctrl('s'));
    assert!(
        h.app.sending,
        "handle_key returned before the request finished"
    );

    pump(&mut h, |a| a.live.is_some() && !a.history.is_empty()).await;

    assert!(!h.app.sending);
    assert_eq!(h.fake.requests().len(), 1);
    assert_eq!(h.app.history[0].url, "http://x/y");
    let out = text(&render(&h.app, 120, 30));
    assert!(
        out.contains("200") && out.contains("x-h") && out.contains("\"x\": 1"),
        "{out}"
    );
}

fn image_response(bytes: Vec<u8>) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![Header::new("content-type", "image/png")],
        body: format!("<image/png, {} bytes>", bytes.len()),
        elapsed: Duration::from_millis(7),
        image: Some(bytes.into()),
    }
}

async fn send_for_render(reply: HttpResponse) -> String {
    let mut h = harness_with(Ok(reply), None).await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://x/img");
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| a.live.is_some() && !a.history.is_empty()).await;
    text(&render(&h.app, 120, 30))
}

#[tokio::test]
async fn image_responses_are_drawn_in_the_body() {
    let mut png = Vec::new();
    image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let out = send_for_render(image_response(png)).await;
    assert!(out.contains('\u{2580}'), "{out}");
    assert!(!out.contains("bytes>"), "{out}");
}

#[tokio::test]
async fn undecodable_images_say_so() {
    let out = send_for_render(image_response(b"garbage".to_vec())).await;
    assert!(out.contains("cannot decode image"), "{out}");
}

#[tokio::test]
async fn transport_error_is_shown_and_recorded() {
    let mut h = harness_with(
        Err(hozd::client::ClientError::Transport(
            "connection refused".into(),
        )),
        None,
    )
    .await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://x");
    h.app.handle_key(key(KeyCode::Enter)); // Enter in the URL field sends

    pump(&mut h, |a| a.live.is_some() && !a.history.is_empty()).await;
    // the message wraps inside the narrow right panel, so check fragments
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("failed") && out.contains("refused"), "{out}");
    assert_eq!(h.app.history[0].status, None);
}

#[tokio::test]
async fn send_without_url_does_nothing() {
    let mut h = harness().await;
    h.app.handle_key(ctrl('s'));
    assert!(!h.app.sending);
    assert!(h.fake.requests().is_empty());
}

// ---- preview / load --------------------------------------------------------

async fn with_two_history_entries() -> Harness {
    let mut h = harness().await;
    for (url, outcome) in [
        ("http://x/first", Outcome::Response(ok_response())),
        ("http://x/second", Outcome::Error("boom".into())),
    ] {
        let req = Request::Http(HttpRequest {
            method: Method::Post,
            url: url.into(),
            headers: vec![],
            body: Some("{\"k\": true}".into()),
        });
        h.store.record(&req, &outcome).await.unwrap();
    }
    h.app.refresh_history();
    pump(&mut h, |a| a.history.len() == 2).await;
    h.app.set_tab(Tab::History);
    // rows: day, host, second, first (newest first); the selection rests on the newest
    assert_eq!(h.app.history_sel, 2);
    h
}

#[tokio::test]
async fn hovering_history_previews_request_and_response_without_sending() {
    let mut h = with_two_history_entries().await;

    pump(&mut h, |a| a.view().previewing).await;
    assert_eq!(h.app.view().request.url, "http://x/second");
    assert!(matches!(h.app.view().outcome, Some(Outcome::Error(m)) if m == "boom"));

    h.app.handle_key(key(KeyCode::Char('j')));
    pump(&mut h, |a| a.view().request.url == "http://x/first").await;
    assert!(matches!(h.app.view().outcome, Some(Outcome::Response(r)) if r.status == 200));
    let out = text(&render(&h.app, 120, 30));
    assert!(
        out.contains("http://x/first") && out.contains("\"x\": 1"),
        "{out}"
    );

    assert!(
        h.fake.requests().is_empty(),
        "hover must not execute anything"
    );
    assert_eq!(
        h.store.list(10).await.unwrap().len(),
        2,
        "hover must not add history"
    );
}

#[tokio::test]
async fn enter_on_history_loads_request_into_editor() {
    let mut h = with_two_history_entries().await;
    pump(&mut h, |a| a.view().previewing).await;
    h.app.handle_key(key(KeyCode::Enter));

    assert_eq!(h.app.focus, Focus::Url);
    let req = h.app.editor_request();
    assert_eq!(
        (req.method, req.url.as_str()),
        (Method::Post, "http://x/second")
    );
    assert_eq!(
        req.body.as_ref().and_then(hozd::client::Body::as_text),
        Some("{\"k\": true}")
    );
    assert!(h.fake.requests().is_empty());
}

#[tokio::test]
async fn enter_on_stored_template_loads_it_ready_to_send() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("projects/api");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("t.toml"),
        "name = \"T\"\nmethod = \"PUT\"\nurl = \"http://x/t\"\nbody = '''\n{\"a\": 1}\n'''\n\n[headers]\nX-A = \"b\"\n",
    )
    .unwrap();
    let store = History::open(&tmp.path().join("db.sqlite3")).await.unwrap();
    let (tx, _rx) = unbounded_channel();
    let mut app = App::new(
        Arc::new(FakeClient::new(Ok(ok_response()))),
        Arc::new(FakeGrpc::default()),
        store,
        load_projects(&tmp.path().join("projects")),
        tx,
    );
    app.set_tab(Tab::Stored);

    // hovering previews the template in the center panel
    assert_eq!(app.view().request.url, "http://x/t");
    assert!(app.view().previewing);

    app.handle_key(key(KeyCode::Enter));
    let req = app.editor_request();
    assert_eq!((req.method, req.url.as_str()), (Method::Put, "http://x/t"));
    assert_eq!(req.headers, vec![Header::new("X-A", "b")]);
    assert!(req.body.unwrap().preview().contains("\"a\": 1"));
    assert!(!app.view().previewing);
}

#[tokio::test]
async fn quit_keys() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(key(KeyCode::Char('q'))); // typed into the URL, not a quit
    assert!(!h.app.should_quit);
    h.app.handle_key(ctrl('c'));
    assert!(h.app.should_quit);

    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Char('q')));
    assert!(h.app.should_quit);
}

// ---- mouse -----------------------------------------------------------------

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

const SCREEN: Rect = Rect::new(0, 0, 120, 30);

fn mouse(kind: MouseEventKind, x: u16, y: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    }
}

fn click(app: &mut App, x: u16, y: u16) {
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y), SCREEN);
}

#[tokio::test]
async fn clicking_the_tab_row_never_reaches_stored() {
    let mut h = harness().await;
    let a = ui::areas(SCREEN);
    click(&mut h.app, a.tabs.x + 25, a.tabs.y); // right of " History "
    assert_eq!(h.app.tab, Tab::History);
    click(&mut h.app, a.tabs.x + 13, a.tabs.y); // inside " History "
    assert_eq!((h.app.tab, h.app.focus), (Tab::History, Focus::List));
    click(&mut h.app, a.tabs.x + 2, a.tabs.y); // inside " Projects "
    assert_eq!((h.app.tab, h.app.focus), (Tab::Projects, Focus::List));
}

#[tokio::test]
async fn clicking_history_selects_then_second_click_loads() {
    let mut h = with_two_history_entries().await;
    let a = ui::areas(SCREEN);

    click(&mut h.app, a.list.x + 3, a.list.y + 3); // fourth row = older entry
    assert_eq!(h.app.history_sel, 3);
    pump(&mut h, |a| a.view().request.url == "http://x/first").await;
    assert_eq!(h.app.focus, Focus::List, "first click only previews");

    click(&mut h.app, a.list.x + 3, a.list.y + 3);
    assert_eq!(h.app.focus, Focus::Url);
    assert_eq!(h.app.editor_request().url, "http://x/first");
    assert!(h.fake.requests().is_empty(), "clicking never sends");
}

#[tokio::test]
async fn clicking_empty_list_space_changes_nothing_and_the_response_box_takes_focus() {
    let mut h = with_two_history_entries().await;
    let a = ui::areas(SCREEN);
    click(&mut h.app, a.list.x + 1, a.list.y + 10); // below the two rows
    assert_eq!(
        (h.app.history_sel, h.app.focus, h.app.tab),
        (2, Focus::List, Tab::History)
    );

    click(&mut h.app, a.response_body.x + 1, a.response_body.y + 1);
    assert_eq!(
        (h.app.history_sel, h.app.focus, h.app.tab),
        (2, Focus::Response, Tab::History)
    );
    assert!(h.app.modal.is_none(), "one click only focuses");
}

#[tokio::test]
async fn clicking_stored_templates_skips_project_headers() {
    let tmp = tempfile::tempdir().unwrap();
    for (project, file) in [("api", "a.toml"), ("api", "b.toml"), ("web", "c.toml")] {
        let dir = tmp.path().join("projects").join(project);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(file),
            format!("name = \"{file}\"\nmethod = \"GET\"\nurl = \"http://x/{file}\"\n"),
        )
        .unwrap();
    }
    let store = History::open(&tmp.path().join("db.sqlite3")).await.unwrap();
    let (tx, _rx) = unbounded_channel();
    let mut app = App::new(
        Arc::new(FakeClient::new(Ok(ok_response()))),
        Arc::new(FakeGrpc::default()),
        store,
        load_projects(&tmp.path().join("projects")),
        tx,
    );
    app.set_tab(Tab::Stored);
    let a = ui::areas(SCREEN);
    // rows: 0 "api/", 1 a, 2 b, 3 "web/", 4 c
    click(&mut app, a.list.x + 2, a.list.y); // header: ignored
    assert_eq!(app.stored_sel, 0);
    click(&mut app, a.list.x + 2, a.list.y + 2);
    assert_eq!(app.stored_sel, 1);
    assert_eq!(app.view().request.url, "http://x/b.toml");
    click(&mut app, a.list.x + 2, a.list.y + 4);
    assert_eq!(app.stored_sel, 2);
    click(&mut app, a.list.x + 2, a.list.y + 4); // again: load
    assert_eq!(app.focus, Focus::Url);
    assert_eq!(app.editor_request().url, "http://x/c.toml");
}

#[tokio::test]
async fn long_history_list_clicks_hit_the_rows_that_are_drawn() {
    let mut h = harness().await;
    for i in 0..40 {
        let req = Request::Http(HttpRequest {
            url: format!("http://x/n{i:02}"),
            ..Default::default()
        });
        h.store.record(&req, &response_outcome()).await.unwrap();
    }
    h.app.refresh_history();
    pump(&mut h, |a| a.history.len() == 40).await;
    h.app.set_tab(Tab::History);
    for _ in 0..39 {
        h.app.handle_key(key(KeyCode::Char('j'))); // most recent first: bottom = n00
    }
    // day line + host line + 40 requests
    assert_eq!(h.app.history_sel, 41);

    let a = ui::areas(SCREEN);
    let drawn = text(&render(&h.app, 120, 30));
    // selection last: the top visible row is 42 - list height; row r is request n(41 - r)
    let top = 42 - a.list.height as usize;
    let top_url = format!("http://x/n{:02}", 41 - top);
    // rows show the URI, not the full URL
    let (top_uri, above_uri) = (format!("/n{:02}", 41 - top), format!("/n{:02}", 42 - top));
    assert!(
        drawn.contains(&top_uri) && !drawn.contains(&above_uri),
        "{drawn}"
    );

    click(&mut h.app, a.list.x + 2, a.list.y);
    assert_eq!(h.app.history_sel, top);
    assert_eq!(h.app.selected_summary().unwrap().url, top_url);
}

fn response_outcome() -> Outcome {
    Outcome::Response(ok_response())
}

#[tokio::test]
async fn clicking_method_cycles_and_right_click_goes_back() {
    let mut h = harness().await;
    let a = ui::areas(SCREEN);
    click(&mut h.app, a.method.x + 2, a.method.y + 1);
    assert_eq!(h.app.method, Method::Post);
    assert_eq!(h.app.focus, Focus::Url);
    h.app.handle_mouse(
        mouse(
            MouseEventKind::Down(MouseButton::Right),
            a.method.x + 2,
            a.method.y + 1,
        ),
        SCREEN,
    );
    assert_eq!(h.app.method, Method::Get);
}

#[tokio::test]
async fn clicking_url_places_the_cursor() {
    let mut h = harness().await;
    h.app.load_request(&Request::Http(HttpRequest {
        url: "abcdef".into(),
        ..Default::default()
    }));
    let a = ui::areas(SCREEN);
    let inner = ui::inner(a.url);
    click(&mut h.app, inner.x + 2, inner.y);
    assert_eq!(h.app.focus, Focus::Url);
    type_text(&mut h.app, "X");
    assert_eq!(h.app.url_text(), "abXcdef");
}

#[tokio::test]
async fn clicking_body_focuses_and_places_the_cursor() {
    let mut h = harness().await;
    h.app.load_request(&Request::Http(HttpRequest {
        body: Some("{\n  \"a\": 1\n}".into()),
        ..Default::default()
    }));
    let a = ui::areas(SCREEN);
    let inner = ui::inner(a.body);
    click(&mut h.app, inner.x + 3, inner.y + 1); // after `  "`... column 3 of line 2
    assert_eq!(h.app.focus, Focus::Body);
    type_text(&mut h.app, "Z");
    assert_eq!(h.app.body_text(), "{\n  \"Za\": 1\n}");
}

#[tokio::test]
async fn clicking_the_editor_while_previewing_loads_the_hovered_entry() {
    let mut h = with_two_history_entries().await;
    pump(&mut h, |a| a.view().previewing).await;
    let a = ui::areas(SCREEN);
    let inner = ui::inner(a.body);

    click(&mut h.app, inner.x, inner.y);
    assert_eq!(h.app.focus, Focus::Body);
    assert_eq!(h.app.editor_request().url, "http://x/second");
    assert_eq!(
        h.app.body_text(),
        "{\"k\": true}",
        "the previewed body is now editable"
    );
}

#[tokio::test]
async fn wheel_moves_list_selection_and_scrolls_response() {
    let mut h = with_two_history_entries().await;
    let a = ui::areas(SCREEN);
    h.app.handle_mouse(
        mouse(MouseEventKind::ScrollUp, a.list.x + 1, a.list.y),
        SCREEN,
    );
    assert_eq!(h.app.history_sel, 1);
    h.app.handle_mouse(
        mouse(MouseEventKind::ScrollDown, a.list.x + 1, a.list.y),
        SCREEN,
    );
    assert_eq!(h.app.history_sel, 2);

    h.app.handle_mouse(
        mouse(
            MouseEventKind::ScrollDown,
            a.response_body.x + 1,
            a.response_body.y + 1,
        ),
        SCREEN,
    );
    assert_eq!(h.app.scroll, 3);
    h.app.handle_mouse(
        mouse(
            MouseEventKind::ScrollUp,
            a.response_body.x + 1,
            a.response_body.y + 1,
        ),
        SCREEN,
    );
    assert_eq!(h.app.scroll, 0);
}

#[test]
fn hit_areas_match_the_layout() {
    let a = ui::areas(SCREEN);
    let [left, center, right] = ui::panel_areas(Rect::new(0, 0, 120, 29));
    assert!(left.contains(a.tabs.as_position()) && left.contains(a.list.as_position()));
    assert!(center.contains(a.method.as_position()) && center.contains(a.body.as_position()));
    assert!(right.contains(a.response_body.as_position()));
}

// ---- copy ------------------------------------------------------------------

#[tokio::test]
async fn y_copies_the_pretty_response_body_without_sending() {
    let mut h = with_two_history_entries().await;
    pump(&mut h, |a| a.view().previewing).await;
    h.app.handle_key(key(KeyCode::Char('j'))); // older entry: JSON response {"x":1}
    pump(&mut h, |a| a.view().request.url == "http://x/first").await;

    h.app.handle_key(key(KeyCode::Char('y')));
    assert_eq!(h.app.take_clipboard().as_deref(), Some("{\n  \"x\": 1\n}"));
    assert!(h.app.notice.as_deref().unwrap().contains("copied"));
    assert!(h.app.take_clipboard().is_none(), "taken once");
    assert!(h.fake.requests().is_empty());

    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("copied"), "{out}");
    h.app.handle_key(key(KeyCode::Char('k')));
    assert!(h.app.notice.is_none(), "notice clears on the next key");
}

#[tokio::test]
async fn copy_error_message_and_nothing_to_copy() {
    let mut h = with_two_history_entries().await;
    pump(&mut h, |a| a.view().previewing).await; // newest = error "boom"
    h.app.handle_key(key(KeyCode::Char('y')));
    assert_eq!(h.app.take_clipboard().as_deref(), Some("boom"));

    let mut empty = harness().await; // no response yet
    empty.app.handle_key(key(KeyCode::Char('y')));
    assert!(empty.app.take_clipboard().is_none());
    assert_eq!(empty.app.notice.as_deref(), Some("nothing to copy"));
}

#[tokio::test]
async fn right_click_on_response_body_copies() {
    let mut h = with_two_history_entries().await;
    h.app.handle_key(key(KeyCode::Char('j')));
    pump(&mut h, |a| a.view().request.url == "http://x/first").await;
    let a = ui::areas(SCREEN);
    h.app.handle_mouse(
        mouse(
            MouseEventKind::Down(MouseButton::Right),
            a.response_body.x + 2,
            a.response_body.y + 1,
        ),
        SCREEN,
    );
    assert_eq!(h.app.take_clipboard().as_deref(), Some("{\n  \"x\": 1\n}"));
}

#[tokio::test]
async fn y_in_the_editor_types_a_y() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "y");
    assert_eq!(h.app.url_text(), "y");
    assert!(h.app.take_clipboard().is_none());
}

// ---- headers tab -------------------------------------------------------------

use hozd::tui::RequestTab;

fn header_lines(app: &App) -> Vec<String> {
    hozd::tui::headers::to_lines(&app.editor_request().headers)
}

#[tokio::test]
async fn ctrl_t_toggles_between_body_and_headers() {
    let mut h = harness().await;
    assert_eq!(h.app.request_tab, RequestTab::Body);
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(key(KeyCode::Tab));
    assert_eq!(h.app.focus, Focus::Body);

    h.app.handle_key(ctrl('t'));
    assert_eq!(
        (h.app.request_tab, h.app.focus),
        (RequestTab::Headers, Focus::Headers)
    );
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("Body") && out.contains("Headers"), "{out}");

    h.app.handle_key(ctrl('t'));
    assert_eq!(
        (h.app.request_tab, h.app.focus),
        (RequestTab::Params, Focus::Params)
    );
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("URL Params"), "{out}");

    h.app.handle_key(ctrl('t'));
    assert_eq!(
        (h.app.request_tab, h.app.focus),
        (RequestTab::Auth, Focus::Auth)
    );
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("Auth"), "{out}");

    h.app.handle_key(ctrl('t'));
    assert_eq!(
        (h.app.request_tab, h.app.focus),
        (RequestTab::Body, Focus::Body)
    );
}

#[tokio::test]
async fn url_params_are_encoded_into_the_sent_url_and_shown_in_the_http_view() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://example.com/a");
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(ctrl('t'));
    h.app.handle_key(ctrl('t'));
    assert_eq!(h.app.focus, Focus::Params);
    type_text(&mut h.app, "q");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "a b&c");

    // the address box keeps the plain URL
    assert_eq!(h.app.url_text(), "http://example.com/a");
    let out = text(&render(&h.app, 120, 40));
    assert!(out.contains("URL Params (1)"), "{out}");
    assert!(out.contains("GET /a?q=a%20b%26c HTTP/1.1"), "{out}");
    assert!(out.contains("Host: example.com"), "{out}");
    assert_eq!(
        h.app.try_request().unwrap().url,
        "http://example.com/a?q=a%20b%26c"
    );
}

#[tokio::test]
async fn focus_cycle_follows_the_active_tab() {
    let mut h = harness().await;
    h.app.handle_key(ctrl('t')); // from the list: tab changes, focus stays
    assert_eq!(
        (h.app.request_tab, h.app.focus),
        (RequestTab::Headers, Focus::List)
    );
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(key(KeyCode::Tab));
    assert_eq!(h.app.focus, Focus::Headers);
    h.app.handle_key(key(KeyCode::Tab));
    assert_eq!(h.app.focus, Focus::Response);
    h.app.handle_key(key(KeyCode::Tab));
    assert_eq!(h.app.focus, Focus::Logs);
    h.app.handle_key(key(KeyCode::Tab));
    assert_eq!(h.app.focus, Focus::List);
    h.app.handle_key(key(KeyCode::BackTab));
    assert_eq!(h.app.focus, Focus::Logs);
    h.app.handle_key(key(KeyCode::BackTab));
    assert_eq!(h.app.focus, Focus::Response);
    h.app.handle_key(key(KeyCode::BackTab));
    assert_eq!(h.app.focus, Focus::Headers);
}

#[tokio::test]
async fn add_headers_by_typing_and_they_are_sent_and_recorded() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://x/h");
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(ctrl('t'));
    type_text(&mut h.app, "X-A");
    h.app.handle_key(key(KeyCode::Enter)); // name -> value
    type_text(&mut h.app, "1");
    h.app.handle_key(key(KeyCode::Enter)); // the last value: appends another header
    type_text(&mut h.app, "Authorization");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "Bearer a:b");

    assert_eq!(
        header_lines(&h.app),
        ["X-A: 1", "Authorization: Bearer a:b"]
    );
    assert!(text(&render(&h.app, 120, 30)).contains("Headers (2)"));

    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| a.live.is_some() && !a.history.is_empty()).await;
    assert_eq!(
        h.fake.requests()[0].headers,
        vec![
            Header::new("X-A", "1"),
            Header::new("Authorization", "Bearer a:b")
        ]
    );
    let id = h.app.history[0].id;
    let entry = h.store.get(id).await.unwrap().unwrap();
    let Request::Http(request) = entry.request else {
        panic!("expected an HTTP request");
    };
    assert_eq!(request.headers.len(), 2, "headers are part of history");
}

fn request_with_headers() -> Request {
    Request::Http(HttpRequest {
        url: "http://x/t".into(),
        headers: vec![Header::new("X-A", "1"), Header::new("X-B", "2")],
        ..Default::default()
    })
}

#[tokio::test]
async fn edit_and_remove_existing_headers() {
    let mut h = harness().await;
    h.app.load_request(&request_with_headers());
    h.app.handle_key(ctrl('t'));
    h.app.handle_key(key(KeyCode::Tab)); // list -> url
    h.app.handle_key(key(KeyCode::Tab)); // url -> headers
    assert_eq!(h.app.focus, Focus::Headers);
    assert_eq!(header_lines(&h.app), ["X-A: 1", "X-B: 2"]);

    // the cursor starts on the empty row after the existing headers
    h.app.handle_key(key(KeyCode::Up));
    h.app.handle_key(key(KeyCode::Up));
    h.app.handle_key(key(KeyCode::Enter)); // name -> value
    h.app.handle_key(key(KeyCode::Backspace));
    type_text(&mut h.app, "9");
    assert_eq!(header_lines(&h.app), ["X-A: 9", "X-B: 2"]);

    // remove the row
    h.app.handle_key(ctrl('d'));
    assert_eq!(header_lines(&h.app), ["X-B: 2"]);
    assert!(text(&render(&h.app, 120, 30)).contains("Headers (1)"));
}

#[tokio::test]
async fn invalid_header_line_blocks_send_and_points_at_the_line() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://x");
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(ctrl('t'));
    type_text(&mut h.app, "X-A");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "1");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "bad name"); // a space is not allowed in a name
    h.app.handle_key(key(KeyCode::Tab)); // leave the editor
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(ctrl('t'));
    h.app.handle_key(ctrl('t'));
    h.app.handle_key(ctrl('t')); // back to Body to prove the failure switches tabs
    assert_eq!(h.app.request_tab, RequestTab::Body);

    h.app.handle_key(ctrl('s'));
    assert!(!h.app.sending);
    assert!(h.fake.requests().is_empty());
    assert_eq!(
        (h.app.request_tab, h.app.focus),
        (RequestTab::Headers, Focus::Headers)
    );
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("header 2"), "{out}");
}

#[tokio::test]
async fn headers_tab_previews_hovered_history_and_loads_on_enter() {
    let mut h = harness().await;
    h.store
        .record(&request_with_headers(), &response_outcome())
        .await
        .unwrap();
    h.app.refresh_history();
    pump(&mut h, |a| a.history.len() == 1).await;
    h.app.set_tab(Tab::History);
    h.app.handle_key(ctrl('t')); // list focus: only the tab changes
    pump(&mut h, |a| a.view().previewing).await;

    let out = text(&render(&h.app, 120, 30));
    assert!(
        out.contains("X-A: 1") && out.contains("X-B: 2") && out.contains("Headers (2)"),
        "{out}"
    );
    assert!(h.fake.requests().is_empty());

    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!(header_lines(&h.app), ["X-A: 1", "X-B: 2"]);
}

#[tokio::test]
async fn clicking_the_tab_titles_switches_tabs_and_focuses_the_editor() {
    let mut h = harness().await;
    let a = ui::areas(SCREEN);
    // title row is the top border; " Body " = 6 columns after the corner, then `|`, then " Headers "
    click(&mut h.app, a.body.x + 1 + 12, a.body.y);
    assert_eq!(
        (h.app.request_tab, h.app.focus),
        (RequestTab::Headers, Focus::Headers)
    );
    click(&mut h.app, a.body.x + 1 + 2, a.body.y);
    assert_eq!(
        (h.app.request_tab, h.app.focus),
        (RequestTab::Body, Focus::Body)
    );
    click(&mut h.app, a.body.x + 1 + 6, a.body.y); // the divider
    assert_eq!(h.app.request_tab, RequestTab::Body);
}

#[tokio::test]
async fn clicking_the_headers_editor_places_the_cursor() {
    let mut h = harness().await;
    h.app.load_request(&request_with_headers());
    h.app.handle_key(ctrl('t'));
    let a = ui::areas(SCREEN);
    let inner = ui::inner(a.body);
    let grid = ui::header_grid(inner, h.app.headers.rows.len(), h.app.headers.row);
    let second = grid.rows[1];
    click(&mut h.app, second.name.x + 3, second.name.y); // after `X-B`
    assert_eq!(h.app.focus, Focus::Headers);
    type_text(&mut h.app, "Z");
    assert_eq!(h.app.headers.lines(), ["X-A: 1", "X-BZ: 2"]);

    click(&mut h.app, second.value.x, second.value.y);
    type_text(&mut h.app, "9");
    assert_eq!(h.app.headers.lines(), ["X-A: 1", "X-BZ: 92"]);
}

#[tokio::test]
async fn header_inputs_are_side_by_side_and_navigable_and_can_be_appended() {
    let mut h = harness().await;
    h.app.load_request(&request_with_headers());
    h.app.handle_key(ctrl('t'));
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(key(KeyCode::Tab));
    let out = text(&render(&h.app, 120, 30));
    let line = out.lines().find(|l| l.contains("X-A")).unwrap();
    assert!(
        line.contains("X-A") && line.find(": ") < line.find('1'),
        "{line}"
    );
    assert!(out.contains("+ add header"), "{out}");

    // Right at the end of a name enters the value; Left at its start goes back
    h.app.handle_key(key(KeyCode::Up));
    h.app.handle_key(key(KeyCode::Up));
    h.app.handle_key(key(KeyCode::Right));
    type_text(&mut h.app, "!");
    h.app.handle_key(key(KeyCode::Left));
    h.app.handle_key(key(KeyCode::Left));
    h.app.handle_key(key(KeyCode::Left));
    type_text(&mut h.app, "-");
    assert_eq!(h.app.headers.lines()[0], "X--A: !1");

    // a click on the add line appends a row
    let a = ui::areas(SCREEN);
    let grid = ui::header_grid(
        ui::inner(a.body),
        h.app.headers.rows.len(),
        h.app.headers.row,
    );
    let add = grid.add.expect("room for the add line");
    let before = h.app.headers.rows.len();
    click(&mut h.app, add.x + 2, add.y);
    assert_eq!(h.app.headers.rows.len(), before + 1);
    assert_eq!(h.app.headers.row, before);
}

#[tokio::test]
async fn clicking_a_tab_title_while_previewing_loads_the_entry_first() {
    let mut h = with_two_history_entries().await;
    pump(&mut h, |a| a.view().previewing).await;
    let a = ui::areas(SCREEN);
    click(&mut h.app, a.body.x + 1 + 12, a.body.y);
    assert_eq!(h.app.editor_request().url, "http://x/second");
    assert_eq!(h.app.request_tab, RequestTab::Headers);
}

// ---- reading panel (modal) -----------------------------------------------------

async fn with_response(body: &str) -> Harness {
    let mut h = harness_with(
        Ok(HttpResponse {
            status: 200,
            headers: vec![],
            body: body.into(),
            elapsed: Duration::from_millis(1),
            image: None,
        }),
        None,
    )
    .await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://x/r");
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| a.live.is_some() && !a.history.is_empty()).await;
    h
}

fn focus_response(app: &mut App) {
    app.handle_key(key(KeyCode::Esc)); // list
    for _ in 0..3 {
        app.handle_key(key(KeyCode::Tab)); // url, body, response
    }
    assert_eq!(app.focus, Focus::Response);
}

#[tokio::test]
async fn enter_on_the_focused_response_opens_the_reading_panel() {
    let mut h = with_response("{\"x\":1}").await;
    assert!(h.app.modal.is_none());
    focus_response(&mut h.app);

    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.modal.is_some());
    let out = text(&render(&h.app, 120, 30));
    assert!(
        out.contains("Response body") && out.contains("JSON") && out.contains("\"x\": 1"),
        "{out}"
    );
    assert!(out.contains("(formatted)"), "JSON opens formatted");
}

#[tokio::test]
async fn f_shows_raw_json_and_toggles_back() {
    let mut h = with_response("{\"x\":1}").await;
    focus_response(&mut h.app);
    h.app.handle_key(key(KeyCode::Enter));

    h.app.handle_key(key(KeyCode::Char('F')));
    let raw = text(&render(&h.app, 120, 30));
    assert!(
        raw.contains("{\"x\":1}") && raw.contains("as received"),
        "{raw}"
    );

    h.app.handle_key(key(KeyCode::Char('f')));
    let formatted = text(&render(&h.app, 120, 30));
    assert!(
        formatted.contains("(formatted)") && formatted.contains("\"x\": 1"),
        "{formatted}"
    );
    assert!(!formatted.contains("{\"x\":1}"));
}

#[tokio::test]
async fn f_formats_html() {
    let mut h = with_response("<html><body><p>hi</p></body></html>").await;
    focus_response(&mut h.app);
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(key(KeyCode::Char('F')));
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("HTML"), "{out}");
    assert_eq!(
        h.app.modal.as_ref().unwrap().displayed(),
        "<html>\n  <body>\n    <p>\n      hi\n    </p>\n  </body>\n</html>"
    );
}

#[tokio::test]
async fn f_on_other_text_says_there_is_nothing_to_format() {
    let mut h = with_response("just words").await;
    focus_response(&mut h.app);
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(key(KeyCode::Char('F')));
    assert!(
        h.app
            .notice
            .as_deref()
            .unwrap()
            .contains("nothing to format")
    );
    assert_eq!(h.app.modal.as_ref().unwrap().displayed(), "just words");
}

#[tokio::test]
async fn double_click_opens_and_single_click_only_focuses() {
    let mut h = with_response("{\"x\":1}").await;
    let a = ui::areas(SCREEN);
    let (x, y) = (a.response_body.x + 2, a.response_body.y + 2);

    click(&mut h.app, x, y);
    assert_eq!(h.app.focus, Focus::Response);
    assert!(h.app.modal.is_none());
    click(&mut h.app, x, y);
    assert!(h.app.modal.is_some());
}

#[tokio::test]
async fn slow_clicks_are_not_a_double_click() {
    let mut h = with_response("{\"x\":1}").await;
    let a = ui::areas(SCREEN);
    let (x, y) = (a.response_body.x + 2, a.response_body.y + 2);
    click(&mut h.app, x, y);
    tokio::time::sleep(Duration::from_millis(500)).await;
    click(&mut h.app, x, y);
    assert!(h.app.modal.is_none());
}

#[tokio::test]
async fn nothing_to_open_without_a_response() {
    let mut h = harness().await;
    for _ in 0..3 {
        h.app.handle_key(key(KeyCode::Tab));
    }
    assert_eq!(h.app.focus, Focus::Response);
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.modal.is_none());
    assert_eq!(h.app.notice.as_deref(), Some("no response to open"));
}

#[tokio::test]
async fn esc_and_q_close_and_the_panel_swallows_other_input() {
    let mut h = with_response("{\"x\":1}").await;
    focus_response(&mut h.app);
    h.app.handle_key(key(KeyCode::Enter));

    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "zzz");
    assert_eq!(
        h.app.focus,
        Focus::Response,
        "focus does not move behind the panel"
    );
    assert_eq!(
        h.app.url_text(),
        "http://x/r",
        "nothing is typed behind the panel"
    );
    assert!(!h.app.should_quit);

    h.app.handle_key(key(KeyCode::Esc));
    assert!(h.app.modal.is_none());
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(key(KeyCode::Char('q')));
    assert!(h.app.modal.is_none() && !h.app.should_quit);

    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(ctrl('c'));
    assert!(h.app.should_quit, "Ctrl+C still quits");
}

#[tokio::test]
async fn long_bodies_scroll_with_keys_and_wheel() {
    let body: String = (0..200).map(|i| format!("line {i:03}\n")).collect();
    let mut h = with_response(&body).await;
    focus_response(&mut h.app);
    h.app.handle_key(key(KeyCode::Enter));
    let _ = render(&h.app, 120, 30); // the renderer tells the panel its size

    assert!(text(&render(&h.app, 120, 30)).contains("line 000"));
    h.app.handle_key(key(KeyCode::PageDown));
    let page = text(&render(&h.app, 120, 30));
    assert!(
        !page.contains("line 000") && page.contains("line 030"),
        "{page}"
    );

    h.app.handle_key(key(KeyCode::End));
    let end = text(&render(&h.app, 120, 30));
    assert!(
        end.contains("line 199") && !end.contains("line 100"),
        "{end}"
    );
    h.app.handle_key(key(KeyCode::Down));
    assert!(
        text(&render(&h.app, 120, 30)).contains("line 199"),
        "stops at the end"
    );

    h.app.handle_key(key(KeyCode::Home));
    assert!(text(&render(&h.app, 120, 30)).contains("line 000"));
    h.app
        .handle_mouse(mouse(MouseEventKind::ScrollDown, 50, 10), SCREEN);
    let wheel = text(&render(&h.app, 120, 30));
    assert!(
        !wheel.contains("line 000") && wheel.contains("line 003"),
        "{wheel}"
    );
}

#[tokio::test]
async fn long_lines_wrap_instead_of_running_off_screen() {
    let long = format!("{{\"k\":\"{}\"}}", "ab".repeat(120));
    let mut h = with_response(&long).await;
    focus_response(&mut h.app);
    h.app.handle_key(key(KeyCode::Enter));
    let out = text(&render(&h.app, 120, 30));
    assert!(
        out.matches("abab").count() >= 2,
        "wrapped over several rows: {out}"
    );
    assert!(out.contains("ab\""), "the end of the line is visible");
}

#[tokio::test]
async fn y_in_the_panel_copies_what_is_shown() {
    let mut h = with_response("{\"x\":1}").await;
    focus_response(&mut h.app);
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(key(KeyCode::Char('y')));
    assert_eq!(h.app.take_clipboard().as_deref(), Some("{\n  \"x\": 1\n}"));
    h.app.handle_key(key(KeyCode::Char('F')));
    h.app.handle_key(key(KeyCode::Char('y')));
    assert_eq!(h.app.take_clipboard().as_deref(), Some("{\"x\":1}"));
}

#[tokio::test]
async fn clicking_outside_the_panel_closes_it() {
    let mut h = with_response("{\"x\":1}").await;
    focus_response(&mut h.app);
    h.app.handle_key(key(KeyCode::Enter));
    click(&mut h.app, 50, 10); // inside: stays open
    assert!(h.app.modal.is_some());
    click(&mut h.app, 0, 0); // outside the margin
    assert!(h.app.modal.is_none());
}

#[tokio::test]
async fn hovered_history_entry_can_be_opened_from_the_response_box() {
    let mut h = with_two_history_entries().await;
    pump(&mut h, |a| a.view().previewing).await;
    h.app.handle_key(key(KeyCode::Char('j'))); // the older entry: JSON response
    pump(&mut h, |a| a.view().request.url == "http://x/first").await;

    let a = ui::areas(SCREEN);
    let (x, y) = (a.response_body.x + 2, a.response_body.y + 2);
    click(&mut h.app, x, y);
    assert_eq!(h.app.focus, Focus::Response);
    assert!(h.app.view().previewing, "the hovered entry stays on screen");
    assert_eq!(h.app.view().request.url, "http://x/first");

    click(&mut h.app, x, y);
    assert_eq!(
        h.app.modal.as_ref().unwrap().displayed(),
        "{\n  \"x\": 1\n}"
    );
    assert!(h.fake.requests().is_empty());
}

#[tokio::test]
async fn error_messages_open_too() {
    let mut h = with_two_history_entries().await;
    pump(&mut h, |a| a.view().previewing).await; // newest = error "boom"
    h.app.handle_key(key(KeyCode::Tab)); // url ... the preview is replaced by the editor
    h.app.handle_key(key(KeyCode::Esc));
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(key(KeyCode::Tab));
    assert_eq!(h.app.focus, Focus::Response);
    // from the editor the live response (none yet) is shown, so nothing opens
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.modal.is_none());

    h.app.handle_key(key(KeyCode::Esc));
    let a = ui::areas(SCREEN);
    let (x, y) = (a.response_body.x + 2, a.response_body.y + 2);
    click(&mut h.app, x, y);
    click(&mut h.app, x, y);
    assert_eq!(h.app.modal.as_ref().unwrap().displayed(), "boom");
}

// ---- gRPC mode: kind toggle and loading ------------------------------------------

use hozd::client::{GrpcRequest, Kind, SchemaSource};
use ratatui_textarea::TextArea;

fn grpc_request() -> GrpcRequest {
    GrpcRequest {
        address: "https://api.example.com:443".into(),
        method: "user.v1.UserService/GetUser".into(),
        schema: SchemaSource::File("api/user.proto".into()),
        insecure: true,
        metadata: vec![Header::new("authorization", "Bearer t")],
        body: Some("{\n  \"id\": 7\n}".into()),
    }
}

fn lines(ta: &TextArea<'static>) -> Vec<String> {
    ta.lines().to_vec()
}

#[tokio::test]
async fn ctrl_g_switches_kind_keeping_address_body_and_headers() {
    let mut h = harness().await;
    h.app.load_request(&request_with_headers());
    h.app.body = TextArea::new(vec!["{\"a\": 1}".into()]);
    let (url, body, headers) = (h.app.url_text(), lines(&h.app.body), h.app.headers.lines());
    assert_eq!(h.app.kind, Kind::Http);

    h.app.handle_key(ctrl('g'));
    assert_eq!(h.app.kind, Kind::Graphql);
    assert_eq!(h.app.url_text(), url);

    h.app.handle_key(ctrl('g'));
    assert_eq!(h.app.kind, Kind::Grpc);
    assert_eq!(h.app.url_text(), url, "the URL becomes the address");
    assert_eq!(lines(&h.app.body), body);
    assert_eq!(h.app.headers.lines(), headers, "headers become metadata");
    assert_eq!(h.app.editor_grpc_request().address, "http://x/t");

    h.app.handle_key(ctrl('g'));
    assert_eq!(h.app.kind, Kind::Ws);
    assert_eq!(h.app.url_text(), url);
    assert_eq!(h.app.editor_ws_request().url, "http://x/t");

    h.app.handle_key(ctrl('g'));
    assert_eq!(h.app.kind, Kind::Kafka);
    assert_eq!(h.app.url_text(), url);

    h.app.handle_key(ctrl('g'));
    assert_eq!(h.app.kind, Kind::Http);
    assert_eq!(h.app.url_text(), url);
}

#[tokio::test]
async fn clicking_the_kind_labels_switches_kind() {
    let mut h = harness().await;
    let url = ui::areas(SCREEN).url;
    // The labels sit right-aligned in the top border of the URL box: ` REST|GQL|gRPC|WS|Kafka `.
    let start = url.right() - 1 - " REST|GQL|gRPC|WS|Kafka ".len() as u16;

    click(&mut h.app, start + 12, url.y); // inside `gRPC`
    assert_eq!(h.app.kind, Kind::Grpc);
    click(&mut h.app, start + 12, url.y);
    assert_eq!(
        h.app.kind,
        Kind::Grpc,
        "clicking the active label changes nothing"
    );
    click(&mut h.app, start + 15, url.y); // inside `WS`
    assert_eq!(h.app.kind, Kind::Ws);
    click(&mut h.app, start + 20, url.y); // inside `Kafka`
    assert_eq!(h.app.kind, Kind::Kafka);
    // Kafka's layout has the same address box
    click(&mut h.app, start + 7, url.y); // inside `GQL`
    assert_eq!(h.app.kind, Kind::Graphql);
    click(&mut h.app, start + 2, url.y); // inside `REST`
    assert_eq!(h.app.kind, Kind::Http);

    click(&mut h.app, start - 3, url.y); // the border left of the labels
    assert_eq!(h.app.kind, Kind::Http);
    assert_eq!(
        h.app.focus,
        Focus::Url,
        "that click is a plain click on the URL box"
    );
}

#[tokio::test]
async fn loading_a_grpc_request_switches_to_grpc_and_fills_every_field() {
    let mut h = harness().await;
    assert_eq!(h.app.kind, Kind::Http);

    h.app.load_request(&Request::Grpc(grpc_request()));

    assert_eq!(h.app.kind, Kind::Grpc);
    assert_eq!(h.app.url_text(), "https://api.example.com:443");
    assert_eq!(
        h.app.selected_method.as_deref(),
        Some("user.v1.UserService/GetUser")
    );
    assert_eq!(
        h.app.schema_source(),
        SchemaSource::File("api/user.proto".into())
    );
    assert!(h.app.insecure);
    assert_eq!(h.app.headers.lines(), ["authorization: Bearer t"]);
    assert_eq!(h.app.body_text(), "{\n  \"id\": 7\n}");
    assert_eq!(h.app.editor_grpc_request(), grpc_request());
}

#[tokio::test]
async fn loading_a_reflection_request_clears_the_file_mode() {
    let mut h = harness().await;
    h.app.load_request(&Request::Grpc(grpc_request()));
    let mut reflection = grpc_request();
    reflection.schema = SchemaSource::Reflection;
    h.app.load_request(&Request::Grpc(reflection));
    assert_eq!(h.app.schema_source(), SchemaSource::Reflection);
}

#[tokio::test]
async fn loading_an_http_request_switches_back_to_rest() {
    let mut h = harness().await;
    h.app.load_request(&Request::Grpc(grpc_request()));
    h.app.load_request(&request_with_headers());
    assert_eq!(h.app.kind, Kind::Http);
    assert_eq!(h.app.url_text(), "http://x/t");
}

#[tokio::test]
async fn activating_a_grpc_history_entry_loads_it_into_the_editor() {
    let mut h = harness().await;
    h.store
        .record(
            &Request::Grpc(grpc_request()),
            &Outcome::Grpc(hozd::client::GrpcOutcome::default()),
        )
        .await
        .unwrap();
    h.app.refresh_history();
    pump(&mut h, |a| a.history.len() == 1).await;
    h.app.set_tab(Tab::History);
    pump(&mut h, |a| a.view().request.kind == Kind::Grpc).await;

    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!((h.app.kind, h.app.focus), (Kind::Grpc, Focus::Url));
    assert_eq!(h.app.editor_grpc_request(), grpc_request());
}

#[tokio::test]
async fn focus_ring_includes_schema_and_method_only_in_grpc_mode() {
    let mut h = harness().await;
    let ring = |app: &mut App| {
        let mut seen = vec![app.focus];
        loop {
            app.handle_key(key(KeyCode::Tab));
            if app.focus == seen[0] {
                return seen;
            }
            seen.push(app.focus);
        }
    };
    assert_eq!(
        ring(&mut h.app),
        [
            Focus::List,
            Focus::Url,
            Focus::Body,
            Focus::Response,
            Focus::Logs
        ]
    );
    h.app.handle_key(ctrl('g'));
    h.app.handle_key(ctrl('g'));
    assert_eq!(
        ring(&mut h.app),
        [
            Focus::List,
            Focus::Url,
            Focus::Schema,
            Focus::Method,
            Focus::Body,
            Focus::Response,
            Focus::Logs
        ]
    );
    // Shift+Tab walks it backwards.
    h.app
        .handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(h.app.focus, Focus::Logs);
    h.app
        .handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(h.app.focus, Focus::Response);
    h.app
        .handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(h.app.focus, Focus::Body);
    h.app
        .handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(h.app.focus, Focus::Method);
}

// ---- gRPC editor rendering ---------------------------------------------------------

fn grpc_screen(app: &App) -> String {
    text(&render(app, 120, 30))
}

#[tokio::test]
async fn grpc_mode_shows_address_schema_method_and_metadata_boxes() {
    let mut h = harness().await;
    h.app.load_request(&Request::Grpc(GrpcRequest {
        address: "http://localhost:50051".into(),
        method: "user.v1.UserService/GetUser".into(),
        schema: SchemaSource::Reflection,
        metadata: vec![Header::new("a", "1"), Header::new("b", "2")],
        ..Default::default()
    }));
    let out = grpc_screen(&h.app);
    for expected in [
        "Address",
        "REST|GQL|gRPC",
        "TLS",
        "plain",
        "Schema",
        "reflection",
        "not loaded",
        "user.v1.UserService/GetUser",
        "Metadata (2)",
    ] {
        assert!(out.contains(expected), "missing `{expected}` in:\n{out}");
    }
    assert!(!out.contains("Headers ("), "{out}");
    assert!(!out.contains("NOT VERIFIED"), "{out}");
}

#[tokio::test]
async fn rest_mode_is_unchanged() {
    let mut h = harness().await;
    h.app.load_request(&request_with_headers());
    let out = grpc_screen(&h.app);
    for expected in ["URL", "Method", "Headers (2)", "REST|GQL|gRPC"] {
        assert!(out.contains(expected), "missing `{expected}` in:\n{out}");
    }
    for absent in ["Schema", "Address", "Metadata", "TLS"] {
        assert!(!out.contains(absent), "unexpected `{absent}` in:\n{out}");
    }
}

#[tokio::test]
async fn insecure_mode_is_flagged_on_the_address_row_for_tls_addresses_only() {
    let mut h = harness().await;
    h.app.load_request(&Request::Grpc(GrpcRequest {
        address: "https://api.example.com".into(),
        insecure: true,
        ..Default::default()
    }));
    let out = text(&render(&h.app, 160, 30));
    assert!(
        out.contains("NOT VERIFIED") && out.contains("insecure"),
        "{out}"
    );

    h.app.insecure = false;
    let out = grpc_screen(&h.app);
    assert!(
        out.contains("verified") && !out.contains("NOT VERIFIED"),
        "{out}"
    );

    // Plaintext has nothing to verify.
    h.app.insecure = true;
    h.app.url = TextArea::new(vec!["http://localhost:1".into()]);
    let out = grpc_screen(&h.app);
    assert!(
        out.contains("plain") && !out.contains("NOT VERIFIED"),
        "{out}"
    );
}

#[tokio::test]
async fn schema_file_mode_shows_the_editable_path_and_hint_when_empty() {
    let mut h = harness().await;
    h.app.handle_key(ctrl('g'));
    h.app.handle_key(ctrl('g'));
    h.app.handle_key(ctrl('o'));
    assert_eq!(h.app.focus, Focus::Schema);
    type_text(&mut h.app, "api/user.proto");
    assert!(grpc_screen(&h.app).contains("api/user.proto"));
    assert_eq!(
        h.app.schema_source(),
        SchemaSource::File("api/user.proto".into())
    );

    h.app.handle_key(ctrl('o'));
    assert_eq!(h.app.schema_source(), SchemaSource::Reflection);
    h.app.handle_key(ctrl('o'));
    h.app.schema_path = TextArea::default();
    h.app.focus = Focus::List;
    assert!(grpc_screen(&h.app).contains("path to a .proto"));
}

#[tokio::test]
async fn hovering_a_grpc_history_entry_previews_it_even_in_rest_mode() {
    let mut h = harness().await;
    h.store
        .record(
            &Request::Grpc(grpc_request()),
            &Outcome::Grpc(hozd::client::GrpcOutcome::default()),
        )
        .await
        .unwrap();
    h.app.refresh_history();
    pump(&mut h, |a| a.history.len() == 1).await;
    h.app.set_tab(Tab::History);
    pump(&mut h, |a| a.view().request.kind == Kind::Grpc).await;

    assert_eq!(h.app.kind, Kind::Http, "only the panels preview");
    let out = text(&render(&h.app, 160, 30));
    for expected in [
        "Address (preview)",
        "https://api.example.com:443",
        "NOT VERIFIED",
        "file: api/user.proto",
        "Method (preview)",
    ] {
        assert!(out.contains(expected), "missing `{expected}` in:\n{out}");
    }
}

#[test]
fn grpc_layout_adds_the_schema_and_method_rows_and_rest_has_none() {
    let rest = ui::areas(SCREEN);
    assert_eq!((rest.schema.height, rest.rpc.height), (0, 0));

    let grpc = ui::areas_for(SCREEN, Kind::Grpc);
    assert_eq!((grpc.schema.height, grpc.rpc.height), (3, 3));
    assert_eq!(grpc.url.y, rest.url.y);
    assert_eq!(grpc.schema.y, grpc.url.bottom());
    assert_eq!(grpc.rpc.y, grpc.schema.bottom());
    assert_eq!(grpc.body.y, grpc.rpc.bottom());
    assert_eq!(grpc.body.bottom(), rest.body.bottom());
}

#[tokio::test]
async fn clicking_the_tls_box_toggles_insecure_and_metadata_title_switches_tabs() {
    let mut h = harness().await;
    h.app.handle_key(ctrl('g'));
    h.app.handle_key(ctrl('g'));
    let a = ui::areas_for(SCREEN, Kind::Grpc);

    click(&mut h.app, a.method.x + 2, a.method.y + 1);
    assert!(h.app.insecure);
    h.app.handle_key(ctrl('k'));
    assert!(!h.app.insecure);

    // `Metadata` is the second title on the request box's top border.
    click(
        &mut h.app,
        a.body.x + 1 + " [5] Body ".len() as u16 + 3,
        a.body.y,
    );
    assert_eq!(h.app.request_tab, hozd::tui::RequestTab::Headers);

    click(&mut h.app, a.schema.x + 3, a.schema.y + 1);
    assert_eq!(h.app.focus, Focus::Schema);
}

// ---- gRPC: schema loading ----------------------------------------------------------

use hozd::client::{CallEvent, FakeStep, GrpcError, GrpcOutcome, GrpcStatus, Schema};

fn fixture_schema() -> Schema {
    hozd::client::load_schema_file(&support::fixtures().join("descriptor.bin"), &[]).unwrap()
}

async fn grpc_harness(fake: FakeGrpc) -> Harness {
    let mut h = harness_full(Ok(ok_response()), None, fake).await;
    h.app.handle_key(ctrl('g'));
    h.app.handle_key(ctrl('g'));
    h.app.url = TextArea::new(vec!["http://localhost:50051".into()]);
    h
}

fn ok_done() -> CallEvent {
    CallEvent::Done(GrpcOutcome {
        status: Some(GrpcStatus {
            code: 0,
            message: String::new(),
            trailers: vec![],
        }),
        ..Default::default()
    })
}

#[tokio::test]
async fn ctrl_l_loads_the_schema_and_shows_what_was_found() {
    let mut h = grpc_harness(FakeGrpc::new(Ok(fixture_schema()))).await;
    assert!(grpc_screen(&h.app).contains("not loaded"));

    h.app.handle_key(ctrl('l'));
    assert!(h.app.schema_loading);
    assert!(grpc_screen(&h.app).contains("loading..."));

    pump(&mut h, |a| !a.schema_loading).await;
    assert!(grpc_screen(&h.app).contains("1 service, 6 methods"));
    assert_eq!(h.app.notice.as_deref(), Some("loaded 1 service, 6 methods"));
    assert_eq!(
        h.grpc.loads(),
        [(
            "http://localhost:50051".to_owned(),
            SchemaSource::Reflection,
            false
        )]
    );
}

#[tokio::test]
async fn enter_in_the_schema_box_loads_it_too() {
    let mut h = grpc_harness(FakeGrpc::new(Ok(fixture_schema()))).await;
    h.app.focus = Focus::Schema;
    h.app.handle_key(key(KeyCode::Enter));
    pump(&mut h, |a| a.schema.is_some()).await;
}

#[tokio::test]
async fn a_failed_load_reports_the_error_and_keeps_the_previous_schema() {
    let mut h = grpc_harness(FakeGrpc::new(Ok(fixture_schema()))).await;
    h.app.handle_key(ctrl('l'));
    pump(&mut h, |a| a.schema.is_some()).await;

    let failing = FakeGrpc::new(Err(GrpcError::Schema(
        "the server does not support reflection".into(),
    )));
    let mut f = grpc_harness(failing).await;
    f.app.schema = h.app.schema.clone();
    f.app.handle_key(ctrl('l'));
    pump(&mut f, |a| a.status.is_some()).await;

    assert_eq!(
        f.app.status.as_deref(),
        Some("the server does not support reflection")
    );
    assert!(!f.app.schema_loading);
    assert!(f.app.schema.is_some(), "the picker keeps its methods");
    assert!(grpc_screen(&f.app).contains("the server does not support reflection"));
}

#[tokio::test]
async fn the_loaded_schema_is_dropped_when_address_or_source_change() {
    let mut h = grpc_harness(FakeGrpc::new(Ok(fixture_schema()))).await;
    h.app.handle_key(ctrl('l'));
    pump(&mut h, |a| a.schema.is_some()).await;
    assert!(h.app.current_schema().is_some());

    h.app.url = TextArea::new(vec!["http://other:1".into()]);
    assert!(h.app.current_schema().is_none());
    assert_eq!(h.app.schema_status(), "not loaded");

    h.app.url = TextArea::new(vec!["http://localhost:50051".into()]);
    assert!(
        h.app.current_schema().is_some(),
        "same address and source again"
    );

    h.app.handle_key(ctrl('o')); // schema file mode
    assert!(h.app.current_schema().is_none());
    h.app.handle_key(ctrl('o'));
    h.app.insecure = true;
    assert!(
        h.app.current_schema().is_none(),
        "insecure is part of the key"
    );
}

#[tokio::test]
async fn load_needs_an_address_or_a_path() {
    let mut h = grpc_harness(FakeGrpc::default()).await;
    h.app.url = TextArea::default();
    h.app.handle_key(ctrl('l'));
    assert_eq!(
        h.app.status.as_deref(),
        Some("enter the server address first")
    );
    assert!(!h.app.schema_loading);

    h.app.handle_key(ctrl('o'));
    h.app.handle_key(ctrl('l'));
    assert_eq!(
        h.app.status.as_deref(),
        Some("enter the path of a schema file first")
    );
    assert!(h.grpc.loads().is_empty());
}

#[tokio::test]
async fn sending_without_a_loaded_schema_loads_it_first_and_then_calls() {
    let fake = FakeGrpc::new(Ok(fixture_schema())).with_script(vec![FakeStep::Event(ok_done())]);
    let mut h = grpc_harness(fake).await;
    h.app.selected_method = Some("demo.v1.Demo/GetUser".into());
    h.app.body = TextArea::new(vec!["{\"id\": 1}".into()]);

    h.app.handle_key(ctrl('s'));
    assert!(h.app.sending);
    pump(&mut h, |a| !a.sending && a.history.len() == 1).await;

    assert_eq!(h.grpc.loads().len(), 1, "loaded because nothing was cached");
    let sent = h.grpc.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, "demo.v1.Demo/GetUser");
    assert!(h.app.schema.is_some(), "and kept for the next call");

    // The next send reuses it.
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| !a.sending && a.history.len() == 2).await;
    assert_eq!(h.grpc.loads().len(), 1);
    assert_eq!(h.grpc.requests().len(), 2);
}

#[tokio::test]
async fn a_failed_load_while_sending_is_recorded_as_a_call_that_never_reached_the_server() {
    let failing = FakeGrpc::new(Err(GrpcError::Schema("no reflection".into())));
    let mut h = grpc_harness(failing).await;
    h.app.selected_method = Some("demo.v1.Demo/GetUser".into());

    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| !a.sending && a.history.len() == 1).await;

    assert!(h.grpc.requests().is_empty());
    let Some(Outcome::Grpc(out)) = &h.app.live else {
        panic!("expected a gRPC outcome");
    };
    assert_eq!(
        (out.status.is_none(), out.error.as_deref()),
        (true, Some("no reflection"))
    );
}

// ---- gRPC: method picker -------------------------------------------------------------

async fn loaded_grpc_harness() -> Harness {
    let mut h = grpc_harness(FakeGrpc::new(Ok(fixture_schema()))).await;
    h.app.handle_key(ctrl('l'));
    pump(&mut h, |a| a.schema.is_some()).await;
    h
}

fn picker_names(app: &App) -> Vec<String> {
    app.picker_matches()
        .iter()
        .map(|m| m.name.clone())
        .collect()
}

#[tokio::test]
async fn ctrl_n_opens_the_picker_listing_every_method_by_service() {
    let mut h = loaded_grpc_harness().await;
    h.app.handle_key(ctrl('p'));
    assert!(h.app.picker.is_some());
    assert_eq!(
        picker_names(&h.app),
        ["Chat", "Collect", "Create", "GetUser", "ListUsers", "Tree"]
    );

    let out = grpc_screen(&h.app);
    for expected in [
        "Pick a method",
        "demo.v1.Demo",
        "GetUser  [unary]",
        "ListUsers  [server-stream]",
        "Collect  [client-stream]",
        "Chat  [bidi-stream]",
    ] {
        assert!(out.contains(expected), "missing `{expected}` in:\n{out}");
    }
    assert_eq!(
        h.app.method,
        Method::Get,
        "Ctrl+P does not cycle HTTP methods in gRPC mode"
    );
}

#[tokio::test]
async fn typing_filters_the_picker_ignoring_case() {
    let mut h = loaded_grpc_harness().await;
    h.app.handle_key(ctrl('p'));
    type_text(&mut h.app, "getu");
    assert_eq!(picker_names(&h.app), ["GetUser"]);

    for _ in 0..4 {
        h.app.handle_key(key(KeyCode::Backspace));
    }
    type_text(&mut h.app, "DEMO.V1.DEMO/c");
    assert_eq!(picker_names(&h.app), ["Chat", "Collect", "Create"]);

    type_text(&mut h.app, "zzz");
    assert!(picker_names(&h.app).is_empty());
    assert!(grpc_screen(&h.app).contains("no method matches"));
    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!(h.app.selected_method, None, "nothing to pick");
}

#[tokio::test]
async fn picking_into_an_empty_body_fills_the_skeleton() {
    let mut h = loaded_grpc_harness().await;
    h.app.handle_key(ctrl('p'));
    type_text(&mut h.app, "listusers");
    h.app.handle_key(key(KeyCode::Enter));

    assert!(h.app.picker.is_none());
    assert_eq!(
        h.app.selected_method.as_deref(),
        Some("demo.v1.Demo/ListUsers")
    );
    let body: serde_json::Value = serde_json::from_str(&h.app.body_text()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"name": "", "pageSize": 0, "delayMs": 0})
    );
    assert!(grpc_screen(&h.app).contains("[server-stream]"));
}

#[tokio::test]
async fn picking_keeps_a_body_the_user_wrote() {
    let mut h = loaded_grpc_harness().await;
    h.app.body = TextArea::new(vec!["{\"id\": 42}".into()]);
    h.app.handle_key(ctrl('p'));
    type_text(&mut h.app, "getuser");
    h.app.handle_key(key(KeyCode::Enter));

    assert_eq!(
        h.app.selected_method.as_deref(),
        Some("demo.v1.Demo/GetUser")
    );
    assert_eq!(h.app.body_text(), "{\"id\": 42}");
}

#[tokio::test]
async fn arrow_keys_move_the_highlight_and_esc_closes_without_picking() {
    let mut h = loaded_grpc_harness().await;
    h.app.handle_key(ctrl('p'));
    h.app.handle_key(key(KeyCode::Down));
    h.app.handle_key(ctrl('n')); // also moves down while open
    assert_eq!(h.app.picker.as_ref().unwrap().selected, 2);
    h.app.handle_key(key(KeyCode::Up));
    assert_eq!(h.app.picker.as_ref().unwrap().selected, 1);
    for _ in 0..20 {
        h.app.handle_key(key(KeyCode::Down));
    }
    assert_eq!(
        h.app.picker.as_ref().unwrap().selected,
        5,
        "stops at the last"
    );

    h.app.handle_key(key(KeyCode::Esc));
    assert!(h.app.picker.is_none());
    assert_eq!(h.app.selected_method, None);

    h.app.handle_key(ctrl('p'));
    h.app.handle_key(key(KeyCode::Down));
    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!(
        h.app.selected_method.as_deref(),
        Some("demo.v1.Demo/Collect")
    );
}

#[tokio::test]
async fn the_picker_needs_a_schema_for_the_current_address() {
    let mut h = grpc_harness(FakeGrpc::default()).await;
    h.app.handle_key(ctrl('p'));
    assert!(h.app.picker.is_none());
    assert_eq!(
        h.app.status.as_deref(),
        Some("load the schema first (Ctrl+L)")
    );

    let mut h = loaded_grpc_harness().await;
    h.app.url = TextArea::new(vec!["http://other:1".into()]);
    h.app.handle_key(ctrl('p'));
    assert!(
        h.app.picker.is_none(),
        "a schema loaded for another address is not offered"
    );
}

#[tokio::test]
async fn the_method_box_opens_the_picker_with_enter_or_a_click() {
    let mut h = loaded_grpc_harness().await;
    h.app.focus = Focus::Method;
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.picker.is_some());
    h.app.handle_key(key(KeyCode::Esc));

    let a = ui::areas_for(SCREEN, Kind::Grpc);
    click(&mut h.app, a.rpc.x + 3, a.rpc.y + 1);
    assert!(h.app.picker.is_some());
    assert_eq!(h.app.focus, Focus::Method);
}

#[tokio::test]
async fn clicking_a_picker_row_picks_it_and_clicking_outside_closes() {
    let mut h = loaded_grpc_harness().await;
    h.app.handle_key(ctrl('p'));
    let popup = ui::picker_area(SCREEN);
    let list = ui::picker_list_area(popup);

    // Row 0 is the service header, row 1 is `Chat`, row 4 is `GetUser`.
    click(&mut h.app, list.x + 4, list.y);
    assert!(h.app.picker.is_some(), "a header row picks nothing");
    click(&mut h.app, list.x + 4, list.y + 4);
    assert!(h.app.picker.is_none());
    assert_eq!(
        h.app.selected_method.as_deref(),
        Some("demo.v1.Demo/GetUser")
    );

    h.app.handle_key(ctrl('p'));
    click(&mut h.app, 0, 0); // on the left panel
    assert!(h.app.picker.is_none());
    assert_eq!(
        h.app.selected_method.as_deref(),
        Some("demo.v1.Demo/GetUser")
    );
}

#[tokio::test]
async fn sending_without_a_method_asks_for_one_and_sends_nothing() {
    let mut h = loaded_grpc_harness().await;
    h.app.handle_key(ctrl('s'));
    assert_eq!(
        h.app.status.as_deref(),
        Some("pick a method first (Ctrl+P)")
    );
    assert!(!h.app.sending);
    assert!(h.grpc.requests().is_empty());
}

#[tokio::test]
async fn rest_mode_ctrl_p_cycles_methods_back() {
    let mut h = harness().await;
    h.app.handle_key(ctrl('p'));
    assert_eq!(h.app.method, Method::Options);
    assert!(h.app.picker.is_none());
}

// ---- gRPC: live responses and cancel -----------------------------------------------------

fn message(json: &str) -> FakeStep {
    FakeStep::Event(CallEvent::Message(json.into()))
}

fn done_with(code: i32, message: &str, trailers: usize, elapsed_ms: u64) -> FakeStep {
    FakeStep::Event(CallEvent::Done(GrpcOutcome {
        messages: vec![],
        status: Some(GrpcStatus {
            code,
            message: message.into(),
            trailers: (0..trailers)
                .map(|i| Header::new(format!("t{i}"), "v"))
                .collect(),
        }),
        elapsed: Duration::from_millis(elapsed_ms),
        ..Default::default()
    }))
}

async fn streaming_harness(script: Vec<FakeStep>) -> Harness {
    let fake = FakeGrpc::new(Ok(fixture_schema())).with_script(script);
    let mut h = grpc_harness(fake).await;
    h.app.selected_method = Some("demo.v1.Demo/ListUsers".into());
    h
}

fn live_messages(app: &App) -> usize {
    match &app.live {
        Some(Outcome::Grpc(g)) => g.messages.len(),
        _ => 0,
    }
}

#[tokio::test]
async fn a_message_is_on_screen_while_the_call_is_still_open() {
    let mut h = streaming_harness(vec![
        FakeStep::Event(CallEvent::Headers(vec![Header::new("x-h", "1")])),
        message("{\"id\":1}"),
        FakeStep::HoldOpen,
    ])
    .await;
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| live_messages(a) == 1).await;

    assert!(h.app.sending, "the call has not ended");
    let out = grpc_screen(&h.app);
    for expected in ["streaming 1", "^X cancel", "#1", "\"id\": 1", "x-h: 1"] {
        assert!(out.contains(expected), "missing `{expected}` in:\n{out}");
    }
    assert!(
        h.app.history.is_empty(),
        "history is written when the call ends"
    );
}

#[tokio::test]
async fn ctrl_x_cancels_keeps_the_messages_and_records_the_call() {
    let mut h = streaming_harness(vec![
        message("{\"id\":1}"),
        message("{\"id\":2}"),
        FakeStep::HoldOpen,
    ])
    .await;
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| live_messages(a) == 2).await;

    h.app.handle_key(ctrl('x'));
    pump(&mut h, |a| !a.sending && a.history.len() == 1).await;

    let Some(Outcome::Grpc(out)) = &h.app.live else {
        panic!("expected a gRPC outcome");
    };
    assert_eq!(out.status.as_ref().unwrap().code, 1);
    assert_eq!(out.messages.len(), 2);
    let screen = grpc_screen(&h.app);
    assert!(
        screen.contains("CANCELLED (1)") && screen.contains("#2"),
        "{screen}"
    );

    let entry = h.store.get(h.app.history[0].id).await.unwrap().unwrap();
    let Outcome::Grpc(stored) = entry.outcome else {
        panic!("expected a gRPC entry");
    };
    assert_eq!((stored.status.unwrap().code, stored.messages.len()), (1, 2));
}

#[tokio::test]
async fn a_second_send_during_a_call_is_refused() {
    let mut h = streaming_harness(vec![FakeStep::HoldOpen]).await;
    h.app.handle_key(ctrl('s'));
    assert!(h.app.sending);

    h.app.handle_key(ctrl('s'));
    assert_eq!(
        h.app.status.as_deref(),
        Some("a request is already in flight")
    );
    pump(&mut h, |a| a.schema.is_some()).await; // the first call got going
    h.app.handle_key(ctrl('x'));
    pump(&mut h, |a| !a.sending).await;
    assert_eq!(h.grpc.requests().len(), 1, "only one call was made");
}

#[tokio::test]
async fn ctrl_x_with_nothing_running_says_so() {
    let mut h = harness().await;
    h.app.handle_key(ctrl('x'));
    assert_eq!(h.app.notice.as_deref(), Some("nothing to cancel"));
}

#[tokio::test]
async fn finished_call_shows_numbered_messages_status_elapsed_and_trailers() {
    let mut h = streaming_harness(vec![
        message("{\"id\":1}"),
        message("{\"id\":2}"),
        done_with(0, "", 2, 312),
    ])
    .await;
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| !a.sending && a.history.len() == 1).await;

    let out = grpc_screen(&h.app);
    for expected in [
        "#1",
        "#2",
        "OK (0)",
        "312 ms",
        "2 trailers",
        "trailer t0: v",
    ] {
        assert!(out.contains(expected), "missing `{expected}` in:\n{out}");
    }
}

#[tokio::test]
async fn an_error_status_is_shown_with_its_message() {
    let mut h = streaming_harness(vec![done_with(5, "user 7 not found", 0, 4)]).await;
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| !a.sending && a.history.len() == 1).await;

    let out = grpc_screen(&h.app);
    assert!(
        out.contains("NOT_FOUND (5)") && out.contains("NOT_FOUND: user 7 not found"),
        "{out}"
    );
    assert_eq!(h.app.history[0].status, Some(5));
}

#[tokio::test]
async fn a_call_that_never_reached_the_server_shows_its_error() {
    let fake = FakeGrpc::new(Ok(fixture_schema())).with_script(vec![FakeStep::Event(
        CallEvent::Done(GrpcOutcome {
            error: Some("cannot connect to http://localhost:50051: refused".into()),
            ..Default::default()
        }),
    )]);
    let mut h = grpc_harness(fake).await;
    h.app.selected_method = Some("demo.v1.Demo/GetUser".into());
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| !a.sending && a.history.len() == 1).await;

    let out = grpc_screen(&h.app);
    assert!(
        out.contains("failed") && out.contains("cannot connect"),
        "{out}"
    );
    assert_eq!(h.app.history[0].status, None);
}

// ---- both lists tag rows by kind -------------------------------------------------------

/// The left panel of a 200-column screen (50 columns wide), one string per row.
fn left_panel(app: &App) -> String {
    text(&render(app, 200, 30))
        .lines()
        .map(|l| l.chars().take(50).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn grpc_entry(method: &str, code: Option<i32>, error: Option<&str>) -> (Request, Outcome) {
    (
        Request::Grpc(GrpcRequest {
            address: "http://localhost:50051".into(),
            method: method.into(),
            ..Default::default()
        }),
        Outcome::Grpc(GrpcOutcome {
            status: code.map(|code| GrpcStatus {
                code,
                message: String::new(),
                trailers: vec![],
            }),
            error: error.map(str::to_owned),
            ..Default::default()
        }),
    )
}

#[tokio::test]
async fn history_rows_tag_grpc_calls_with_short_method_and_status_name() {
    let mut h = harness().await;
    let http = Request::Http(HttpRequest {
        method: Method::Post,
        url: "http://x/http-row".into(),
        ..Default::default()
    });
    h.store
        .record(&http, &Outcome::Response(ok_response()))
        .await
        .unwrap();
    for (method, code, error) in [
        ("user.v1.UserService/GetUser", Some(5), None),
        ("user.v1.UserService/ListUsers", Some(0), None),
        ("user.v1.UserService/Never", None, Some("refused")),
    ] {
        let (req, out) = grpc_entry(method, code, error);
        h.store.record(&req, &out).await.unwrap();
    }
    h.app.refresh_history();
    pump(&mut h, |a| a.history.len() == 4).await;
    h.app.set_tab(Tab::History);

    let left = left_panel(&h.app);
    let row = |needle: &str| {
        left.lines()
            .find(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("no row with `{needle}` in:\n{left}"))
            .to_owned()
    };
    let never = row("Never");
    assert!(never.contains("ERR") && never.contains("gRPC"), "{never}");
    let list = row("ListUsers");
    assert!(
        list.contains("OK") && list.contains("gRPC UserService/ListUsers"),
        "{list}"
    );
    let get = row("GetUser");
    assert!(
        get.contains("NOT_FOUND") && get.contains("gRPC UserService/GetUser"),
        "{get}"
    );
    assert!(!get.contains("user.v1."), "the package is dropped: {get}");
    let http_row = row("http-row");
    assert!(
        http_row.contains("200") && http_row.contains("POST") && !http_row.contains("gRPC"),
        "{http_row}"
    );
}

#[tokio::test]
async fn stored_rows_tag_grpc_templates_and_preview_and_load_them() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("projects/api");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("a-http.toml"),
        "name = \"List things\"\nmethod = \"GET\"\nurl = \"http://x/things\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("b-grpc.toml"),
        "name = \"Get user\"\nkind = \"grpc\"\naddress = \"http://localhost:50051\"\n\
         method = \"user.v1.UserService/GetUser\"\nreflection = true\nbody = '{\"id\": 7}'\n",
    )
    .unwrap();
    let store = History::open(&tmp.path().join("db.sqlite3")).await.unwrap();
    let (tx, _rx) = unbounded_channel();
    let mut app = App::new(
        Arc::new(FakeClient::new(Ok(ok_response()))),
        Arc::new(FakeGrpc::default()),
        store,
        load_projects(&tmp.path().join("projects")),
        tx,
    );
    app.set_tab(Tab::Stored);

    let left = left_panel(&app);
    assert!(left.contains("GET    List things"), "{left}");
    assert!(left.contains("gRPC   Get user"), "{left}");

    // Moving over the gRPC template previews it, whatever the editor is in.
    app.handle_key(key(KeyCode::Down));
    assert_eq!(app.view().request.kind, Kind::Grpc);
    assert!(text(&render(&app, 120, 30)).contains("Address (preview)"));
    assert_eq!(app.kind, Kind::Http);

    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.kind, Kind::Grpc);
    assert_eq!(app.url_text(), "http://localhost:50051");
    assert_eq!(
        app.selected_method.as_deref(),
        Some("user.v1.UserService/GetUser")
    );
    assert_eq!(app.schema_source(), SchemaSource::Reflection);
    assert_eq!(app.body_text(), "{\"id\": 7}");
}

// ---- gRPC: copy and reading panel ----------------------------------------------------------

/// A finished call as `Done` carries it.
fn finished(messages: &[&str], stream: bool, code: i32, status_message: &str) -> FakeStep {
    FakeStep::Event(CallEvent::Done(GrpcOutcome {
        messages: messages.iter().map(|m| m.to_string()).collect(),
        status: Some(GrpcStatus {
            code,
            message: status_message.into(),
            trailers: vec![],
        }),
        response_stream: stream,
        ..Default::default()
    }))
}

async fn after_call(method: &str, script: Vec<FakeStep>) -> Harness {
    let fake = FakeGrpc::new(Ok(fixture_schema())).with_script(script);
    let mut h = grpc_harness(fake).await;
    h.app.selected_method = Some(method.into());
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| !a.sending && a.history.len() == 1).await;
    h
}

fn copied(app: &mut App) -> Option<serde_json::Value> {
    app.focus = Focus::List;
    app.handle_key(key(KeyCode::Char('y')));
    app.take_clipboard()
        .map(|text| serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text)))
}

#[tokio::test]
async fn copying_a_streamed_response_copies_a_json_array_of_the_messages() {
    let mut h = after_call(
        "demo.v1.Demo/ListUsers",
        vec![finished(&["{\"id\":1}", "{\"id\":2}"], true, 0, "")],
    )
    .await;
    assert_eq!(
        copied(&mut h.app),
        Some(serde_json::json!([{"id": 1}, {"id": 2}]))
    );
    assert!(h.app.notice.as_deref().unwrap().starts_with("copied "));
}

#[tokio::test]
async fn copying_a_unary_response_copies_the_single_message() {
    let mut h = after_call(
        "demo.v1.Demo/GetUser",
        vec![finished(&["{\"id\":1,\"name\":\"a\"}"], false, 0, "")],
    )
    .await;
    assert_eq!(
        copied(&mut h.app),
        Some(serde_json::json!({"id": 1, "name": "a"}))
    );
}

#[tokio::test]
async fn copying_an_error_status_or_a_connection_error_copies_that_text() {
    let mut h = after_call(
        "demo.v1.Demo/GetUser",
        vec![finished(&[], false, 5, "user 7 not found")],
    )
    .await;
    assert_eq!(
        copied(&mut h.app),
        Some(serde_json::Value::String(
            "NOT_FOUND: user 7 not found".into()
        ))
    );

    let refused = FakeStep::Event(CallEvent::Done(GrpcOutcome {
        error: Some("cannot connect: refused".into()),
        ..Default::default()
    }));
    let mut h = after_call("demo.v1.Demo/GetUser", vec![refused]).await;
    assert_eq!(
        copied(&mut h.app),
        Some(serde_json::Value::String("cannot connect: refused".into()))
    );
}

#[tokio::test]
async fn nothing_to_copy_for_a_successful_call_without_messages() {
    let mut h = after_call("demo.v1.Demo/GetUser", vec![finished(&[], false, 0, "")]).await;
    assert_eq!(copied(&mut h.app), None);
    assert_eq!(h.app.notice.as_deref(), Some("nothing to copy"));
}

#[tokio::test]
async fn the_reading_panel_shows_the_array_for_streams_and_the_message_for_unary() {
    let mut h = after_call(
        "demo.v1.Demo/ListUsers",
        vec![finished(&["{\"id\":1}", "{\"id\":2}"], true, 0, "")],
    )
    .await;
    h.app.focus = Focus::Response;
    h.app.handle_key(key(KeyCode::Enter));
    let out = grpc_screen(&h.app);
    assert!(out.contains("Response body - JSON"), "{out}");
    assert!(
        out.contains('[') && out.contains("\"id\": 1") && out.contains("\"id\": 2"),
        "{out}"
    );
    h.app.handle_key(key(KeyCode::Esc));

    let mut h = after_call(
        "demo.v1.Demo/GetUser",
        vec![finished(&["{\"id\":9}"], false, 0, "")],
    )
    .await;
    h.app.focus = Focus::Response;
    h.app.handle_key(key(KeyCode::Enter));
    let out = grpc_screen(&h.app);
    assert!(
        out.contains("\"id\": 9") && !out.contains("[{"),
        "formatted: {out}"
    );
    h.app.handle_key(key(KeyCode::Char('f')));
    assert!(grpc_screen(&h.app).contains("{\"id\":9}"), "f shows it raw");
}

#[tokio::test]
async fn the_reading_panel_has_nothing_to_open_for_an_empty_unary_response() {
    let mut h = after_call("demo.v1.Demo/GetUser", vec![finished(&[], false, 0, "")]).await;
    h.app.focus = Focus::Response;
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.modal.is_none());
    assert_eq!(h.app.notice.as_deref(), Some("the response body is empty"));
}

// ---- key help --------------------------------------------------------------------------

#[tokio::test]
async fn the_status_bar_help_matches_the_mode_and_lists_the_grpc_keys() {
    let mut h = harness().await;
    let rest = grpc_screen(&h.app);
    assert!(
        rest.contains("Ctrl+G kind") && rest.contains("Ctrl+S send"),
        "{rest}"
    );
    assert!(!rest.contains("Ctrl+X"), "{rest}");

    h.app.handle_key(ctrl('g'));
    h.app.handle_key(ctrl('g'));
    let grpc = grpc_screen(&h.app);
    for key in [
        "Ctrl+G kind",
        "Ctrl+L schema",
        "Ctrl+P method",
        "Ctrl+X cancel",
    ] {
        assert!(grpc.contains(key), "missing `{key}` in:\n{grpc}");
    }
    // No line may be cut off at 120 columns, next to the version tag.
    let room = ui::status_text_width(120);
    for help in [ui::HELP_REST, ui::HELP_GRPC, ui::HELP_WS, ui::HELP_GRAPHQL] {
        assert!(help.len() <= room, "{help}");
    }
}

#[test]
fn every_grpc_key_is_documented_in_the_readme() {
    let readme =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
    for key in [
        "`Ctrl+G`", "`Ctrl+L`", "`Ctrl+O`", "`Ctrl+K`", "`Ctrl+X`", "`Ctrl+N`", "`Ctrl+P`",
    ] {
        assert!(readme.contains(key), "README lacks {key}");
    }
}

#[tokio::test]
async fn question_mark_opens_the_keybindings_menu_and_enter_runs_a_row() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Char('?')));
    assert_eq!(h.app.help, Some(0));
    let out = text(&render(&h.app, 120, 30));
    assert!(
        out.contains("Keybindings") && out.contains("<ctrl+s>") && out.contains("Send the request"),
        "{out}"
    );

    // Rows are listed in `commands()` order; run "Focus next panel" (the first).
    assert_eq!(h.app.focus, Focus::List);
    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!(h.app.help, None);
    assert_eq!(h.app.focus, Focus::Url);

    // Down moves the selection; Esc closes without running.
    h.app.handle_key(key(KeyCode::F(1)));
    h.app.handle_key(key(KeyCode::Down));
    assert_eq!(h.app.help, Some(1));
    h.app.handle_key(key(KeyCode::Esc));
    assert_eq!(h.app.help, None);
    assert_eq!(h.app.focus, Focus::Url);
}

#[tokio::test]
async fn question_mark_types_in_text_fields_and_f1_opens_the_menu() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    assert_eq!(h.app.focus, Focus::Url);
    h.app.handle_key(key(KeyCode::Char('?')));
    assert_eq!(h.app.help, None);
    // the address is a text field, so no menu; in REST the `?` opens the URL params
    assert_eq!(h.app.focus, Focus::Params);
    h.app.handle_key(key(KeyCode::Char('?')));
    assert_eq!(h.app.help, None);
    h.app.handle_key(key(KeyCode::F(1)));
    assert_eq!(h.app.help, Some(0));
}

#[tokio::test]
async fn the_keybindings_menu_lists_only_commands_of_the_current_mode() {
    let mut h = harness().await;
    let rest: Vec<_> = h.app.commands().iter().map(|c| c.description).collect();
    assert!(rest.contains(&"Previous HTTP method") && !rest.contains(&"Load the schema"));
    h.app.handle_key(ctrl('g'));
    h.app.handle_key(ctrl('g'));
    let grpc: Vec<_> = h.app.commands().iter().map(|c| c.description).collect();
    assert!(grpc.contains(&"Load the schema") && !grpc.contains(&"Next HTTP method"));
}

#[tokio::test]
async fn ctrl_n_clears_the_form_for_a_new_request() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://x/y");
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "{\"a\":1}");
    h.app.method = Method::Post;
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| a.live.is_some()).await;

    h.app.handle_key(ctrl('n'));
    assert_eq!(h.app.url_text(), "");
    assert_eq!(h.app.body_text(), "");
    assert_eq!(h.app.method, Method::Get);
    assert!(h.app.live.is_none());
    assert_eq!(h.app.focus, Focus::Url);

    // it works from the list too, and a running request blocks it
    h.app.handle_key(key(KeyCode::Esc));
    type_text(&mut h.app, "q"); // list focus: `q` would quit, so only check Ctrl+N below
    h.app.should_quit = false;
    h.app.handle_key(ctrl('n'));
    assert_eq!(h.app.focus, Focus::Url);
}

#[tokio::test]
async fn the_version_tag_stays_bottom_right_whatever_the_status() {
    let mut h = harness().await;
    let tag = ui::VERSION;
    for status in [None, Some("x".repeat(300))] {
        h.app.status = status;
        let buf = render(&h.app, 120, 30);
        let last: String = (0..120).map(|x| buf[(x, 29)].symbol()).collect();
        assert!(last.trim_end().ends_with(tag), "{last}");
    }
}

static OPENED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[tokio::test]
async fn clicking_contribute_opens_the_repository_left_of_the_version() {
    let mut h = harness().await;
    h.app = h
        .app
        .with_opener(|url| OPENED.lock().unwrap().push(url.to_owned()));
    let area = ui::contribute_area(SCREEN);
    let buf = render(&h.app, 120, 30);
    let last: String = (0..120).map(|x| buf[(x, 29)].symbol()).collect();
    assert!(
        last.trim_end()
            .ends_with(&format!("Contribute  {}", ui::VERSION)),
        "{last}"
    );
    click(&mut h.app, area.x - 1, 29); // just left of the link
    assert!(OPENED.lock().unwrap().is_empty());
    click(&mut h.app, area.x + 2, 29);
    assert_eq!(
        *OPENED.lock().unwrap(),
        ["https://github.com/LeoBorai/hozd"]
    );
}

// ---- body types ------------------------------------------------------------

use hozd::client::{Body, BodyKind, Field, JsonValue, Part};

fn alt(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::ALT)
}

/// A harness focused on the body editor of a REST request.
async fn body_harness() -> Harness {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab)); // URL
    type_text(&mut h.app, "http://x/y");
    h.app.handle_key(key(KeyCode::Tab)); // Body
    assert_eq!(h.app.focus, Focus::Body);
    h
}

fn body_of(app: &App) -> Option<Body> {
    app.editor_request().body
}

#[tokio::test]
async fn ctrl_y_cycles_through_every_body_type() {
    let mut h = body_harness().await;
    assert_eq!(h.app.body_kind, BodyKind::JsonRaw);
    let mut seen = Vec::new();
    for _ in 0..6 {
        h.app.handle_key(ctrl('y'));
        seen.push(h.app.body_kind);
    }
    assert_eq!(
        seen,
        [
            BodyKind::Form,
            BodyKind::Multipart,
            BodyKind::File,
            BodyKind::Text,
            BodyKind::Json,
            BodyKind::JsonRaw
        ]
    );
    assert!(text(&render(&h.app, 120, 29)).contains("JSON (RAW)"));
}

#[tokio::test]
async fn text_body_is_plain_text() {
    let mut h = body_harness().await;
    h.app.set_body_kind(BodyKind::Text);
    type_text(&mut h.app, "hello");
    assert_eq!(body_of(&h.app), Some(Body::Text("hello".into())));
}

#[tokio::test]
async fn json_fields_of_every_type_build_a_body() {
    let mut h = body_harness().await;
    h.app.set_body_kind(BodyKind::Json);
    type_text(&mut h.app, "name");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "ada");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "age");
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(ctrl('r')); // number
    type_text(&mut h.app, "36");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "tags");
    for _ in 0..5 {
        h.app.handle_key(ctrl('r')); // string > number > boolean > null > object > array
    }
    h.app.handle_key(key(KeyCode::Enter)); // first item
    type_text(&mut h.app, "x");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "y");
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(alt(KeyCode::Left)); // leave the array
    type_text(&mut h.app, "ok");
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(ctrl('r'));
    h.app.handle_key(ctrl('r')); // boolean
    h.app.handle_key(key(KeyCode::Char(' '))); // true

    assert_eq!(
        h.app.try_request().unwrap().body,
        Some(Body::Json(
            JsonValue::parse(r#"{"name":"ada","age":36,"tags":["x","y"],"ok":true}"#).unwrap()
        ))
    );
    let out = text(&render(&h.app, 120, 29));
    assert!(
        out.contains("tags") && out.contains("array") && out.contains("boolean"),
        "{out}"
    );
}

#[tokio::test]
async fn an_invalid_json_number_blocks_sending() {
    let mut h = body_harness().await;
    h.app.set_body_kind(BodyKind::Json);
    type_text(&mut h.app, "n");
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(ctrl('r'));
    type_text(&mut h.app, "oops");
    h.app.handle_key(ctrl('s'));
    assert!(
        h.app
            .status
            .as_deref()
            .unwrap_or_default()
            .contains("not a number")
    );
    assert!(h.fake.requests().is_empty());
}

#[tokio::test]
async fn switching_between_json_fields_and_raw_json_keeps_the_document() {
    let mut h = body_harness().await;
    type_text(&mut h.app, r#"{"a": [1, 2]}"#);
    h.app.set_body_kind(BodyKind::Json);
    assert_eq!(
        h.app.json.to_value(true).unwrap(),
        JsonValue::parse(r#"{"a":[1,2]}"#).unwrap()
    );
    // edit the fields, then print them as text
    h.app.set_body_kind(BodyKind::JsonRaw);
    assert_eq!(h.app.body_text(), "{\n  \"a\": [\n    1,\n    2\n  ]\n}");
}

#[tokio::test]
async fn form_rows_build_a_form_body() {
    let mut h = body_harness().await;
    h.app.set_body_kind(BodyKind::Form);
    type_text(&mut h.app, "q");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "a b");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "n");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "1");
    assert_eq!(
        body_of(&h.app),
        Some(Body::Form(vec![
            Field::new("q", "a b"),
            Field::new("n", "1")
        ]))
    );
}

#[tokio::test]
async fn at_in_a_multipart_value_suggests_files_and_tab_accepts() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("photo.png"), "").unwrap();
    std::fs::write(dir.path().join("notes.txt"), "").unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    let root = dir.path().to_str().unwrap();

    let mut h = body_harness().await;
    h.app.set_body_kind(BodyKind::Multipart);
    type_text(&mut h.app, "title");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "plain");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "pic");
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.suggestions.items.is_empty(), "no @, no menu");

    type_text(&mut h.app, &format!("@{root}/p"));
    let items: Vec<&str> = h
        .app
        .suggestions
        .items
        .iter()
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(items, [format!("@{root}/photo.png")]);
    assert!(text(&render(&h.app, 120, 29)).contains("photo.png"));

    h.app.handle_key(key(KeyCode::Tab));
    assert!(h.app.suggestions.items.is_empty());
    assert_eq!(
        h.app.focus,
        Focus::Body,
        "Tab accepted instead of moving on"
    );

    assert_eq!(
        body_of(&h.app),
        Some(Body::Multipart(vec![
            Part::text("title", "plain"),
            Part::file("pic", format!("{root}/photo.png")),
        ]))
    );
}

#[tokio::test]
async fn a_directory_suggestion_opens_its_content() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/inner.bin"), "").unwrap();
    let root = dir.path().to_str().unwrap();

    let mut h = body_harness().await;
    h.app.set_body_kind(BodyKind::File);
    type_text(&mut h.app, &format!("@{root}/s"));
    h.app.handle_key(key(KeyCode::Tab));
    assert_eq!(h.app.file_text(), format!("@{root}/sub/"));
    let items: Vec<&str> = h
        .app
        .suggestions
        .items
        .iter()
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(items, [format!("@{root}/sub/inner.bin")]);
}

#[tokio::test]
async fn file_body_is_resolved_from_the_at_path() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("data.bin");
    std::fs::write(&file, "x").unwrap();

    let mut h = body_harness().await;
    h.app.set_body_kind(BodyKind::File);
    type_text(&mut h.app, &format!("@{}", file.display()));
    assert_eq!(
        h.app.try_request().unwrap().body,
        Some(Body::File(file.display().to_string()))
    );

    // a path that does not exist is caught before sending
    h.app.file = ratatui_textarea::TextArea::new(vec!["@/definitely/not/here".into()]);
    h.app.handle_key(ctrl('s'));
    assert!(
        h.app
            .status
            .as_deref()
            .unwrap_or_default()
            .contains("cannot read")
    );
    assert!(h.fake.requests().is_empty());
}

#[tokio::test]
async fn an_escaped_at_is_text() {
    let mut h = body_harness().await;
    h.app.set_body_kind(BodyKind::Multipart);
    type_text(&mut h.app, "handle");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "@@ada");
    assert!(h.app.suggestions.items.is_empty());
    assert_eq!(
        body_of(&h.app),
        Some(Body::Multipart(vec![Part::text("handle", "@ada")]))
    );
}

#[tokio::test]
async fn loading_a_request_restores_its_body_type() {
    let mut h = harness().await;
    let bodies = [
        Body::Text("t".into()),
        Body::Json(JsonValue::parse(r#"{"a":{"b":[1]}}"#).unwrap()),
        Body::JsonRaw("{ \"x\": 1 }".into()),
        Body::Form(vec![Field::new("a", "b")]),
        Body::Multipart(vec![Part::text("a", "@b"), Part::file("f", "/tmp/x.png")]),
        Body::File("/tmp/x.bin".into()),
    ];
    for body in bodies {
        h.app.load_request(&Request::Http(HttpRequest {
            method: Method::Post,
            url: "http://x".into(),
            headers: vec![],
            body: Some(body.clone()),
        }));
        assert_eq!(h.app.body_kind, body.kind());
        assert_eq!(h.app.editor_request().body, Some(body));
    }
    h.app.new_request();
    assert_eq!(h.app.body_kind, BodyKind::JsonRaw);
    assert_eq!(h.app.editor_request().body, None);
}

#[tokio::test]
async fn sending_a_form_hands_the_client_the_form_body() {
    let mut h = body_harness().await;
    h.app.set_body_kind(BodyKind::Form);
    type_text(&mut h.app, "a");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "1");
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |a| !a.sending).await;
    assert_eq!(
        h.fake.requests()[0].body,
        Some(Body::Form(vec![Field::new("a", "1")]))
    );
}

#[tokio::test]
async fn clicking_the_body_type_title_cycles_it() {
    let mut h = harness().await;
    let a = ui::areas(SCREEN);
    click(&mut h.app, a.body.right() - 4, a.body.y);
    assert_eq!(h.app.body_kind, BodyKind::Form);
}

#[tokio::test]
async fn ctrl_y_is_for_rest_only() {
    let mut h = harness().await;
    h.app.set_kind(hozd::client::Kind::Ws);
    h.app.handle_key(ctrl('y'));
    assert_eq!(h.app.body_kind, BodyKind::JsonRaw);
}

#[tokio::test]
async fn every_mode_shows_the_http_view_of_its_request() {
    let mut h = harness().await;
    for (kind, expect) in [
        (Kind::Grpc, "HTTP/2"),
        (Kind::Graphql, "POST / HTTP/1.1"),
        (Kind::Ws, "Upgrade: websocket"),
    ] {
        h.app.set_kind(kind);
        let out = text(&render(&h.app, 120, 40));
        assert!(out.contains(" HTTP "), "{kind:?}: {out}");
        assert!(out.contains(expect), "{kind:?}: {out}");
    }
}

#[tokio::test]
async fn a_query_in_the_address_moves_into_the_url_params_tab() {
    let mut h = harness().await;
    h.app.load_request(&Request::Http(HttpRequest {
        url: "http://example.com/a?q=a%20b&x=1".into(),
        ..Default::default()
    }));
    assert_eq!(h.app.url_text(), "http://example.com/a");
    assert_eq!(
        h.app.params.pairs(false).unwrap(),
        vec![("q".into(), "a b".into()), ("x".into(), "1".into())]
    );
    assert_eq!(
        h.app.try_request().unwrap().url,
        "http://example.com/a?q=a%20b&x=1"
    );
    let out = text(&render(&h.app, 120, 40));
    assert!(out.contains("URL Params (2)"), "{out}");
}

#[tokio::test]
async fn typing_a_question_mark_in_the_address_jumps_to_url_params() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://example.com/a?");
    assert_eq!(h.app.url_text(), "http://example.com/a");
    assert_eq!(
        (h.app.request_tab, h.app.focus),
        (RequestTab::Params, Focus::Params)
    );
    type_text(&mut h.app, "q");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "1");
    assert_eq!(h.app.try_request().unwrap().url, "http://example.com/a?q=1");
}

#[tokio::test]
async fn url_params_are_never_trimmed() {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://example.com");
    h.app.handle_key(key(KeyCode::Tab));
    h.app.handle_key(ctrl('t'));
    h.app.handle_key(ctrl('t'));
    type_text(&mut h.app, " a ");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, " b ");
    assert_eq!(
        h.app.try_request().unwrap().url,
        "http://example.com?%20a%20=%20b%20"
    );
}

#[tokio::test]
async fn long_url_params_are_not_hidden() {
    let mut h = harness().await;
    h.app.load_request(&Request::Http(HttpRequest {
        url: "http://example.com/a?delta=a_very_long_value_that_goes_on_and_on_and_on_forever_and_ever&e=5".into(),
        ..Default::default()
    }));
    h.app.handle_key(ctrl('t'));
    h.app.handle_key(ctrl('t'));
    let out = text(&render(&h.app, 80, 30));
    // the table shows the start of a long value, marked as cut
    assert!(
        out.contains("delta") && out.contains("a_very_long_value"),
        "{out}"
    );
    assert!(out.contains('…'), "{out}");
    // the HTTP view wraps instead of cutting, so the whole value is readable
    assert!(out.contains("and_on_forever_and_ever&e=5"), "{out}");
}

const JWT: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiYWRtaW4iOnRydWUsImlhdCI6MTUxNjIzOTAyMn0.KMUFsIDTnFmyG3nMiGM6H9FNFUROf3wh7SmqJp-QV30";

/// Opens the Auth tab of an empty REST request (Body, Headers, Params, Auth).
async fn on_auth_tab() -> Harness {
    let mut h = harness().await;
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://example.com");
    h.app.handle_key(key(KeyCode::Tab));
    for _ in 0..3 {
        h.app.handle_key(ctrl('t'));
    }
    assert_eq!(
        (h.app.request_tab, h.app.focus),
        (RequestTab::Auth, Focus::Auth)
    );
    h
}

fn authorization(h: &Harness) -> Option<String> {
    h.app
        .try_request()
        .unwrap()
        .headers
        .into_iter()
        .find(|h| h.name == "Authorization")
        .map(|h| h.value)
}

#[tokio::test]
async fn basic_auth_adds_an_authorization_header() {
    let mut h = on_auth_tab().await;
    assert_eq!(authorization(&h), None);
    h.app.handle_key(ctrl('r'));
    type_text(&mut h.app, "Aladdin");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "open sesame");
    assert_eq!(
        authorization(&h).as_deref(),
        Some("Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==")
    );
    let out = text(&render(&h.app, 120, 40));
    assert!(out.contains("Auth (Basic)"), "{out}");
    assert!(out.contains("Headers |"), "{out}");
    assert!(
        out.contains("Authorization: Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="),
        "{out}"
    );
}

#[tokio::test]
async fn free_text_authorization_is_sent_as_typed() {
    let mut h = on_auth_tab().await;
    h.app.handle_key(ctrl('r'));
    h.app.handle_key(ctrl('r'));
    h.app.handle_key(ctrl('r'));
    type_text(&mut h.app, "Digest abc");
    assert_eq!(authorization(&h).as_deref(), Some("Digest abc"));
}

#[tokio::test]
async fn a_jwt_is_decoded_and_verified_locally() {
    let mut h = on_auth_tab().await;
    h.app.handle_key(ctrl('r'));
    h.app.handle_key(ctrl('r'));
    // prefix, then the token
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, JWT);
    assert_eq!(authorization(&h), Some(format!("Bearer {JWT}")));
    let out = text(&render(&h.app, 140, 40));
    assert!(out.contains("Decoded Header"), "{out}");
    assert!(out.contains("\"alg\": \"HS256\""), "{out}");
    assert!(out.contains("\"name\": \"John Doe\""), "{out}");
    assert!(out.contains("✓ Valid JWT"), "{out}");
    assert!(!out.contains("✓ Signature Verified"), "{out}");

    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "wrong");
    let out = text(&render(&h.app, 140, 40));
    assert!(out.contains("✗ Invalid secret"), "{out}");

    for _ in 0..5 {
        h.app.handle_key(key(KeyCode::Backspace));
    }
    type_text(&mut h.app, "a-string-secret-at-least-256-bits-long");
    let out = text(&render(&h.app, 140, 40));
    assert!(out.contains("✓ Signature Verified"), "{out}");
    assert!(out.contains("✓ Valid secret"), "{out}");
}

#[tokio::test]
async fn an_invalid_jwt_is_reported_but_still_sent() {
    let mut h = on_auth_tab().await;
    h.app.handle_key(ctrl('r'));
    h.app.handle_key(ctrl('r'));
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "not-a-jwt");
    assert_eq!(authorization(&h).as_deref(), Some("Bearer not-a-jwt"));
    let out = text(&render(&h.app, 140, 40));
    assert!(out.contains("✗ Invalid JWT"), "{out}");
}

#[tokio::test]
async fn the_jwt_is_colored_by_part() {
    let mut h = on_auth_tab().await;
    h.app.handle_key(ctrl('r'));
    h.app.handle_key(ctrl('r'));
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, JWT);
    let buf = render(&h.app, 200, 45);
    let color_of = |needle: &str| {
        let out = text(&buf);
        let line = out.lines().position(|l| l.contains(needle)).unwrap();
        let col = out.lines().nth(line).unwrap().find(needle).unwrap();
        let col = out.lines().nth(line).unwrap()[..col].chars().count();
        buf[(col as u16, line as u16)].fg
    };
    assert_eq!(color_of("eyJhbGci"), Color::Magenta);
    assert_eq!(color_of("MjM0NTY3"), Color::Rgb(160, 110, 255));
    assert_eq!(color_of("KMUFsIDT"), Color::Cyan);
}

#[tokio::test]
async fn a_stored_authorization_header_moves_into_the_auth_tab() {
    let mut h = harness().await;
    h.app.load_request(&Request::Http(HttpRequest {
        url: "http://example.com".into(),
        headers: vec![
            Header::new("authorization", "Basic dTpw"),
            Header::new("x-a", "1"),
        ],
        ..Default::default()
    }));
    let req = h.app.try_request().unwrap();
    assert_eq!(
        req.headers,
        vec![
            Header::new("x-a", "1"),
            Header::new("Authorization", "Basic dTpw")
        ]
    );
    assert_eq!(
        h.app.headers.parse().unwrap(),
        vec![Header::new("x-a", "1")]
    );
}

#[tokio::test]
async fn a_header_typed_in_the_headers_tab_wins_over_the_auth_tab() {
    let mut h = harness().await;
    h.app.load_request(&Request::Http(HttpRequest {
        url: "http://example.com".into(),
        headers: vec![Header::new("authorization", "Basic dTpw")],
        ..Default::default()
    }));
    h.app.headers =
        hozd::tui::headers::HeaderEditor::from_headers(&[Header::new("Authorization", "Token x")]);
    let req = h.app.try_request().unwrap();
    assert_eq!(req.headers, vec![Header::new("Authorization", "Token x")]);
}

// ---- project variables ---------------------------------------------------

fn token_response() -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![],
        body: r#"{"data":{"token":"s3cr\"et"}}"#.into(),
        elapsed: Duration::from_millis(1),
        image: None,
    }
}

/// Types a capture row in the Variables panel.
fn add_capture(app: &mut App, name: &str, path: &str) {
    type_text(app, name);
    app.handle_key(key(KeyCode::Enter));
    type_text(app, path);
}

#[tokio::test]
async fn a_captured_variable_replaces_dollar_name_in_the_next_body() {
    let mut h = harness_with(Ok(token_response()), None).await;
    // first request: capture
    h.app.handle_key(ctrl('v')); // Variables panel, focus on the capture rows
    add_capture(&mut h.app, "auth_token", ".data.token");
    h.app.handle_key(key(KeyCode::Tab)); // list
    h.app.handle_key(key(KeyCode::Tab)); // URL
    type_text(&mut h.app, "http://example.com/login");
    h.app.send();
    pump(&mut h, |a| !a.sending).await;
    assert_eq!(h.app.vars.get("auth_token"), Some("s3cr\"et"));
    assert!(text(&render(&h.app, 120, 30)).contains("$auth_token"));

    // second request: use it
    h.app.new_request();
    type_text(&mut h.app, "http://example.com/me");
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, r#"{"t":"$auth_token","u":"$nope"}"#);
    h.app.send();
    pump(&mut h, |a| !a.sending).await;
    let sent = h.fake.requests().pop().unwrap();
    assert_eq!(
        sent.body.unwrap().preview(),
        r#"{"t":"s3cr\"et","u":"$nope"}"#
    );

    // switched off: sent as written
    h.app.handle_key(ctrl('b'));
    h.app.send();
    pump(&mut h, |a| !a.sending).await;
    let sent = h.fake.requests().pop().unwrap();
    assert!(sent.body.unwrap().preview().contains("$auth_token"));
}

#[tokio::test]
async fn deleting_a_capture_row_removes_its_variable() {
    let mut h = harness().await;
    h.app.handle_key(ctrl('v'));
    h.app.vars.set("gone", "1".into());
    type_text(&mut h.app, "gone");
    h.app.handle_key(ctrl('d'));
    assert_eq!(h.app.vars.get("gone"), None);
}

#[tokio::test]
async fn variables_apply_to_params_and_headers_with_their_own_toggles() {
    let mut h = harness().await;
    h.app.vars.set("tok", "abc".into());
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://example.com/a?");
    type_text(&mut h.app, "q");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "$tok");
    // headers tab
    h.app.request_tab = RequestTab::Headers;
    h.app.focus = Focus::Headers;
    type_text(&mut h.app, "X-Token");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "Bearer $tok");

    h.app.send();
    pump(&mut h, |a| !a.sending).await;
    let sent = h.fake.requests().pop().unwrap();
    assert_eq!(sent.url, "http://example.com/a?q=abc");
    assert_eq!(sent.headers[0].value, "Bearer abc");

    // headers off: only params substituted
    h.app.handle_key(ctrl('b'));
    assert!(!h.app.vars_headers && h.app.vars_params && h.app.vars_body);
    h.app.send();
    pump(&mut h, |a| !a.sending).await;
    let sent = h.fake.requests().pop().unwrap();
    assert_eq!(sent.url, "http://example.com/a?q=abc");
    assert_eq!(sent.headers[0].value, "Bearer $tok");

    // params off
    h.app.request_tab = RequestTab::Params;
    h.app.handle_key(ctrl('b'));
    h.app.send();
    pump(&mut h, |a| !a.sending).await;
    let sent = h.fake.requests().pop().unwrap();
    assert!(
        sent.url.contains("%24tok") || sent.url.contains("$tok"),
        "{}",
        sent.url
    );
}

#[tokio::test]
async fn variables_apply_to_graphql_headers() {
    let mut h = harness().await;
    h.app.vars.set("tok", "abc".into());
    while h.app.kind != Kind::Graphql {
        h.app.handle_key(ctrl('g'));
    }
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://example.com/g");
    h.app.request_tab = RequestTab::Headers;
    h.app.focus = Focus::Headers;
    type_text(&mut h.app, "Authorization");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "Bearer $tok");
    h.app.request_tab = RequestTab::Body;
    h.app.focus = Focus::Body;
    type_text(&mut h.app, "{ a }");
    h.app.send();
    pump(&mut h, |a| !a.sending).await;
    let sent = h.fake.requests().pop().unwrap();
    let auth = sent
        .headers
        .iter()
        .find(|x| x.name == "Authorization")
        .unwrap();
    assert_eq!(auth.value, "Bearer abc");
}

#[tokio::test]
async fn literal_captures_register_on_enter_and_on_blur() {
    let mut h = harness().await;
    h.app.handle_key(ctrl('v'));
    add_capture(&mut h.app, "a", "'one'");
    assert_eq!(h.app.vars.get("a"), None);
    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!(h.app.vars.get("a"), Some("one"));
    type_text(&mut h.app, "b");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "two");
    h.app.handle_key(key(KeyCode::Tab)); // blur
    assert_eq!(h.app.vars.get("b"), Some("two"));
}

#[tokio::test]
async fn the_http_preview_shows_variable_values() {
    let mut h = harness().await;
    h.app.vars.set("tok", "abc".into());
    h.app.handle_key(key(KeyCode::Tab));
    type_text(&mut h.app, "http://example.com/a?");
    type_text(&mut h.app, "q");
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "$tok");
    let out = text(&render(&h.app, 120, 40));
    assert!(out.contains("/a?q=abc"), "{out}");
    h.app.handle_key(ctrl('b'));
    let out = text(&render(&h.app, 120, 40));
    assert!(!out.contains("/a?q=abc"), "{out}");
}

fn ctrl_shift(c: char) -> KeyEvent {
    KeyEvent::new(
        KeyCode::Char(c),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )
}

/// Types a project name into the "Create project" row and presses Enter.
fn create_project(app: &mut App, name: &str) {
    app.handle_key(key(KeyCode::Enter)); // the first row is "Create project"
    type_text(app, name);
    app.handle_key(key(KeyCode::Enter));
}

/// Ctrl+Shift+D / R, then types the default name and confirms it.
fn create_named(app: &mut App, c: char) {
    app.handle_key(ctrl_shift(c));
    assert!(app.naming.is_some());
    type_text(
        app,
        if c == 'd' {
            "New directory"
        } else {
            "New request"
        },
    );
    app.handle_key(key(KeyCode::Enter));
}

#[tokio::test]
async fn creating_a_project_asks_for_a_name_then_enters_its_context() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);

    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "Pets");
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("+ Pets \u{23ce}"), "{out}");

    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.naming.is_none());
    assert_eq!(h.app.projects.len(), 1);
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("\u{25bc}") && out.contains("Pets"), "{out}");
    assert!(
        out.contains("Create directory") && out.contains("Create request"),
        "{out}"
    );
    assert!(
        !out.contains("Create project"),
        "no projects inside a project: {out}"
    );

    // stored in the database
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.store.list_projects().await.unwrap().len(), 1);

    // leaving the project closes it
    h.app.handle_key(key(KeyCode::Left));
    let out = text(&render(&h.app, 120, 30));
    assert!(
        out.contains("\u{25b6}") && out.contains("Create project"),
        "{out}"
    );
}

#[tokio::test]
async fn naming_a_request_over_a_closed_directory_shows_the_input_inside_it() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    create_project(&mut h.app, "Pets");
    create_named(&mut h.app, 'd');
    // close the directory, then step over it again
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(key(KeyCode::Up));
    h.app.handle_key(key(KeyCode::Down));
    h.app.handle_key(ctrl_shift('r'));
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("    + Request name \u{23ce}"), "{out}");
    type_text(&mut h.app, "Get pet");
    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!(h.app.projects[0].directories[0].requests.len(), 1);
    assert_eq!(h.app.selected_project_row().unwrap().depth, 2);
}

#[tokio::test]
async fn an_empty_name_is_not_accepted_and_escape_cancels() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    h.app.handle_key(key(KeyCode::Enter));
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.naming.is_some() && h.app.projects.is_empty());
    h.app.handle_key(key(KeyCode::Esc));
    assert!(h.app.naming.is_none());
}

#[tokio::test]
async fn shortcuts_create_and_focus_directories_and_requests() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    h.app.handle_key(ctrl_shift('d'));
    assert!(
        h.app.naming.is_none() && h.app.projects.is_empty(),
        "needs an open project"
    );

    create_project(&mut h.app, "Pets");
    create_named(&mut h.app, 'd');
    let sel = h.app.selected_project_row().unwrap();
    assert_eq!(sel.name, "New directory", "the new directory is selected");

    // a request made while the directory is selected goes inside it
    create_named(&mut h.app, 'r');
    let sel = h.app.selected_project_row().unwrap();
    assert_eq!(sel.name, "New request");
    assert_eq!(sel.depth, 2);
    assert_eq!(h.app.projects[0].directories[0].requests.len(), 1);

    // from the project line, requests land at the root
    h.app.handle_key(key(KeyCode::Up));
    h.app.handle_key(key(KeyCode::Up));
    create_named(&mut h.app, 'r');
    assert_eq!(h.app.projects[0].requests.len(), 1);

    tokio::time::sleep(Duration::from_millis(100)).await;
    let saved = h.store.list_projects().await.unwrap();
    assert_eq!(saved, h.app.projects);
}

#[tokio::test]
async fn create_rows_are_clickable() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    let a = ui::areas_with(SCREEN, Kind::Http, Some(hozd::tui::CenterTab::Request));
    click(&mut h.app, a.list.x + 3, a.list.y); // "Create project"
    assert!(h.app.naming.is_some());
    type_text(&mut h.app, "P");
    h.app.handle_key(key(KeyCode::Enter));
    // rows: project, create directory, create request
    click(&mut h.app, a.list.x + 3, a.list.y + 2);
    assert!(h.app.naming.is_some());
    type_text(&mut h.app, "New request");
    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!(h.app.selected_project_row().unwrap().name, "New request");
}

#[tokio::test]
async fn editing_the_metadata_title_renames_the_item_in_the_tree() {
    use hozd::tui::CenterTab;

    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    create_project(&mut h.app, "Pets");
    create_named(&mut h.app, 'r');
    h.app.handle_key(key(KeyCode::Char('m')));
    assert_eq!(h.app.center_tab, CenterTab::Metadata);

    h.app.handle_key(key(KeyCode::Tab)); // title box
    assert_eq!(h.app.focus, Focus::MetaTitle);
    for _ in 0.."New request".len() {
        h.app.handle_key(key(KeyCode::Backspace));
    }
    type_text(&mut h.app, "List pets");
    h.app.handle_key(key(KeyCode::Tab)); // description
    type_text(&mut h.app, "all of them");

    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("List pets"), "{out}");
    assert_eq!(h.app.projects[0].requests[0].name, "List pets");
    assert_eq!(
        h.app.projects[0].requests[0].description.as_deref(),
        Some("all of them")
    );

    h.app.handle_key(key(KeyCode::Esc)); // back to the list
    assert_eq!(h.app.selected_project_row().unwrap().name, "List pets");
    let want = h.app.projects.clone();
    tokio::time::timeout(Duration::from_secs(5), async {
        while h.store.list_projects().await.unwrap() != want {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("every edit reaches the database");
}

#[tokio::test]
async fn projects_tab_adds_request_and_metadata_tabs_over_the_center() {
    use hozd::tui::CenterTab;

    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains("Request") && out.contains("Metadata"), "{out}");

    create_project(&mut h.app, "Pets");
    let a = ui::areas_with(SCREEN, Kind::Http, Some(CenterTab::Request));
    click(&mut h.app, a.center_tabs.x + 17, a.center_tabs.y); // inside " Metadata "
    assert_eq!(h.app.center_tab, CenterTab::Metadata);
    let out = text(&render(&h.app, 120, 30));
    assert!(
        out.contains("Title (Project)") && out.contains("Pets"),
        "{out}"
    );

    h.app.handle_key(key(KeyCode::Char('r')));
    assert_eq!(h.app.center_tab, CenterTab::Request);

    h.app.set_tab(Tab::History);
    let out = text(&render(&h.app, 120, 30));
    assert!(!out.contains("Metadata"), "tabs only in the Projects tab");
}

#[tokio::test]
async fn backspace_deletes_an_empty_directory_and_a_request_without_asking() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    create_project(&mut h.app, "Pets");
    create_named(&mut h.app, 'd');
    h.app.handle_key(key(KeyCode::Backspace));
    assert!(h.app.confirm.is_none());
    assert!(h.app.projects[0].directories.is_empty());

    create_named(&mut h.app, 'r');
    assert_eq!(h.app.projects[0].requests.len(), 1);
    h.app.handle_key(key(KeyCode::Backspace));
    assert!(h.app.projects[0].requests.is_empty());

    // the project line itself is never deleted this way
    h.app.handle_key(key(KeyCode::Home));
    h.app.handle_key(key(KeyCode::Backspace));
    assert_eq!(h.app.projects.len(), 1);
}

#[tokio::test]
async fn a_directory_with_contents_asks_and_ok_deletes_it() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    create_project(&mut h.app, "Pets");
    create_named(&mut h.app, 'd');
    create_named(&mut h.app, 'r'); // inside the directory
    h.app.handle_key(key(KeyCode::Up)); // back on the directory
    h.app.handle_key(key(KeyCode::Backspace));

    let confirm = h.app.confirm.clone().expect("asks first");
    assert!(!confirm.ok, "Cancel is active by default");
    let out = text(&render(&h.app, 120, 30));
    assert!(
        out.contains("1 request") && out.contains("Ok") && out.contains("Cancel"),
        "{out}"
    );

    // Cancel keeps it
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.confirm.is_none());
    assert_eq!(h.app.projects[0].directories.len(), 1);

    // Ok deletes the directory and what is in it
    h.app.handle_key(key(KeyCode::Backspace));
    h.app.handle_key(key(KeyCode::Left));
    assert!(h.app.confirm.as_ref().unwrap().ok);
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.projects[0].directories.is_empty());

    let want = h.app.projects.clone();
    tokio::time::timeout(Duration::from_secs(5), async {
        while h.store.list_projects().await.unwrap() != want {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the deletion reaches the database");
}

#[tokio::test]
async fn escape_closes_the_question_without_deleting() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    create_project(&mut h.app, "Pets");
    create_named(&mut h.app, 'd');
    create_named(&mut h.app, 'd'); // a directory inside a directory
    h.app.handle_key(key(KeyCode::Up));
    h.app.handle_key(key(KeyCode::Backspace));
    assert!(h.app.confirm.is_some());
    h.app.handle_key(key(KeyCode::Esc));
    assert!(h.app.confirm.is_none());
    assert_eq!(h.app.projects[0].directories.len(), 1);
}

#[tokio::test]
async fn editing_a_loaded_project_request_updates_it_live_and_saves_on_leaving() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    create_project(&mut h.app, "Pets");
    create_named(&mut h.app, 'r'); // selects "New request"
    h.app.handle_key(key(KeyCode::Enter)); // loads it into the editor
    assert_eq!(h.app.focus, Focus::Url);

    type_text(&mut h.app, "http://pets.test/pets");
    let rest = h.app.projects[0].requests[0].api.as_rest().unwrap();
    assert_eq!(rest.server.as_deref(), Some("http://pets.test"));
    assert_eq!(rest.path, "/pets", "copied while typing");

    // still editing: not written to the database yet
    tokio::time::sleep(Duration::from_millis(150)).await;
    let stored = h.store.list_projects().await.unwrap();
    let saved = stored[0].requests[0].api.as_rest().unwrap();
    assert_eq!(saved.path, "", "{saved:?}");

    // leaving the editor saves
    h.app.handle_key(key(KeyCode::Esc));
    let want = h.app.projects.clone();
    tokio::time::timeout(Duration::from_secs(5), async {
        while h.store.list_projects().await.unwrap() != want {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("saved when focus left the editor");

    // the list previews what was stored
    assert_eq!(h.app.view().request.url, "http://pets.test/pets");
}

#[tokio::test]
async fn sending_saves_the_bound_request() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    create_project(&mut h.app, "Pets");
    create_named(&mut h.app, 'r');
    h.app.handle_key(key(KeyCode::Enter));
    type_text(&mut h.app, "http://pets.test/a");
    h.app.handle_key(ctrl('s')); // send while still in the editor

    let want = h.app.projects.clone();
    tokio::time::timeout(Duration::from_secs(5), async {
        while h.store.list_projects().await.unwrap() != want {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("saved on send");
    let rest = want[0].requests[0].api.as_rest().unwrap();
    assert_eq!(rest.path, "/a");
}

#[tokio::test]
async fn history_groups_by_host_most_recent_first_and_collapses() {
    let mut h = harness().await;
    for url in [
        "http://a.dev:80/one",
        "http://b.dev/two?x=1",
        "http://a.dev:80/three",
    ] {
        let req = Request::Http(HttpRequest {
            url: url.into(),
            ..Default::default()
        });
        h.store.record(&req, &response_outcome()).await.unwrap();
    }
    h.app.refresh_history();
    pump(&mut h, |a| a.history.len() == 3).await;
    h.app.set_tab(Tab::History);

    let drawn = text(&render(&h.app, 120, 30));
    let at = |needle: &str| {
        drawn
            .find(needle)
            .unwrap_or_else(|| panic!("{needle}: {drawn}"))
    };
    assert!(
        at("a.dev:80") < at("/three") && at("/three") < at("/one"),
        "{drawn}"
    );
    assert!(
        at("/one") < at("b.dev") && at("b.dev") < at("/two?x=1"),
        "{drawn}"
    );
    assert!(
        !drawn.contains("http://a.dev"),
        "rows show the URI: {drawn}"
    );

    // Enter on the host line closes its group
    h.app.handle_key(key(KeyCode::Up));
    h.app.handle_key(key(KeyCode::Enter));
    let drawn = text(&render(&h.app, 120, 30));
    assert!(
        !drawn.contains("/one") && drawn.contains("/two?x=1"),
        "{drawn}"
    );
}

#[tokio::test]
async fn key_2_focuses_the_center_tabs_and_brackets_switch_them() {
    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    h.app.handle_key(key(KeyCode::Char('2')));
    assert_eq!(h.app.focus, Focus::Center);
    assert_eq!(h.app.center_tab, CenterTab::Request);
    h.app.handle_key(key(KeyCode::Char(']')));
    assert_eq!(h.app.center_tab, CenterTab::Metadata);
    assert_eq!(h.app.focus, Focus::Center);
    h.app.handle_key(key(KeyCode::Char('[')));
    assert_eq!(h.app.center_tab, CenterTab::Request);
}

#[tokio::test]
async fn the_opened_project_request_is_marked_and_its_json_opens_as_fields() {
    use hozd::model::{ApiRequest, BodyContent, RestBody};

    let mut h = harness().await;
    h.app.set_tab(Tab::Projects);
    create_project(&mut h.app, "Pets");
    create_named(&mut h.app, 'r');
    let ApiRequest::Rest(rest) = &mut h.app.projects[0].requests[0].api else {
        unreachable!()
    };
    rest.body = Some(RestBody {
        content: BodyContent::Raw {
            text: "{\"name\": \"rex\"}".into(),
            language: Some("json".into()),
        },
        ..Default::default()
    });
    h.app.projects[0].requests[0].description = Some("adds a pet".into());

    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!(h.app.body_kind, hozd::client::BodyKind::Json);
    assert!(h.app.active_request_id().is_some());
    let out = text(&render(&h.app, 120, 30));
    assert!(out.contains('\u{25cf}'), "{out}");
    assert_eq!(h.app.metadata_count(), 1);
    assert!(out.contains("Metadata (1)"), "{out}");
}

#[tokio::test]
async fn history_groups_by_day_first_and_a_day_collapses() {
    let mut h = harness().await;
    let req = Request::Http(HttpRequest {
        url: "http://a.dev/one".into(),
        ..Default::default()
    });
    h.store.record(&req, &response_outcome()).await.unwrap();
    h.app.refresh_history();
    pump(&mut h, |a| a.history.len() == 1).await;
    h.app.set_tab(Tab::History);

    let day = h.app.history[0].day.clone();
    assert_eq!(day.len(), 10, "{day}");
    assert_eq!(day.matches('-').count(), 2, "{day}");
    let drawn = text(&render(&h.app, 120, 30));
    assert!(
        drawn.find(&day).unwrap() < drawn.find("a.dev").unwrap()
            && drawn.find("a.dev").unwrap() < drawn.find("/one").unwrap(),
        "{drawn}"
    );

    // Enter on the day line closes everything under it
    h.app.handle_key(key(KeyCode::Up));
    h.app.handle_key(key(KeyCode::Up));
    h.app.handle_key(key(KeyCode::Enter));
    let drawn = text(&render(&h.app, 120, 30));
    assert!(drawn.contains(&day) && !drawn.contains("a.dev"), "{drawn}");
}

// ---- Kafka ---------------------------------------------------------------

async fn kafka_harness(fake: hozd::client::FakeKafka) -> (Harness, Arc<hozd::client::FakeKafka>) {
    let mut h = harness().await;
    let fake = Arc::new(fake);
    h.app = h.app.with_kafka(fake.clone(), Default::default());
    for _ in 0..4 {
        h.app.handle_key(ctrl('g'));
    }
    assert_eq!(h.app.kind, hozd::client::Kind::Kafka);
    (h, fake)
}

fn kafka_request() -> hozd::client::KafkaRequest {
    hozd::client::KafkaRequest {
        brokers: "localhost:9092".into(),
        topic: "users".into(),
        key: Some("user-1".into()),
        headers: vec![Header::new("source", "hozd")],
        value: Some("hello".into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn ctrl_g_reaches_kafka_with_default_brokers_and_wraps_to_rest() {
    let (mut h, _) = kafka_harness(hozd::client::FakeKafka::new()).await;
    assert_eq!(h.app.url_text(), "localhost:9092");
    let out = text(&render(&h.app, 160, 40));
    for expected in [
        "Brokers",
        "Topic",
        "Partition",
        "auto",
        "Format: Text",
        "Value",
        "Key",
    ] {
        assert!(out.contains(expected), "{expected} missing from\n{out}");
    }
    h.app.handle_key(ctrl('g'));
    assert_eq!(h.app.kind, hozd::client::Kind::Http);
}

#[tokio::test]
async fn brokers_are_prefilled_from_the_config() {
    let mut h = harness().await;
    let config = hozd::config::KafkaConfig {
        brokers: Some("kafka.test:9092".into()),
        ..Default::default()
    };
    h.app = h
        .app
        .with_kafka(Arc::new(hozd::client::FakeKafka::new()), config);
    h.app.set_kind(hozd::client::Kind::Kafka);
    assert_eq!(h.app.url_text(), "kafka.test:9092");
}

#[tokio::test]
async fn ctrl_s_produces_and_shows_the_delivery_and_again_adds_a_row() {
    let (mut h, fake) = kafka_harness(hozd::client::FakeKafka::new()).await;
    h.app.load_request(&Request::Kafka(kafka_request()));
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |app| !app.sending).await;
    let out = text(&render(&h.app, 160, 40));
    assert!(out.contains("DELIVERED"), "{out}");
    assert!(out.contains("users[0] @ 0"), "{out}");

    h.app.handle_key(ctrl('s'));
    pump(&mut h, |app| !app.sending).await;
    let Some(Outcome::Kafka(outcome)) = &h.app.live else {
        panic!("expected a Kafka outcome");
    };
    let offsets: Vec<i64> = outcome.deliveries.iter().map(|d| d.offset).collect();
    assert_eq!(offsets, [0, 1]);
    let (sent, record) = fake.produced()[0].clone();
    assert_eq!(sent, kafka_request());
    assert_eq!(record.key.as_deref(), Some(b"user-1".as_slice()));
    assert_eq!(record.value.as_deref(), Some(b"hello".as_slice()));
}

#[tokio::test]
async fn a_kafka_send_is_recorded_as_written_and_replays() {
    let (mut h, _) = kafka_harness(hozd::client::FakeKafka::new()).await;
    let mut request = kafka_request();
    request.format = hozd::client::ValueFormat::Json;
    request.value = Some("{ \"a\": 1 }".into());
    request.partition = Some(2);
    h.app.load_request(&Request::Kafka(request.clone()));
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |app| !app.history.is_empty()).await;
    let entry = h.store.get(h.app.history[0].id).await.unwrap().unwrap();
    assert_eq!(entry.request, Request::Kafka(request.clone()));
    let Outcome::Kafka(outcome) = entry.outcome else {
        panic!("expected a Kafka outcome");
    };
    assert_eq!(outcome.deliveries.len(), 1);
    assert_eq!(outcome.deliveries[0].partition, 2);

    h.app.new_request();
    h.app.load_request(&entry.request);
    assert_eq!(h.app.editor_kafka_request(), request);
}

#[tokio::test]
async fn a_kafka_failure_is_shown() {
    let (mut h, _) = kafka_harness(hozd::client::FakeKafka::new().failing("broker on fire")).await;
    h.app.load_request(&Request::Kafka(kafka_request()));
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |app| !app.sending).await;
    let out = text(&render(&h.app, 160, 40));
    assert!(
        out.contains("failed") && out.contains("broker on fire"),
        "{out}"
    );
}

#[tokio::test]
async fn an_invalid_json_value_is_not_produced() {
    let (mut h, fake) = kafka_harness(hozd::client::FakeKafka::new()).await;
    let mut request = kafka_request();
    request.format = hozd::client::ValueFormat::Json;
    request.value = Some("{".into());
    h.app.load_request(&Request::Kafka(request));
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |app| !app.sending).await;
    let Some(Outcome::Kafka(outcome)) = &h.app.live else {
        panic!("expected a Kafka outcome");
    };
    assert!(outcome.error.as_deref().unwrap().contains("not valid JSON"));
    assert!(fake.produced().is_empty());
}

#[tokio::test]
async fn sending_without_a_topic_asks_for_one() {
    let (mut h, fake) = kafka_harness(hozd::client::FakeKafka::new()).await;
    h.app.handle_key(ctrl('s'));
    assert!(h.app.status.as_deref().unwrap().contains("enter a topic"));
    assert_eq!(h.app.focus, Focus::Method);
    assert!(fake.produced().is_empty());
}

#[tokio::test]
async fn ctrl_x_cancels_a_produce() {
    let (mut h, _) = kafka_harness(hozd::client::FakeKafka::new().hanging()).await;
    h.app.load_request(&Request::Kafka(kafka_request()));
    h.app.handle_key(ctrl('s'));
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.app.handle_key(ctrl('x'));
    pump(&mut h, |app| !app.sending).await;
    let Some(Outcome::Kafka(outcome)) = &h.app.live else {
        panic!("expected a Kafka outcome");
    };
    assert!(outcome.error.as_deref().unwrap().contains("cancelled"));
}

#[tokio::test]
async fn ctrl_l_discovers_and_ctrl_p_picks_a_topic() {
    let fake = hozd::client::FakeKafka::new()
        .with_topic("__consumer_offsets", 50)
        .with_topic("orders", 1)
        .with_topic("users", 3);
    let (mut h, _) = kafka_harness(fake).await;
    h.app.handle_key(ctrl('p'));
    assert!(h.app.status.as_deref().unwrap().contains("Ctrl+L"));

    h.app.handle_key(ctrl('l'));
    pump(&mut h, |app| !app.schema_loading).await;
    h.app.handle_key(ctrl('p'));
    let names: Vec<String> = h.app.picker_matches().into_iter().map(|m| m.name).collect();
    assert_eq!(names, ["orders", "users"]);
    assert!(text(&render(&h.app, 160, 40)).contains("[3 partitions]"));
    type_text(&mut h.app, "use");
    h.app.handle_key(key(KeyCode::Enter));
    assert_eq!(h.app.topic_text(), "users");
    assert_eq!(h.app.partition_count(), Some(3));
}

#[tokio::test]
async fn the_partition_box_steps_through_discovered_partitions() {
    let (mut h, _) = kafka_harness(hozd::client::FakeKafka::new().with_topic("users", 2)).await;
    h.app.load_request(&Request::Kafka(kafka_request()));
    h.app.handle_key(ctrl('l'));
    pump(&mut h, |app| !app.schema_loading).await;
    h.app.focus = Focus::Partition;
    let mut seen = Vec::new();
    for _ in 0..3 {
        h.app.handle_key(key(KeyCode::Char(']')));
        seen.push(h.app.kafka.partition);
    }
    assert_eq!(seen, [Some(0), Some(1), None]);
    h.app.handle_key(key(KeyCode::Char('1')));
    assert_eq!(h.app.kafka.partition, Some(1));
    h.app.handle_key(key(KeyCode::Backspace));
    assert_eq!(h.app.kafka.partition, None);
}

#[tokio::test]
async fn ctrl_o_cycles_the_value_format() {
    let (mut h, _) = kafka_harness(hozd::client::FakeKafka::new()).await;
    for label in ["JSON", "Avro (file)", "Avro (registry)", "Text"] {
        h.app.handle_key(ctrl('o'));
        assert_eq!(h.app.editor_kafka_request().format.label(), label);
    }
}

#[tokio::test]
async fn ctrl_y_toggles_human_readable_for_the_record() {
    let (mut h, _) = kafka_harness(hozd::client::FakeKafka::new()).await;
    assert!(!h.app.editor_kafka_request().human_readable);
    h.app.handle_key(ctrl('y'));
    assert!(h.app.editor_kafka_request().human_readable);
    let mut request = kafka_request();
    request.human_readable = false;
    h.app.load_request(&Request::Kafka(request));
    assert!(!h.app.editor_kafka_request().human_readable);
    h.app.handle_key(ctrl('y'));
    h.app.handle_key(ctrl('y'));
    assert!(!h.app.editor_kafka_request().human_readable);
}

#[tokio::test]
async fn loading_an_avsc_fills_an_empty_value_with_a_skeleton() {
    let (mut h, fake) = kafka_harness(hozd::client::FakeKafka::new().with_topic("users", 1)).await;
    let schema = h._tmp.path().join("user.avsc");
    std::fs::write(
        &schema,
        r#"{"type":"record","name":"User","fields":[{"name":"id","type":"string"}]}"#,
    )
    .unwrap();
    let mut request = kafka_request();
    request.value = None;
    request.format = hozd::client::ValueFormat::AvroFile(schema);
    h.app.load_request(&Request::Kafka(request));
    h.app.handle_key(ctrl('l'));
    pump(&mut h, |app| {
        !app.schema_loading && !app.body_text().is_empty()
    })
    .await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&h.app.body_text()).unwrap(),
        serde_json::json!({"id": ""})
    );
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |app| !app.sending).await;
    assert_eq!(fake.produced()[0].1.value.as_deref(), Some([0].as_slice()));
}

#[tokio::test]
async fn discovery_finds_the_topics_schema_in_the_registry() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/subjects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(["users-value"]))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/subjects/users-value/versions/latest"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": 7,
            "schema": r#"{"type":"record","name":"User","fields":[{"name":"id","type":"string"}]}"#,
        })))
        .mount(&server)
        .await;

    let mut h = harness().await;
    let config = hozd::config::KafkaConfig {
        registry: Some(server.uri()),
        ..Default::default()
    };
    h.app = h.app.with_kafka(
        Arc::new(hozd::client::FakeKafka::new().with_topic("users", 1)),
        config,
    );
    for _ in 0..4 {
        h.app.handle_key(ctrl('g'));
    }
    let mut request = kafka_request();
    request.value = None;
    h.app.load_request(&Request::Kafka(request));
    assert_eq!(h.app.editor_kafka_request().format.label(), "Text");

    h.app.handle_key(ctrl('l'));
    pump(&mut h, |app| !app.body_text().is_empty()).await;
    assert_eq!(
        h.app.editor_kafka_request().format.label(),
        "Avro (registry)"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&h.app.body_text()).unwrap(),
        serde_json::json!({"id": ""})
    );
}

#[tokio::test]
async fn variables_are_replaced_in_key_value_and_headers() {
    let (mut h, fake) = kafka_harness(hozd::client::FakeKafka::new()).await;
    h.app.vars.set("who", "ana".to_owned());
    let mut request = kafka_request();
    request.key = Some("$who".into());
    request.value = Some("hi $who".into());
    request.headers = vec![Header::new("by", "$who")];
    h.app.load_request(&Request::Kafka(request));
    h.app.handle_key(ctrl('s'));
    pump(&mut h, |app| !app.sending).await;
    let (_, record) = fake.produced()[0].clone();
    assert_eq!(record.key.as_deref(), Some(b"ana".as_slice()));
    assert_eq!(record.value.as_deref(), Some(b"hi ana".as_slice()));
    assert_eq!(record.headers, [Header::new("by", "ana")]);
}

#[tokio::test]
async fn typing_digits_and_question_marks_into_the_topic_edits_it() {
    let (mut h, _) = kafka_harness(hozd::client::FakeKafka::new()).await;
    h.app.focus = Focus::Method;
    type_text(&mut h.app, "events2");
    assert_eq!(h.app.topic_text(), "events2");
    assert_eq!(h.app.focus, Focus::Method);
}

#[tokio::test]
async fn ctrl_s_in_the_reading_panel_saves_the_response() {
    let mut h = harness().await;
    h.app.update(Msg::Sent(Outcome::Response(ok_response())));
    h.app.focus = Focus::Response;
    h.app.handle_key(key(KeyCode::Enter));
    assert!(h.app.modal.is_some(), "the reading panel opens");
    h.app.handle_key(ctrl('s'));
    assert!(h.app.export.is_some(), "the export prompt opens");
    assert!(text(&render(&h.app, 120, 30)).contains("Save response"));

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.txt");
    h.app.handle_key(ctrl('a'));
    type_text(&mut h.app, target.to_str().unwrap());
    h.app.handle_key(key(KeyCode::Enter));
    assert!(target.exists(), "{:?}", h.app.notice);
    assert!(h.app.export.is_none());
    assert!(h.app.modal.is_some(), "the reading panel stays open");
}

#[tokio::test]
async fn a_click_on_the_response_headers_focuses_the_response_for_ctrl_s() {
    let mut h = harness().await;
    h.app.update(Msg::Sent(Outcome::Response(ok_response())));
    h.app.focus = Focus::Url;
    let a = ui::areas(SCREEN);
    // the Headers box sits between the status box and the body
    click(&mut h.app, a.response.x + 2, a.response.bottom() + 1);
    assert_eq!(h.app.focus, Focus::Response);
    h.app.handle_key(ctrl('s'));
    assert!(h.app.export.is_some(), "{:?}", h.app.notice);
    assert!(h.app.modal.is_none(), "the log does not open");
}
