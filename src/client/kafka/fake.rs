use std::sync::Mutex;

use async_trait::async_trait;
use tokio::sync::mpsc::unbounded_channel;
use tokio_util::sync::CancellationToken;

use super::{
    ClusterInfo, Delivery, EncodedRecord, KafkaClient, KafkaError, KafkaOutcome, KafkaRequest,
    ProduceEvent, ProduceHandle, TopicInfo, hex_preview,
};

/// A scripted [`KafkaClient`]: records what was produced and answers without a network.
#[derive(Default)]
pub struct FakeKafka {
    cluster: ClusterInfo,
    error: Option<String>,
    hang: bool,
    produced: Mutex<Vec<(KafkaRequest, EncodedRecord)>>,
}

impl FakeKafka {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_topic(mut self, name: &str, partitions: i32) -> Self {
        self.cluster.topics.push(TopicInfo {
            name: name.into(),
            partitions: (0..partitions).collect(),
        });
        self
    }

    /// Every operation fails with `message`.
    pub fn failing(mut self, message: &str) -> Self {
        self.error = Some(message.into());
        self
    }

    /// Produces never finish, until cancelled.
    pub fn hanging(mut self) -> Self {
        self.hang = true;
        self
    }

    pub fn produced(&self) -> Vec<(KafkaRequest, EncodedRecord)> {
        self.produced.lock().unwrap().clone()
    }
}

#[async_trait]
impl KafkaClient for FakeKafka {
    async fn discover(&self, _brokers: &str, _insecure: bool) -> Result<ClusterInfo, KafkaError> {
        match &self.error {
            Some(message) => Err(KafkaError::Broker(message.clone())),
            None => Ok(self.cluster.clone()),
        }
    }

    fn produce(&self, request: KafkaRequest, record: EncodedRecord) -> ProduceHandle {
        let mut produced = self.produced.lock().unwrap();
        produced.push((request.clone(), record.clone()));
        let outcome = match &self.error {
            Some(message) => KafkaOutcome::failed(message.clone()),
            None => KafkaOutcome {
                deliveries: vec![Delivery {
                    topic: request.topic,
                    partition: request.partition.unwrap_or(0),
                    offset: produced.len() as i64 - 1,
                    timestamp_ms: 0,
                    bytes: record.value.as_ref().map_or(0, Vec::len),
                    schema_id: record.schema_id,
                    preview: record.value.as_deref().map(hex_preview).unwrap_or_default(),
                }],
                ..Default::default()
            },
        };
        let (tx, rx) = unbounded_channel();
        let cancel = CancellationToken::new();
        if self.hang {
            let token = cancel.clone();
            tokio::spawn(async move {
                token.cancelled().await;
                let _ = tx.send(ProduceEvent::Done(KafkaOutcome::failed("cancelled")));
            });
        } else {
            let _ = tx.send(ProduceEvent::Done(outcome));
        }
        ProduceHandle::new(rx, cancel)
    }
}
