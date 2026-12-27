//! The request preview under the request box in the formats it can be shown and copied
//! in: the raw HTTP request, a cURL command and a HAR (HTTP Archive) document.

use jiff::ZonedDateTime;
use serde_json::{Value, json};

use crate::client::{BodyKind, Kind};
use crate::tui::app::RequestView;

/// What the request preview shows; `Ctrl+F` cycles through them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewFormat {
    /// The request as it goes over the wire.
    #[default]
    Http,
    /// A `curl` command line that sends the request.
    Curl,
    /// A HAR 1.2 document with the request as its only entry.
    Har,
}

impl PreviewFormat {
    pub const ALL: [PreviewFormat; 3] = [Self::Http, Self::Curl, Self::Har];

    /// The next format, wrapping around.
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|f| *f == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Http => "HTTP",
            Self::Curl => "cURL",
            Self::Har => "HAR",
        }
    }
}

/// Where a header of the [`Wire`] request comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Typed by the user.
    User,
    /// Implied by the body or the request kind, such as `Content-Type`.
    Default,
    /// Added by the connection itself (`Host`, `Content-Length`, the WebSocket upgrade):
    /// curl adds these on its own.
    Transport,
}

/// The request as it goes over the wire, whatever kind it is carried by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wire {
    pub kind: Kind,
    pub body_kind: BodyKind,
    pub method: String,
    /// The address as typed, scheme included when there is one.
    pub url: String,
    /// The request target: path and query.
    pub target: String,
    pub version: &'static str,
    pub headers: Vec<(String, String, Origin)>,
    pub body: String,
}

/// The request `request` sends; `None` for Kafka, which is not HTTP.
pub fn wire(request: &RequestView) -> Option<Wire> {
    let (host, mut target) = split_url(&request.url);
    let mut version = "HTTP/1.1";
    let mut method = request.method.as_str().to_owned();
    let mut defaults: Vec<(&str, String, Origin)> = Vec::new();
    let mut body = request.body.clone();
    let user_agent = format!(
        "hozd/{} ({} {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    match request.kind {
        Kind::Kafka => return None,
        Kind::Http => {
            if !body.is_empty() {
                defaults.push((
                    "Content-Type",
                    request.body_kind.content_type().to_owned(),
                    Origin::Default,
                ));
            }
        }
        Kind::Graphql => {
            method = "POST".to_owned();
            let mut payload = serde_json::Map::new();
            payload.insert("query".into(), request.body.clone().into());
            if let Ok(v @ Value::Object(_)) = serde_json::from_str(request.variables.trim()) {
                payload.insert("variables".into(), v);
            }
            body = Value::Object(payload).to_string();
            defaults.push((
                "Content-Type",
                "application/json".to_owned(),
                Origin::Default,
            ));
        }
        Kind::Ws => {
            method = "GET".to_owned();
            body.clear();
            defaults.extend([
                ("Upgrade", "websocket".to_owned(), Origin::Transport),
                ("Connection", "Upgrade".to_owned(), Origin::Transport),
                ("Sec-WebSocket-Version", "13".to_owned(), Origin::Transport),
                (
                    "Sec-WebSocket-Key",
                    "<generated>".to_owned(),
                    Origin::Transport,
                ),
            ]);
        }
        Kind::Grpc => {
            method = "POST".to_owned();
            target = format!("/{}", request.grpc.method.trim_start_matches('/'));
            version = "HTTP/2";
            defaults.extend([
                (
                    "Content-Type",
                    "application/grpc".to_owned(),
                    Origin::Default,
                ),
                ("TE", "trailers".to_owned(), Origin::Default),
            ]);
        }
    }
    let has = |name: &str| {
        request
            .headers
            .iter()
            .any(|h| h.name.eq_ignore_ascii_case(name))
    };
    let mut headers = Vec::new();
    // gRPC addresses are `host:port` without a scheme; the host is the authority either way
    if !has("Host") {
        headers.push(("Host".to_owned(), host, Origin::Transport));
    }
    for h in &request.headers {
        headers.push((h.name.clone(), h.value.clone(), Origin::User));
    }
    if !has("User-Agent") {
        headers.push(("User-Agent".to_owned(), user_agent, Origin::Transport));
    }
    for (name, value, origin) in defaults {
        if !has(name) {
            headers.push((name.to_owned(), value, origin));
        }
    }
    if !body.is_empty() {
        headers.push((
            "Content-Length".to_owned(),
            body.len().to_string(),
            Origin::Transport,
        ));
    }
    if request.kind != Kind::Ws && !has("Connection") {
        headers.push((
            "Connection".to_owned(),
            "close".to_owned(),
            Origin::Transport,
        ));
    }
    Some(Wire {
        kind: request.kind,
        body_kind: request.body_kind,
        method,
        url: request.url.clone(),
        target,
        version,
        headers,
        body,
    })
}

/// The preview of `request` in `format` as plain text, as it is copied; `Err` says why
/// there is none.
pub fn render(request: &RequestView, format: PreviewFormat, now: &ZonedDateTime) -> Result<String, String> {
    let wire = wire(request).ok_or("Kafka records are not sent over HTTP")?;
    match format {
        PreviewFormat::Http => Ok(http(&wire)),
        PreviewFormat::Curl => curl(&wire),
        PreviewFormat::Har => har(&wire, now),
    }
}

/// Request line, headers, blank line, body.
pub fn http(wire: &Wire) -> String {
    let mut out = format!("{} {} {}\r\n", wire.method, wire.target, wire.version);
    for (name, value, _) in &wire.headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    if !wire.body.is_empty() {
        out.push_str("\r\n");
        out.push_str(&wire.body);
    }
    out
}

/// A `curl` command for the request, one option per line.
pub fn curl(wire: &Wire) -> Result<String, String> {
    if wire.kind == Kind::Grpc {
        return Err("gRPC bodies are protobuf: curl cannot send this request".into());
    }
    let mut args = vec!["curl".to_owned()];
    if wire.method != "GET" || (wire.kind == Kind::Http && !wire.body.is_empty()) {
        args.push(format!("-X {}", wire.method));
    }
    args.push(quote(&absolute_url(wire)));
    let multipart = wire.kind == Kind::Http && wire.body_kind == BodyKind::Multipart;
    for (name, value, origin) in &wire.headers {
        let skip = match origin {
            Origin::User => false,
            Origin::Transport => true,
            // curl writes the multipart boundary into its own Content-Type
            Origin::Default => multipart && name.eq_ignore_ascii_case("Content-Type"),
        };
        if !skip {
            args.push(format!("-H {}", quote(&format!("{name}: {value}"))));
        }
    }
    if !wire.body.is_empty() {
        match (wire.kind, wire.body_kind) {
            (Kind::Http, BodyKind::Form) => {
                for line in wire.body.lines().filter(|l| !l.is_empty()) {
                    args.push(format!("--data-urlencode {}", quote(line)));
                }
            }
            (Kind::Http, BodyKind::Multipart) => {
                for line in wire.body.lines().filter(|l| !l.is_empty()) {
                    let (name, value) = line.split_once(": ").unwrap_or((line, ""));
                    args.push(format!("-F {}", quote(&format!("{name}={value}"))));
                }
            }
            (Kind::Http, BodyKind::File) => {
                args.push(format!("--data-binary {}", quote(&wire.body)));
            }
            _ => args.push(format!("--data-raw {}", quote(&wire.body))),
        }
    }
    Ok(args.join(" \\\n  "))
}

/// A HAR 1.2 document whose only entry is the request; the response is left empty, as
/// it has not been received.
pub fn har(wire: &Wire, now: &ZonedDateTime) -> Result<String, String> {
    if wire.kind == Kind::Grpc {
        return Err("gRPC bodies are protobuf: HAR cannot hold this request".into());
    }
    let url = absolute_url(wire);
    let pairs = |list: Vec<(String, String)>| -> Vec<Value> {
        list.into_iter()
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect()
    };
    let headers = pairs(
        wire.headers
            .iter()
            .map(|(n, v, _)| (n.clone(), v.clone()))
            .collect(),
    );
    let query = url
        .split('#')
        .next()
        .and_then(|u| u.split_once('?'))
        .map(|(_, q)| {
            q.split('&')
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let (k, v) = p.split_once('=').unwrap_or((p, ""));
                    (k.to_owned(), v.to_owned())
                })
                .collect()
        })
        .unwrap_or_default();
    let mut request = json!({
        "method": wire.method,
        "url": url,
        "httpVersion": wire.version,
        "cookies": [],
        "headers": headers,
        "queryString": pairs(query),
        "headersSize": -1,
        "bodySize": wire.body.len(),
    });
    if !wire.body.is_empty() {
        let mime = wire
            .headers
            .iter()
            .find(|(n, _, _)| n.eq_ignore_ascii_case("Content-Type"))
            .map_or("", |(_, v, _)| v.as_str());
        let params = match (wire.kind, wire.body_kind) {
            (Kind::Http, BodyKind::Form) => Some('='),
            (Kind::Http, BodyKind::Multipart) => Some(':'),
            _ => None,
        };
        request["postData"] = match params {
            Some(sep) => {
                let params: Vec<Value> = wire
                    .body
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(|l| {
                        let (name, value) = l.split_once(sep).unwrap_or((l, ""));
                        let value = value.trim_start_matches(' ');
                        match value.strip_prefix('@') {
                            Some(file) if sep == ':' => {
                                json!({ "name": name, "fileName": file })
                            }
                            _ => json!({ "name": name, "value": value }),
                        }
                    })
                    .collect();
                json!({ "mimeType": mime, "params": params })
            }
            None => json!({ "mimeType": mime, "text": wire.body }),
        };
    }
    let doc = json!({
        "log": {
            "version": "1.2",
            "creator": { "name": "hozd", "version": env!("CARGO_PKG_VERSION") },
            "entries": [{
                "startedDateTime": now.timestamp().to_string(),
                "time": 0,
                "request": request,
                "response": {
                    "status": 0,
                    "statusText": "",
                    "httpVersion": "",
                    "cookies": [],
                    "headers": [],
                    "content": { "size": 0, "mimeType": "" },
                    "redirectURL": "",
                    "headersSize": -1,
                    "bodySize": -1,
                },
                "cache": {},
                "timings": { "send": 0, "wait": 0, "receive": 0 },
            }],
        }
    });
    serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())
}

/// The URL with a scheme: `http://` (`ws://` for WebSocket) when none was typed.
fn absolute_url(wire: &Wire) -> String {
    if wire.url.contains("://") {
        wire.url.clone()
    } else if wire.kind == Kind::Ws {
        format!("ws://{}", wire.url)
    } else {
        format!("http://{}", wire.url)
    }
}

/// `text` as one POSIX shell word.
fn quote(text: &str) -> String {
    if !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@=+,%".contains(c))
    {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `(host, request target)` of `url`; the scheme and fragment are not sent.
fn split_url(url: &str) -> (String, String) {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.split('#').next().unwrap_or("");
    let at = rest.find(['/', '?']).unwrap_or(rest.len());
    let (host, target) = rest.split_at(at);
    let target = if target.starts_with('/') {
        target.to_owned()
    } else {
        format!("/{target}")
    };
    (host.to_owned(), target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{Header, Method};

    fn view(kind: Kind, body_kind: BodyKind, body: &str) -> RequestView {
        RequestView {
            kind,
            method: Method::Post,
            url: "https://api.dev/users?page=2".into(),
            headers: vec![Header::new("X-Token", "it's")],
            body: body.into(),
            body_kind,
            variables: String::new(),
            grpc: Default::default(),
            kafka: Default::default(),
        }
    }

    fn now() -> ZonedDateTime {
        "2026-03-04T05:06:07Z[UTC]".parse().unwrap()
    }

    #[test]
    fn formats_cycle() {
        assert_eq!(PreviewFormat::Http.next(), PreviewFormat::Curl);
        assert_eq!(PreviewFormat::Curl.next(), PreviewFormat::Har);
        assert_eq!(PreviewFormat::Har.next(), PreviewFormat::Http);
    }

    #[test]
    fn curl_keeps_user_and_body_headers_only() {
        let r = view(Kind::Http, BodyKind::JsonRaw, "{\"a\":1}");
        let out = render(&r, PreviewFormat::Curl, &now()).unwrap();
        assert_eq!(
            out,
            "curl \\\n  -X POST \\\n  'https://api.dev/users?page=2' \\\n  \
             -H 'X-Token: it'\\''s' \\\n  -H 'Content-Type: application/json' \\\n  \
             --data-raw '{\"a\":1}'"
        );
    }

    #[test]
    fn curl_sends_forms_and_multipart_as_fields() {
        let form = view(Kind::Http, BodyKind::Form, "a=1\nb=x y");
        let out = render(&form, PreviewFormat::Curl, &now()).unwrap();
        assert!(out.contains("--data-urlencode a=1"));
        assert!(out.contains("--data-urlencode 'b=x y'"));
        let multi = view(Kind::Http, BodyKind::Multipart, "f: @a.txt\nn: v");
        let out = render(&multi, PreviewFormat::Curl, &now()).unwrap();
        assert!(out.contains("-F f=@a.txt"));
        assert!(out.contains("-F n=v"));
        assert!(!out.contains("multipart/form-data"));
    }

    #[test]
    fn har_holds_the_request() {
        let r = view(Kind::Http, BodyKind::JsonRaw, "{\"a\":1}");
        let out = render(&r, PreviewFormat::Har, &now()).unwrap();
        let doc: Value = serde_json::from_str(&out).unwrap();
        let req = &doc["log"]["entries"][0]["request"];
        assert_eq!(doc["log"]["version"], "1.2");
        assert_eq!(req["method"], "POST");
        assert_eq!(req["url"], "https://api.dev/users?page=2");
        assert_eq!(req["queryString"][0], json!({"name": "page", "value": "2"}));
        assert_eq!(req["postData"]["mimeType"], "application/json");
        assert_eq!(req["postData"]["text"], "{\"a\":1}");
        assert_eq!(
            doc["log"]["entries"][0]["startedDateTime"],
            "2026-03-04T05:06:07Z"
        );
    }

    #[test]
    fn har_lists_form_params() {
        let r = view(Kind::Http, BodyKind::Multipart, "f: @a.txt\nn: v");
        let out = render(&r, PreviewFormat::Har, &now()).unwrap();
        let doc: Value = serde_json::from_str(&out).unwrap();
        let params = &doc["log"]["entries"][0]["request"]["postData"]["params"];
        assert_eq!(params[0], json!({"name": "f", "fileName": "a.txt"}));
        assert_eq!(params[1], json!({"name": "n", "value": "v"}));
    }

    #[test]
    fn graphql_posts_json_and_grpc_has_no_curl() {
        let mut r = view(Kind::Graphql, BodyKind::default(), "{ me { id } }");
        r.method = Method::Get;
        let out = render(&r, PreviewFormat::Curl, &now()).unwrap();
        assert!(out.contains("-X POST"));
        assert!(out.contains(r#"--data-raw '{"query":"{ me { id } }"}'"#));
        let g = view(Kind::Grpc, BodyKind::default(), "{}");
        assert!(render(&g, PreviewFormat::Curl, &now()).is_err());
        assert!(render(&g, PreviewFormat::Http, &now()).is_ok());
    }
}
