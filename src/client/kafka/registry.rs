//! A small Confluent Schema Registry client.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::{Method, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use super::{AvroSchema, KafkaError};
use crate::client::basic_value;
use crate::client::common::{body_snippet, install_crypto_provider};

/// A registered schema, with the schemas it references.
#[derive(Clone)]
pub(super) struct Registered {
    pub id: u32,
    pub schema: Arc<AvroSchema>,
}

#[derive(Deserialize)]
struct Version {
    #[serde(default)]
    id: u32,
    schema: String,
    #[serde(default)]
    references: Vec<Reference>,
    #[serde(rename = "schemaType")]
    schema_type: Option<String>,
}

#[derive(Deserialize)]
struct Reference {
    subject: String,
    version: i64,
}

#[derive(Deserialize)]
struct Registration {
    id: u32,
}

/// Talks to Schema Registries and caches the latest schema per URL and subject. Basic auth
/// is taken from the URL: `http://user:password@host:8081`.
#[derive(Clone, Default)]
pub struct Registry {
    cache: Arc<Mutex<HashMap<(String, String), Registered>>>,
}

impl Registry {
    /// Forgets every cached schema, so the next encode asks the registry again.
    pub fn clear(&self) {
        self.cache.lock().unwrap().clear();
    }

    pub async fn subjects(&self, url: &str) -> Result<Vec<String>, KafkaError> {
        let mut subjects: Vec<String> = call(Method::GET, url, &["subjects"], None).await?;
        subjects.sort();
        Ok(subjects)
    }

    /// Registers the Avro schema `text` under `subject` and returns its id.
    pub async fn register(&self, url: &str, subject: &str, text: &str) -> Result<u32, KafkaError> {
        AvroSchema::parse(text).map_err(|e| KafkaError::Invalid(e.to_string()))?;
        let body = json!({ "schema": text });
        let path = ["subjects", subject, "versions"];
        let made: Registration = call(Method::POST, url, &path, Some(body)).await?;
        self.clear();
        Ok(made.id)
    }

    pub(super) async fn latest(&self, url: &str, subject: &str) -> Result<Registered, KafkaError> {
        let key = (url.to_owned(), subject.to_owned());
        if let Some(found) = self.cache.lock().unwrap().get(&key) {
            return Ok(found.clone());
        }
        let root: Version = call(
            Method::GET,
            url,
            &["subjects", subject, "versions", "latest"],
            None,
        )
        .await?;
        if let Some(kind) = root.schema_type.as_deref().filter(|k| *k != "AVRO") {
            return Err(KafkaError::Invalid(format!(
                "subject \"{subject}\" holds a {kind} schema; hozd encodes Avro only"
            )));
        }
        let mut texts = vec![root.schema];
        let mut pending = root.references;
        let mut seen = HashSet::new();
        while let Some(reference) = pending.pop() {
            if !seen.insert((reference.subject.clone(), reference.version)) {
                continue;
            }
            let version = reference.version.to_string();
            let path = ["subjects", reference.subject.as_str(), "versions", &version];
            let found: Version = call(Method::GET, url, &path, None).await?;
            // two versions of one subject can carry the same text
            if !texts.contains(&found.schema) {
                texts.push(found.schema);
            }
            pending.extend(found.references);
        }
        let schema =
            AvroSchema::parse_all(&texts).map_err(|e| KafkaError::Invalid(e.to_string()))?;
        let found = Registered {
            id: root.id,
            schema: Arc::new(schema),
        };
        self.cache.lock().unwrap().insert(key, found.clone());
        Ok(found)
    }
}

/// `url` without its password, for messages and the screen.
pub fn redact_url(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut parsed) if parsed.password().is_some() => {
            let _ = parsed.set_password(Some("***"));
            parsed.to_string()
        }
        _ => url.to_owned(),
    }
}

async fn call<T: DeserializeOwned>(
    method: Method,
    base: &str,
    path: &[&str],
    body: Option<serde_json::Value>,
) -> Result<T, KafkaError> {
    install_crypto_provider();
    let invalid = || {
        KafkaError::Invalid(
            "the Schema Registry URL is not valid; write it as http://localhost:8081".into(),
        )
    };
    let mut url = Url::parse(base.trim()).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid());
    }
    let auth = url.password().map(|password| {
        let decode = |s: &str| percent_decoded(s);
        basic_value(&decode(url.username()), &decode(password))
    });
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.path_segments_mut()
        .map_err(|_| invalid())?
        .pop_if_empty()
        .extend(path);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| KafkaError::Broker(e.to_string()))?;
    let shown = url.to_string();
    let mut request = client.request(method, url).header(
        "Accept",
        "application/vnd.schemaregistry.v1+json, application/json",
    );
    if let Some(auth) = auth {
        request = request.header("Authorization", auth);
    }
    if let Some(body) = body {
        request = request
            .header("Content-Type", "application/vnd.schemaregistry.v1+json")
            .body(body.to_string());
    }
    let fail = |detail: String| KafkaError::Broker(format!("Schema Registry at {shown}: {detail}"));
    let response = request
        .send()
        .await
        .map_err(|e| fail(e.without_url().to_string()))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|e| fail(e.without_url().to_string()))?;
    if !status.is_success() {
        return Err(fail(format!("{status}{}", body_snippet(&text))));
    }
    serde_json::from_str(&text).map_err(|e| fail(format!("unexpected response: {e}")))
}

fn percent_decoded(text: &str) -> String {
    // reuse the query decoder: userinfo is percent-encoded the same way
    let (_, pairs) = crate::client::split_query(&format!("?v={text}"));
    pairs.into_iter().next().map(|(_, v)| v).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_redacted() {
        assert_eq!(
            redact_url("http://ana:s3cret@localhost:8081"),
            "http://ana:***@localhost:8081/"
        );
        assert_eq!(redact_url("http://localhost:8081"), "http://localhost:8081");
    }
}
