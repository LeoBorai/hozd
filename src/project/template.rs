use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::client::{
    GraphqlRequest, GrpcRequest, Header, HttpRequest, KafkaRequest, Method, Request, SchemaSource,
    ValueFormat, WsRequest,
};

#[derive(Debug, thiserror::Error)]
pub enum TemplateError {
    #[error("cannot read file: {0}")]
    Read(#[from] std::io::Error),
    #[error("{0}")]
    Parse(#[from] toml::de::Error),
    #[error("{0}")]
    Invalid(String),
}

/// A request template as stored in a project's TOML file: HTTP (the default), gRPC or
/// WebSocket.
///
/// `body` must come before any `[table]`, otherwise TOML makes it a key of that table.
///
/// ```text
/// name = "Create user"
/// method = "POST"
/// url = "https://api.example.com/users"
///
/// [headers]
/// Content-Type = "application/json"
///
/// body = '''
/// { "name": "ada" }
/// '''
/// ```
///
/// A gRPC template has `kind = "grpc"`, the server `address`, the `method` as
/// `package.Service/Method`, and exactly one schema source: `reflection = true`, or `schema`
/// with the path of a `.proto` file or descriptor set, relative to the template file.
///
/// ```text
/// name = "Get user"
/// kind = "grpc"
/// address = "http://localhost:50051"
/// method = "user.v1.UserService/GetUser"
/// reflection = true
/// insecure = false
/// body = '''
/// { "id": 7 }
/// '''
///
/// [metadata]
/// authorization = "Bearer token"
/// ```
///
/// A GraphQL template has `kind = "graphql"`, the endpoint `url`, the `query` document and
/// optionally `variables` as a JSON object. It is sent as a JSON `POST`.
///
/// ```text
/// name = "Get user"
/// kind = "graphql"
/// url = "https://api.example.com/graphql"
/// query = '''
/// query User($id: ID!) { user(id: $id) { name } }
/// '''
/// variables = '''
/// { "id": "7" }
/// '''
///
/// [headers]
/// Authorization = "Bearer token"
/// ```
///
/// A WebSocket template has `kind = "ws"` and a `ws://` or `wss://` `url`. The optional `body`
/// is sent as a text message once the socket opens.
///
/// ```text
/// name = "Echo"
/// kind = "ws"
/// url = "wss://echo.websocket.org"
/// body = "hello"
///
/// [headers]
/// Authorization = "Bearer token"
/// ```
///
/// A Kafka template has `kind = "kafka"`, the bootstrap `brokers` and the `topic`; `key`,
/// `partition`, `headers` and `body` (the value) are optional. Without an `[avro]` table the
/// value is sent as written. `[avro]` takes exactly one of `schema` (an `.avsc` file, relative
/// to the template file) and `registry` (a Schema Registry URL, with an optional `subject`);
/// `human_readable = true` makes the Avro writer serialize human readable (default `false`).
///
/// ```text
/// name = "User created"
/// kind = "kafka"
/// brokers = "localhost:9092"
/// topic = "users"
/// key = "user-1"
/// body = '''
/// { "id": 1, "name": "Ana" }
/// '''
///
/// [avro]
/// schema = "schemas/user.avsc"
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pub name: String,
    pub kind: TemplateKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateKind {
    Http(HttpTemplate),
    Grpc(GrpcTemplate),
    Ws(WsTemplate),
    Graphql(GraphqlTemplate),
    Kafka(KafkaTemplate),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KafkaTemplate {
    pub brokers: String,
    pub topic: String,
    pub partition: Option<i32>,
    pub key: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
    pub format: ValueFormat,
    pub insecure: bool,
    /// `human_readable` in `[avro]`.
    pub human_readable: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAvro {
    schema: Option<PathBuf>,
    registry: Option<String>,
    subject: Option<String>,
    #[serde(default)]
    human_readable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpTemplate {
    pub method: Method,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphqlTemplate {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub query: String,
    pub variables: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsTemplate {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrpcTemplate {
    pub address: String,
    /// `package.Service/Method`.
    pub method: String,
    pub schema: SchemaSource,
    pub insecure: bool,
    pub metadata: BTreeMap<String, String>,
    pub body: Option<String>,
}

/// Every key of either kind; `Template::parse` decides which ones apply.
#[derive(Debug, Deserialize)]
struct Raw {
    name: String,
    kind: Option<String>,
    method: Option<String>,
    url: Option<String>,
    address: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
    reflection: Option<bool>,
    schema: Option<PathBuf>,
    #[serde(default)]
    insecure: bool,
    body: Option<String>,
    query: Option<String>,
    variables: Option<String>,
    brokers: Option<String>,
    topic: Option<String>,
    key: Option<String>,
    partition: Option<i32>,
    avro: Option<RawAvro>,
}

impl Template {
    /// Parses a template; a gRPC `schema` path stays as written.
    pub fn parse(text: &str) -> Result<Self, TemplateError> {
        Self::parse_in(text, None)
    }

    /// Like [`parse`](Self::parse), resolving a relative gRPC `schema` path against `dir`.
    pub fn parse_in(text: &str, dir: Option<&Path>) -> Result<Self, TemplateError> {
        let raw: Raw = toml::from_str(text)?;
        let invalid = |message: String| TemplateError::Invalid(message);
        let missing = |key: &str| invalid(format!("missing field `{key}`"));

        let kind = match raw.kind.as_deref().unwrap_or("http") {
            "http" => TemplateKind::Http(HttpTemplate {
                method: raw
                    .method
                    .ok_or_else(|| missing("method"))?
                    .parse()
                    .map_err(invalid)?,
                url: raw.url.ok_or_else(|| missing("url"))?,
                headers: raw.headers,
                body: raw.body,
            }),
            "grpc" => {
                let method = raw.method.ok_or_else(|| missing("method"))?;
                if !method.contains('/') {
                    return Err(invalid(format!(
                        "`{method}` is not a gRPC method; write it as `package.Service/Method`"
                    )));
                }
                let schema = match (raw.reflection.unwrap_or(false), raw.schema) {
                    (true, None) => SchemaSource::Reflection,
                    (false, Some(path)) => SchemaSource::File(match dir {
                        Some(dir) if path.is_relative() => dir.join(path),
                        _ => path,
                    }),
                    (true, Some(_)) => {
                        return Err(invalid(
                            "set either `reflection = true` or `schema`, not both".into(),
                        ));
                    }
                    (false, None) => {
                        return Err(invalid(
                            "a gRPC template needs a schema source: `reflection = true` or \
                             `schema = \"path\"`"
                                .into(),
                        ));
                    }
                };
                TemplateKind::Grpc(GrpcTemplate {
                    address: raw.address.ok_or_else(|| missing("address"))?,
                    method,
                    schema,
                    insecure: raw.insecure,
                    metadata: raw.metadata,
                    body: raw.body,
                })
            }
            "ws" => {
                let url = raw.url.ok_or_else(|| missing("url"))?;
                if !(url.starts_with("ws://") || url.starts_with("wss://")) {
                    return Err(invalid(format!(
                        "`{url}` is not a WebSocket URL; it must start with `ws://` or `wss://`"
                    )));
                }
                TemplateKind::Ws(WsTemplate {
                    url,
                    headers: raw.headers,
                    body: raw.body,
                })
            }
            "graphql" => {
                let url = raw.url.ok_or_else(|| missing("url"))?;
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    return Err(invalid(format!(
                        "`{url}` is not a GraphQL endpoint; it must start with `http://` or `https://`"
                    )));
                }
                TemplateKind::Graphql(GraphqlTemplate {
                    url,
                    headers: raw.headers,
                    query: raw.query.ok_or_else(|| missing("query"))?,
                    variables: raw.variables,
                })
            }
            "kafka" => {
                let human_readable = raw.avro.as_ref().is_some_and(|a| a.human_readable);
                let format = match raw.avro {
                    None => ValueFormat::Text,
                    Some(RawAvro {
                        schema: Some(path),
                        registry: None,
                        subject: None,
                        ..
                    }) => ValueFormat::AvroFile(match dir {
                        Some(dir) if path.is_relative() => dir.join(path),
                        _ => path,
                    }),
                    Some(RawAvro {
                        schema: None,
                        registry: Some(url),
                        subject,
                        ..
                    }) => ValueFormat::AvroRegistry { url, subject },
                    Some(RawAvro {
                        schema: Some(_),
                        registry: Some(_),
                        ..
                    }) => {
                        return Err(invalid(
                            "`[avro]` takes either `schema` or `registry`, not both".into(),
                        ));
                    }
                    Some(RawAvro {
                        registry: None,
                        subject: Some(_),
                        ..
                    }) => {
                        return Err(invalid(
                            "`subject` in `[avro]` only applies with `registry`".into(),
                        ));
                    }
                    Some(_) => {
                        return Err(invalid(
                            "`[avro]` needs a schema source: `schema = \"path\"` or \
                             `registry = \"url\"`"
                                .into(),
                        ));
                    }
                };
                if let Some(partition) = raw.partition.filter(|p| *p < 0) {
                    return Err(invalid(format!(
                        "`partition = {partition}` is not valid; use 0 or more, or leave it out"
                    )));
                }
                TemplateKind::Kafka(KafkaTemplate {
                    brokers: raw.brokers.ok_or_else(|| missing("brokers"))?,
                    topic: raw.topic.ok_or_else(|| missing("topic"))?,
                    partition: raw.partition,
                    key: raw.key,
                    headers: raw.headers,
                    body: raw.body,
                    format,
                    insecure: raw.insecure,
                    human_readable,
                })
            }
            other => {
                return Err(invalid(format!(
                    "unknown template kind `{other}`; expected `http`, `grpc`, `ws`, `graphql` or `kafka`"
                )));
            }
        };
        Ok(Template {
            name: raw.name,
            kind,
        })
    }

    pub fn from_file(path: &Path) -> Result<Self, TemplateError> {
        Self::parse_in(&std::fs::read_to_string(path)?, path.parent())
    }

    pub fn to_request(&self) -> Request {
        match &self.kind {
            TemplateKind::Http(t) => Request::Http(HttpRequest {
                method: t.method,
                url: t.url.clone(),
                headers: pairs(&t.headers),
                body: t.body.clone().map(Into::into),
            }),
            TemplateKind::Grpc(t) => Request::Grpc(GrpcRequest {
                address: t.address.clone(),
                method: t.method.clone(),
                schema: t.schema.clone(),
                insecure: t.insecure,
                metadata: pairs(&t.metadata),
                body: t.body.clone(),
            }),
            TemplateKind::Graphql(t) => Request::Graphql(GraphqlRequest {
                url: t.url.clone(),
                headers: pairs(&t.headers),
                query: t.query.clone(),
                variables: t.variables.clone(),
            }),
            TemplateKind::Kafka(t) => Request::Kafka(KafkaRequest {
                brokers: t.brokers.clone(),
                topic: t.topic.clone(),
                partition: t.partition,
                key: t.key.clone(),
                headers: pairs(&t.headers),
                value: t.body.clone(),
                format: t.format.clone(),
                insecure: t.insecure,
                human_readable: t.human_readable,
            }),
            TemplateKind::Ws(t) => Request::Ws(WsRequest {
                url: t.url.clone(),
                headers: pairs(&t.headers),
                body: t.body.clone(),
            }),
        }
    }
}

fn pairs(map: &BTreeMap<String, String>) -> Vec<Header> {
    map.iter().map(|(k, v)| Header::new(k, v)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http(t: &Template) -> &HttpTemplate {
        match &t.kind {
            TemplateKind::Http(h) => h,
            other => panic!("expected an HTTP template, got {other:?}"),
        }
    }

    fn grpc(t: &Template) -> &GrpcTemplate {
        match &t.kind {
            TemplateKind::Grpc(g) => g,
            other => panic!("expected a gRPC template, got {other:?}"),
        }
    }

    #[test]
    fn websocket_template_parses_to_a_request() {
        let t = Template::parse(
            "name = \"Echo\"\nkind = \"ws\"\nurl = \"wss://x/y\"\nbody = \"hi\"\n[headers]\nA = \"1\"\n",
        )
        .unwrap();
        let Request::Ws(req) = t.to_request() else {
            panic!("expected a WebSocket request");
        };
        assert_eq!(req.url, "wss://x/y");
        assert_eq!(req.body.as_deref(), Some("hi"));
        assert_eq!(req.headers, vec![Header::new("A", "1")]);
    }

    #[test]
    fn graphql_template_parses_to_a_request() {
        let t = Template::parse(
            "name = \"U\"\nkind = \"graphql\"\nurl = \"http://x/g\"\nquery = \"{ a }\"\nvariables = \"{}\"\n[headers]\nA = \"1\"\n",
        )
        .unwrap();
        let Request::Graphql(req) = t.to_request() else {
            panic!("expected a GraphQL request");
        };
        assert_eq!(req.url, "http://x/g");
        assert_eq!(req.query, "{ a }");
        assert_eq!(req.variables.as_deref(), Some("{}"));
        assert_eq!(req.headers, vec![Header::new("A", "1")]);
    }

    #[test]
    fn graphql_template_needs_query_and_http_url() {
        let err =
            Template::parse("name = \"x\"\nkind = \"graphql\"\nurl = \"http://x\"\n").unwrap_err();
        assert!(err.to_string().contains("query"), "{err}");
        let err = Template::parse(
            "name = \"x\"\nkind = \"graphql\"\nurl = \"ws://x\"\nquery = \"{a}\"\n",
        )
        .unwrap_err();
        assert!(err.to_string().contains("http://"), "{err}");
    }

    #[test]
    fn websocket_template_needs_a_ws_url() {
        let err = Template::parse("name = \"x\"\nkind = \"ws\"\nurl = \"http://x\"\n").unwrap_err();
        assert!(err.to_string().contains("ws://"), "{err}");
    }

    #[test]
    fn full_template_with_multiline_json_body() {
        let t = Template::parse(
            r#"
name = "Create user"
method = "POST"
url = "https://api.example.com/users"
body = '''
{
  "name": "ada"
}
'''

[headers]
Content-Type = "application/json"
"#,
        )
        .unwrap();
        assert_eq!(http(&t).method, Method::Post);
        assert_eq!(
            http(&t).body.as_deref(),
            Some("{\n  \"name\": \"ada\"\n}\n")
        );
        let Request::Http(req) = t.to_request() else {
            panic!("expected an HTTP request");
        };
        assert_eq!(
            req.headers,
            vec![Header::new("Content-Type", "application/json")]
        );
    }

    #[test]
    fn minimal_template_is_http_with_no_headers_or_body() {
        let t = Template::parse("name = \"x\"\nmethod = \"GET\"\nurl = \"http://x\"").unwrap();
        assert!(http(&t).headers.is_empty());
        assert!(http(&t).body.is_none());
    }

    #[test]
    fn explicit_http_kind_is_the_same_as_none() {
        let t = Template::parse("name=\"x\"\nkind=\"http\"\nmethod=\"GET\"\nurl=\"u\"").unwrap();
        assert!(matches!(t.kind, TemplateKind::Http(_)));
    }

    #[test]
    fn unknown_method_and_missing_url_are_errors() {
        assert!(Template::parse("name=\"x\"\nmethod=\"TRACE\"\nurl=\"u\"").is_err());
        assert!(Template::parse("name=\"x\"\nmethod=\"GET\"").is_err());
    }

    const GRPC: &str = r#"
name = "Get user"
kind = "grpc"
address = "http://localhost:50051"
method = "user.v1.UserService/GetUser"
"#;

    #[test]
    fn grpc_template_with_reflection() {
        let t = Template::parse(&format!(
            "{GRPC}reflection = true\nbody = '''\n{{ \"id\": 7 }}\n'''\n\n[metadata]\nauthorization = \"Bearer t\"\n"
        ))
        .unwrap();
        let g = grpc(&t);
        assert_eq!(g.address, "http://localhost:50051");
        assert_eq!(g.method, "user.v1.UserService/GetUser");
        assert_eq!(g.schema, SchemaSource::Reflection);
        assert!(!g.insecure);
        assert_eq!(g.body.as_deref(), Some("{ \"id\": 7 }\n"));

        let Request::Grpc(req) = t.to_request() else {
            panic!("expected a gRPC request");
        };
        assert_eq!(req.metadata, vec![Header::new("authorization", "Bearer t")]);
        assert_eq!(req.schema, SchemaSource::Reflection);
    }

    #[test]
    fn schema_path_is_resolved_against_the_template_directory() {
        let text = format!("{GRPC}schema = \"../protos/user.proto\"\ninsecure = true\n");
        let t = Template::parse_in(&text, Some(Path::new("/p/api/users"))).unwrap();
        assert_eq!(
            grpc(&t).schema,
            SchemaSource::File(PathBuf::from("/p/api/users/../protos/user.proto"))
        );
        assert!(grpc(&t).insecure);

        let absolute = format!("{GRPC}schema = \"/abs/user.proto\"\n");
        let t = Template::parse_in(&absolute, Some(Path::new("/p"))).unwrap();
        assert_eq!(
            grpc(&t).schema,
            SchemaSource::File(PathBuf::from("/abs/user.proto"))
        );
    }

    #[test]
    fn schema_from_a_file_on_disk_is_relative_to_that_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("get.toml");
        std::fs::write(&path, format!("{GRPC}schema = \"user.proto\"\n")).unwrap();
        let t = Template::from_file(&path).unwrap();
        assert_eq!(
            grpc(&t).schema,
            SchemaSource::File(tmp.path().join("user.proto"))
        );
    }

    #[test]
    fn grpc_schema_source_must_be_exactly_one() {
        let neither = Template::parse(GRPC).unwrap_err().to_string();
        assert!(neither.contains("schema source"), "{neither}");

        let false_only = Template::parse(&format!("{GRPC}reflection = false\n"));
        assert!(false_only.is_err());

        let both = Template::parse(&format!("{GRPC}reflection = true\nschema = \"a.proto\"\n"))
            .unwrap_err()
            .to_string();
        assert!(both.contains("not both"), "{both}");
    }

    #[test]
    fn grpc_method_must_name_a_service() {
        let text = GRPC.replace("user.v1.UserService/GetUser", "GetUser");
        let err = Template::parse(&format!("{text}reflection = true\n"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("package.Service/Method"), "{err}");
    }

    const KAFKA: &str = "name = \"U\"\nkind = \"kafka\"\nbrokers = \"k:9092\"\ntopic = \"users\"\n";

    fn kafka(extra: &str) -> Result<KafkaRequest, String> {
        let t = Template::parse_in(&format!("{KAFKA}{extra}"), Some(Path::new("/p")))
            .map_err(|e| e.to_string())?;
        match t.to_request() {
            Request::Kafka(request) => Ok(request),
            other => panic!("expected a Kafka request, got {other:?}"),
        }
    }

    #[test]
    fn kafka_template_without_avro_is_text() {
        let req =
            kafka("key = \"u1\"\npartition = 2\nbody = \"hi\"\n[headers]\nsource = \"hozd\"\n")
                .unwrap();
        assert_eq!(req.brokers, "k:9092");
        assert_eq!(req.topic, "users");
        assert_eq!(req.key.as_deref(), Some("u1"));
        assert_eq!(req.partition, Some(2));
        assert_eq!(req.value.as_deref(), Some("hi"));
        assert_eq!(req.headers, vec![Header::new("source", "hozd")]);
        assert_eq!(req.format, ValueFormat::Text);
    }

    #[test]
    fn kafka_template_avro_sources() {
        assert_eq!(
            kafka("[avro]\nschema = \"s/u.avsc\"\n").unwrap().format,
            ValueFormat::AvroFile("/p/s/u.avsc".into())
        );
        assert_eq!(
            kafka("[avro]\nregistry = \"http://r\"\nsubject = \"x\"\n")
                .unwrap()
                .format,
            ValueFormat::AvroRegistry {
                url: "http://r".into(),
                subject: Some("x".into())
            }
        );
    }

    #[test]
    fn kafka_template_human_readable_is_off_unless_set() {
        assert!(!kafka("").unwrap().human_readable);
        assert!(!kafka("[avro]\nschema = \"a\"\n").unwrap().human_readable);
        let req = kafka("[avro]\nschema = \"a\"\nhuman_readable = true\n").unwrap();
        assert!(req.human_readable);
    }

    #[test]
    fn kafka_template_refuses_bad_combinations() {
        for (extra, message) in [
            ("[avro]\nschema = \"a\"\nregistry = \"b\"\n", "not both"),
            (
                "[avro]\nschema = \"a\"\nsubject = \"s\"\n",
                "only applies with",
            ),
            ("[avro]\nsubject = \"s\"\n", "only applies with"),
            ("[avro]\n", "schema source"),
            ("[avro]\nschemma = \"a\"\n", "schemma"),
            ("partition = -1\n", "not valid"),
        ] {
            let err = kafka(extra).unwrap_err();
            assert!(err.contains(message), "{extra}: {err}");
        }
        let err = Template::parse("name = \"x\"\nkind = \"kafka\"\ntopic = \"t\"\n").unwrap_err();
        assert!(err.to_string().contains("brokers"), "{err}");
    }

    #[test]
    fn unknown_kind_is_an_error_naming_it() {
        let err = Template::parse("name=\"x\"\nkind=\"soap\"\nurl=\"u\"")
            .unwrap_err()
            .to_string();
        assert!(err.contains("soap"), "{err}");
    }
}
