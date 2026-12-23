//! Turning a [`KafkaRequest`] into the bytes to produce.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use super::{AvroSchema, EncodedRecord, KafkaError, KafkaRequest, Registry, ValueFormat};

/// How many bytes of the encoded value the response shows.
const PREVIEW_BYTES: usize = 64;

/// The first bytes of `data` as spaced hex, so a magic byte and schema id can be read.
pub fn hex_preview(data: &[u8]) -> String {
    let mut out = data
        .iter()
        .take(PREVIEW_BYTES)
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    if data.len() > PREVIEW_BYTES {
        out.push_str(" …");
    }
    out
}

/// Encodes `text` in `format`. Avro formats take the schema, the registry id when the value
/// is to be framed, and `human_readable` for the Avro writer.
pub fn encode_value(
    format: &ValueFormat,
    text: &str,
    schema: Option<(&AvroSchema, Option<u32>)>,
    human_readable: bool,
) -> Result<Vec<u8>, KafkaError> {
    let invalid = |e: String| KafkaError::Invalid(e);
    let json = || {
        serde_json::from_str::<serde_json::Value>(text)
            .map_err(|e| invalid(format!("the value is not valid JSON: {e}")))
    };
    match format {
        ValueFormat::Text => Ok(text.as_bytes().to_vec()),
        ValueFormat::Json => Ok(json()?.to_string().into_bytes()),
        ValueFormat::AvroFile(_) | ValueFormat::AvroRegistry { .. } => {
            let (schema, id) = schema.ok_or_else(|| invalid("no Avro schema is loaded".into()))?;
            let datum = schema
                .encode(&json()?, human_readable)
                .map_err(|e| invalid(e.to_string()))?;
            let Some(id) = id else {
                return Ok(datum);
            };
            // Confluent framing: magic byte 0, the schema id big-endian, then the datum
            let mut framed = vec![0];
            framed.extend(id.to_be_bytes());
            framed.extend(datum);
            Ok(framed)
        }
    }
}

type FileCache = HashMap<PathBuf, (SystemTime, Arc<AvroSchema>)>;

/// Encodes records, loading and caching the schemas they need.
#[derive(Clone, Default)]
pub struct Encoder {
    files: Arc<Mutex<FileCache>>,
    registry: Registry,
}

impl Encoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// The schema `format` encodes with, and its registry id; `None` for Text and JSON.
    pub async fn schema(
        &self,
        format: &ValueFormat,
        topic: &str,
    ) -> Result<Option<(Arc<AvroSchema>, Option<u32>)>, KafkaError> {
        match format {
            ValueFormat::Text | ValueFormat::Json => Ok(None),
            ValueFormat::AvroFile(path) => Ok(Some((self.file(path)?, None))),
            ValueFormat::AvroRegistry { url, subject } => {
                let subject = subject_for(subject.as_deref(), topic);
                let found = self.registry.latest(url, &subject).await?;
                Ok(Some((found.schema, Some(found.id))))
            }
        }
    }

    /// Reads an `.avsc` file, again only when its modification time changed.
    fn file(&self, path: &Path) -> Result<Arc<AvroSchema>, KafkaError> {
        if path.as_os_str().is_empty() {
            return Err(KafkaError::Invalid(
                "enter the path of an .avsc file first".into(),
            ));
        }
        let fail = |e: &dyn std::fmt::Display| {
            KafkaError::Invalid(format!("cannot load {}: {e}", path.display()))
        };
        let modified = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .map_err(|e| fail(&e))?;
        if let Some((at, schema)) = self.files.lock().unwrap().get(path)
            && *at == modified
        {
            return Ok(schema.clone());
        }
        let text = std::fs::read_to_string(path).map_err(|e| fail(&e))?;
        let schema = Arc::new(AvroSchema::parse(&text).map_err(|e| fail(&e))?);
        self.files
            .lock()
            .unwrap()
            .insert(path.to_owned(), (modified, schema.clone()));
        Ok(schema)
    }

    /// The bytes to produce for `request`.
    pub async fn encode(&self, request: &KafkaRequest) -> Result<EncodedRecord, KafkaError> {
        let mut record = EncodedRecord {
            key: request.key.as_ref().map(|k| k.as_bytes().to_vec()),
            headers: request.headers.clone(),
            ..Default::default()
        };
        // no value is a tombstone, whatever the format
        if let Some(text) = &request.value {
            let schema = self.schema(&request.format, &request.topic).await?;
            let borrowed = schema.as_ref().map(|(s, id)| (s.as_ref(), *id));
            record.value = Some(encode_value(
                &request.format,
                text,
                borrowed,
                request.human_readable,
            )?);
            record.schema_id = borrowed.and_then(|(_, id)| id);
        }
        Ok(record)
    }
}

pub(super) fn subject_for(subject: Option<&str>, topic: &str) -> String {
    match subject.filter(|s| !s.is_empty()) {
        Some(subject) => subject.to_owned(),
        None => format!("{topic}-value"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_sent_as_typed_and_json_compact() {
        let text = "{ \"a\" : 1 }\n";
        assert_eq!(
            encode_value(&ValueFormat::Text, text, None, false).unwrap(),
            text.as_bytes()
        );
        assert_eq!(
            encode_value(&ValueFormat::Json, text, None, false).unwrap(),
            b"{\"a\":1}"
        );
        assert!(encode_value(&ValueFormat::Json, "{", None, false).is_err());
    }

    #[test]
    fn framing_is_magic_byte_id_then_datum() {
        let schema = AvroSchema::parse("\"string\"").unwrap();
        let format = ValueFormat::AvroRegistry {
            url: String::new(),
            subject: None,
        };
        for human_readable in [false, true] {
            let framed =
                encode_value(&format, "\"hi\"", Some((&schema, Some(7))), human_readable).unwrap();
            assert_eq!(framed, [0, 0, 0, 0, 7, 4, b'h', b'i']);
        }
    }

    #[tokio::test]
    async fn an_avsc_file_is_read_again_after_it_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("v.avsc");
        std::fs::write(&path, "\"string\"").unwrap();
        let encoder = Encoder::new();
        let mut request = KafkaRequest {
            value: Some("true".into()),
            format: ValueFormat::AvroFile(path.clone()),
            ..Default::default()
        };
        assert!(encoder.encode(&request).await.is_err());

        std::fs::write(&path, "\"boolean\"").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(encoder.encode(&request).await.unwrap().value, Some(vec![1]));

        request.value = None;
        assert_eq!(encoder.encode(&request).await.unwrap().value, None);
    }

    #[test]
    fn preview_is_capped() {
        assert_eq!(hex_preview(&[0, 255]), "00 ff");
        assert!(hex_preview(&[1; 65]).ends_with(" …"));
    }
}
