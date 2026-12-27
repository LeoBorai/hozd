use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::client::Header;

/// How the value of a record is turned into bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ValueFormat {
    /// UTF-8, as typed.
    #[default]
    Text,
    /// Validated and sent compact.
    Json,
    /// Bare Avro binary, with the schema of a local `.avsc` file.
    AvroFile(PathBuf),
    /// Avro binary in Confluent framing, with the latest schema of a registry subject.
    AvroRegistry {
        url: String,
        /// `None` is the topic name strategy, `<topic>-value`.
        subject: Option<String>,
    },
}

impl ValueFormat {
    pub fn label(&self) -> &'static str {
        match self {
            ValueFormat::Text => "Text",
            ValueFormat::Json => "JSON",
            ValueFormat::AvroFile(_) => "Avro (file)",
            ValueFormat::AvroRegistry { .. } => "Avro (registry)",
        }
    }
}

/// A record to produce, as the user wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KafkaRequest {
    /// Comma-separated bootstrap servers; an `ssl://` prefix turns TLS on.
    pub brokers: String,
    pub topic: String,
    /// `None`: from the key, or any partition without one.
    #[serde(default)]
    pub partition: Option<i32>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub headers: Vec<Header>,
    /// As written; encoded on send. `None` is a null value (a tombstone).
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub format: ValueFormat,
    /// TLS without certificate verification.
    #[serde(default)]
    pub insecure: bool,
    /// Avro only: whether the writer tells `Serialize` implementations the format is human
    /// readable. `false`, the default, is what apache-avro recommends.
    #[serde(default)]
    pub human_readable: bool,
}

/// The bytes of a record, ready for the wire.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EncodedRecord {
    pub key: Option<Vec<u8>>,
    pub value: Option<Vec<u8>>,
    pub headers: Vec<Header>,
    pub schema_id: Option<u32>,
}

/// Where a record landed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub topic: String,
    pub partition: i32,
    pub offset: i64,
    pub timestamp_ms: i64,
    /// Size of the encoded value.
    pub bytes: usize,
    #[serde(default)]
    pub schema_id: Option<u32>,
    /// The first bytes of the encoded value, as hex.
    #[serde(default)]
    pub preview: String,
}

impl Delivery {
    /// `users[2] @ 1841 · 17:23:05.120 · 64 B · schema 7`, in local time.
    pub fn summary(&self) -> String {
        let time = jiff::Timestamp::from_millisecond(self.timestamp_ms)
            .map(|t| {
                t.to_zoned_datetime(jiff::tz::TimeZone::system())
                    .strftime("%H:%M:%S%.3f")
                    .to_string()
            })
            .unwrap_or_default();
        let mut line = format!(
            "{}[{}] @ {} · {time} · {} B",
            self.topic, self.partition, self.offset, self.bytes
        );
        if let Some(id) = self.schema_id {
            line.push_str(&format!(" · schema {id}"));
        }
        line
    }
}

/// The result of producing: the deliveries, or why there are none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KafkaOutcome {
    /// Oldest first. A produce adds one; the response panel keeps those of earlier sends.
    #[serde(default)]
    pub deliveries: Vec<Delivery>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub elapsed: Duration,
}

impl KafkaOutcome {
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            error: Some(message.into()),
            ..Self::default()
        }
    }

    /// The response as one text: a line per delivery, the encoded bytes under it, and the
    /// error last.
    pub fn body_text(&self) -> String {
        let mut lines = Vec::new();
        for delivery in &self.deliveries {
            lines.push(delivery.summary());
            if !delivery.preview.is_empty() {
                lines.push(format!("  {}", delivery.preview));
            }
        }
        if let Some(error) = &self.error {
            lines.push(error.clone());
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TopicInfo {
    pub name: String,
    pub partitions: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClusterInfo {
    pub topics: Vec<TopicInfo>,
    /// `host:port` of each broker, as the cluster advertises it.
    pub brokers: Vec<String>,
}

impl ClusterInfo {
    pub fn topic(&self, name: &str) -> Option<&TopicInfo> {
        self.topics.iter().find(|t| t.name == name)
    }
}
