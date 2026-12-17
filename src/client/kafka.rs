//! Kafka producer: one record per request, encoded here and sent by a [`KafkaClient`].
//!
//! Encoding ([`encode`], [`avro`]) is separate from the transport, so it is tested without a
//! broker. Only [`KafkaClient`] talks to Kafka.

mod avro;
mod encode;
mod fake;
mod rdkafka_client;
mod registry;
mod types;

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_util::sync::CancellationToken;

pub use avro::{AvroError, AvroSchema};
pub use encode::{Encoder, encode_value, hex_preview};
pub use fake::FakeKafka;
pub use rdkafka_client::RdKafka;
pub use registry::{Registry, redact_url};
pub use types::{
    ClusterInfo, Delivery, EncodedRecord, KafkaOutcome, KafkaRequest, TopicInfo, ValueFormat,
};

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum KafkaError {
    /// The request is not valid; nothing was sent.
    #[error("{0}")]
    Invalid(String),
    /// The cluster could not be reached or refused the operation.
    #[error("{0}")]
    Broker(String),
}

/// Something that happened during a produce, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProduceEvent {
    Log(String),
    /// The produce ended; always the last event.
    Done(KafkaOutcome),
}

/// A produce in flight: read `events` until [`ProduceEvent::Done`], or cancel it.
pub struct ProduceHandle {
    pub events: UnboundedReceiver<ProduceEvent>,
    cancel: CancellationToken,
}

impl ProduceHandle {
    pub fn new(events: UnboundedReceiver<ProduceEvent>, cancel: CancellationToken) -> Self {
        Self { events, cancel }
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// A token that cancels this produce; clone it to cancel from elsewhere.
    pub fn canceller(&self) -> CancellationToken {
        self.cancel.clone()
    }
}

/// Talks to a Kafka cluster. Callers hold an `Arc<dyn KafkaClient>`.
#[async_trait]
pub trait KafkaClient: Send + Sync {
    /// The topics of the cluster behind `brokers`, with their partitions.
    async fn discover(&self, brokers: &str, insecure: bool) -> Result<ClusterInfo, KafkaError>;

    /// Starts producing `record` as `request` describes. Every problem is reported as the
    /// final [`ProduceEvent::Done`]; this never fails to start.
    fn produce(&self, request: KafkaRequest, record: EncodedRecord) -> ProduceHandle;
}

pub type SharedKafka = Arc<dyn KafkaClient>;
