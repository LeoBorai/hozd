//! Saving a response to a file: the default name, the extension its content type suggests
//! and the path the user typed.

use std::path::PathBuf;

use jiff::ZonedDateTime;

use crate::client::expand_home;

/// The file extension that fits a `Content-Type` value; without one (or an unknown one)
/// the body is looked at.
pub fn extension(content_type: Option<&str>, body: &str) -> &'static str {
    let essence = content_type
        .and_then(|c| c.split(';').next())
        .map(|c| c.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let known = match essence.as_str() {
        "application/json" | "text/json" => "json",
        "application/xml" | "text/xml" => "xml",
        "text/html" | "application/xhtml+xml" => "html",
        "text/plain" => "txt",
        "text/csv" => "csv",
        "text/css" => "css",
        "text/javascript" | "application/javascript" => "js",
        "application/yaml" | "application/x-yaml" | "text/yaml" => "yaml",
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "application/gzip" => "gz",
        "application/octet-stream" => "bin",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        t if t.ends_with("+json") => "json",
        t if t.ends_with("+xml") => "xml",
        _ => "",
    };
    if !known.is_empty() {
        return known;
    }
    let text = body.trim_start();
    if serde_json::from_str::<serde_json::Value>(body).is_ok() {
        "json"
    } else if text.starts_with("<!") || text.to_ascii_lowercase().starts_with("<html") {
        "html"
    } else if text.starts_with('<') {
        "xml"
    } else {
        "txt"
    }
}

/// The last path segment of `url`, or its host when the path is empty, as a safe file name
/// part.
fn last_segment(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let last = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or_else(|| {
        authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host)
    });
    let safe: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() {
        "response".to_owned()
    } else {
        safe
    }
}

/// `YYYY-MM-DD_HH-MM-SS-NNNN - <LAST>.<EXT>`, `NNNN` being the tenths of a millisecond.
pub fn default_name(now: &ZonedDateTime, url: &str, ext: &str) -> String {
    format!(
        "{}-{:04} - {}.{ext}",
        now.strftime("%Y-%m-%d_%H-%M-%S"),
        now.subsec_nanosecond() / 100_000,
        last_segment(url),
    )
}

/// The path a typed input names: a leading `@` is the file helper's mark, `~` the home
/// directory. A directory gets the default name inside it.
pub fn resolve(typed: &str, default: &str) -> PathBuf {
    let typed = typed.strip_prefix('@').unwrap_or(typed);
    let path = expand_home(typed);
    if typed.is_empty() {
        PathBuf::from(default)
    } else if path.is_dir() {
        path.join(default)
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types_suggest_extensions() {
        assert_eq!(
            extension(Some("application/json; charset=utf-8"), ""),
            "json"
        );
        assert_eq!(extension(Some("application/problem+json"), ""), "json");
        assert_eq!(extension(Some("image/png"), ""), "png");
        assert_eq!(extension(None, "{\"a\":1}"), "json");
        assert_eq!(extension(None, "<?xml version=\"1.0\"?><a/>"), "xml");
        assert_eq!(extension(None, "<!doctype html><p>"), "html");
        assert_eq!(extension(None, "hello"), "txt");
    }

    #[test]
    fn the_name_has_the_date_and_the_last_path_segment() {
        let now: ZonedDateTime = "2026-03-04T05:06:07.1234[UTC]".parse().unwrap();
        assert_eq!(
            default_name(&now, "http://api.dev/users/42?x=1", "json"),
            "2026-03-04_05-06-07-1234 - 42.json"
        );
        assert!(default_name(&now, "http://api.dev:8080", "txt").contains("api.dev_8080.txt"));
    }

    #[test]
    fn typed_paths_understand_at_and_home() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(resolve("~/out.json", "d.json"), home.join("out.json"));
        assert_eq!(resolve("@a/b.json", "d.json"), PathBuf::from("a/b.json"));
        assert_eq!(resolve("", "d.json"), PathBuf::from("d.json"));
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_str().unwrap();
        assert_eq!(resolve(d, "d.json"), dir.path().join("d.json"));
    }
}
