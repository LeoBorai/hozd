//! The real Kafka client, on librdkafka.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rdkafka::ClientConfig;
use rdkafka::client::ClientContext;
use rdkafka::config::RDKafkaLogLevel;
use rdkafka::error::KafkaError as RdError;
use rdkafka::message::{Header as RdHeader, OwnedHeaders};
use rdkafka::producer::{FutureProducer, FutureRecord, Producer, PurgeConfig};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio_util::sync::CancellationToken;

use super::{
    ClusterInfo, Delivery, EncodedRecord, KafkaClient, KafkaError, KafkaOutcome, KafkaRequest,
    ProduceEvent, ProduceHandle, TopicInfo, hex_preview,
};

const METADATA_TIMEOUT: Duration = Duration::from_secs(10);
/// How long librdkafka keeps trying to deliver one record.
const MESSAGE_TIMEOUT_MS: &str = "10000";

/// Keeps the last error librdkafka reported: the error of a failed operation alone is often
/// just "timed out". Logs are dropped, they would draw over the TUI.
#[derive(Clone, Default)]
struct Context {
    last_error: Arc<Mutex<Option<String>>>,
}

impl ClientContext for Context {
    fn log(&self, _: RDKafkaLogLevel, _: &str, _: &str) {}

    fn error(&self, error: RdError, reason: &str) {
        let mut last = self.last_error.lock().unwrap();
        // "all brokers are down" follows the error that says why; keep the why
        if last.is_some() && reason.contains("brokers are down") {
            return;
        }
        *last = Some(format!("{error}: {reason}"));
    }
}

/// The real client. Each operation uses its own producer, so a cancelled or failed one
/// leaves nothing queued behind it.
#[derive(Clone, Default)]
pub struct RdKafka;

impl RdKafka {
    pub fn new() -> Self {
        Self
    }
}

/// The librdkafka configuration for `brokers`.
fn config(brokers: &str, insecure: bool) -> Result<ClientConfig, KafkaError> {
    let mut tls = insecure;
    let mut servers = Vec::new();
    for broker in brokers.split(',').map(str::trim).filter(|b| !b.is_empty()) {
        match broker.split_once("://") {
            Some(("ssl", address)) => {
                tls = true;
                servers.push(address);
            }
            Some(("plaintext", address)) => servers.push(address),
            Some((scheme, _)) => {
                return Err(KafkaError::Invalid(format!(
                    "`{scheme}://` is not supported for brokers; write `host:9092`, or `ssl://host:9093` for TLS"
                )));
            }
            None => servers.push(broker),
        }
    }
    if servers.is_empty() {
        return Err(KafkaError::Invalid(
            "enter the bootstrap brokers first, e.g. localhost:9092".into(),
        ));
    }
    let mut config = ClientConfig::new();
    config
        .set("bootstrap.servers", servers.join(","))
        .set("client.id", "hozd")
        .set("allow.auto.create.topics", "false")
        .set("message.timeout.ms", MESSAGE_TIMEOUT_MS)
        // a key lands on the partition Kafka's Java producer would pick
        .set("partitioner", "murmur2_random");
    if tls {
        config.set("security.protocol", "ssl");
        if cfg!(unix) {
            // the vendored OpenSSL has to look for the system's CA certificates
            config.set("ssl.ca.location", "probe");
        }
        if insecure {
            config
                .set("enable.ssl.certificate.verification", "false")
                .set("ssl.endpoint.identification.algorithm", "none");
        }
    }
    Ok(config)
}

fn producer(
    brokers: &str,
    insecure: bool,
) -> Result<(FutureProducer<Context>, Context), KafkaError> {
    let context = Context::default();
    let producer = config(brokers, insecure)?
        .create_with_context(context.clone())
        .map_err(|e| KafkaError::Invalid(format!("cannot set up the Kafka client: {e}")))?;
    Ok((producer, context))
}

async fn fetch_cluster(
    producer: &FutureProducer<Context>,
    context: &Context,
    brokers: &str,
) -> Result<ClusterInfo, KafkaError> {
    let client = producer.clone();
    let result = tokio::task::spawn_blocking(move || {
        client
            .client()
            .fetch_metadata(None, METADATA_TIMEOUT)
            .map(|metadata| {
                let mut topics: Vec<TopicInfo> = metadata
                    .topics()
                    .iter()
                    .map(|t| {
                        let mut partitions: Vec<i32> =
                            t.partitions().iter().map(|p| p.id()).collect();
                        partitions.sort_unstable();
                        TopicInfo {
                            name: t.name().to_owned(),
                            partitions,
                        }
                    })
                    .collect();
                topics.sort_by(|a, b| a.name.cmp(&b.name));
                ClusterInfo {
                    topics,
                    brokers: metadata
                        .brokers()
                        .iter()
                        .map(|b| format!("{}:{}", b.host(), b.port()))
                        .collect(),
                }
            })
    })
    .await
    .map_err(|e| KafkaError::Broker(format!("metadata request failed: {e}")))?;
    result.map_err(|e| {
        let detail = context.last_error.lock().unwrap().clone();
        KafkaError::Broker(format!(
            "cannot reach Kafka at {brokers}: {}",
            detail.unwrap_or_else(|| e.to_string())
        ))
    })
}

#[async_trait]
impl KafkaClient for RdKafka {
    async fn discover(&self, brokers: &str, insecure: bool) -> Result<ClusterInfo, KafkaError> {
        let (producer, context) = producer(brokers, insecure)?;
        fetch_cluster(&producer, &context, brokers).await
    }

    fn produce(&self, request: KafkaRequest, record: EncodedRecord) -> ProduceHandle {
        let (tx, rx) = unbounded_channel();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            let mut outcome = match producer(&request.brokers, request.insecure) {
                Err(e) => KafkaOutcome::failed(e.to_string()),
                Ok((producer, context)) => {
                    tokio::select! {
                        biased;
                        _ = token.cancelled() => {
                            producer.purge(PurgeConfig::default().queue().inflight());
                            KafkaOutcome::failed(
                                "cancelled by the user; a record already on its way may still be written",
                            )
                        }
                        result = drive(&producer, &context, &request, record, &tx) => match result {
                            Ok(delivery) => KafkaOutcome {
                                deliveries: vec![delivery],
                                ..Default::default()
                            },
                            Err(e) => KafkaOutcome::failed(e.to_string()),
                        },
                    }
                }
            };
            outcome.elapsed = started.elapsed();
            let _ = tx.send(ProduceEvent::Done(outcome));
        });
        ProduceHandle::new(rx, cancel)
    }
}

async fn drive(
    producer: &FutureProducer<Context>,
    context: &Context,
    request: &KafkaRequest,
    record: EncodedRecord,
    tx: &UnboundedSender<ProduceEvent>,
) -> Result<Delivery, KafkaError> {
    let log = |line: String| {
        let _ = tx.send(ProduceEvent::Log(line));
    };
    log(format!("connecting to {}", request.brokers));
    let cluster = fetch_cluster(producer, context, &request.brokers).await?;
    let topic = cluster
        .topic(&request.topic)
        .ok_or_else(|| KafkaError::Broker(unknown_topic(request, &cluster)))?;
    let count = topic.partitions.len();
    log(format!(
        "metadata: {} has {count} partition{}",
        request.topic,
        if count == 1 { "" } else { "s" }
    ));
    if let Some(partition) = request.partition
        && !topic.partitions.contains(&partition)
    {
        return Err(KafkaError::Invalid(format!(
            "topic \"{}\" has no partition {partition}; it has {count} (0 to {})",
            request.topic,
            count.saturating_sub(1)
        )));
    }

    let timestamp_ms = jiff::Timestamp::now().as_millisecond();
    let headers = record.headers.iter().fold(OwnedHeaders::new(), |all, h| {
        all.insert(RdHeader {
            key: &h.name,
            value: Some(h.value.as_bytes()),
        })
    });
    let mut message: FutureRecord<'_, [u8], [u8]> = FutureRecord::to(&request.topic)
        .timestamp(timestamp_ms)
        .headers(headers);
    if let Some(key) = &record.key {
        message = message.key(key.as_slice());
    }
    if let Some(value) = &record.value {
        message = message.payload(value.as_slice());
    }
    if let Some(partition) = request.partition {
        message = message.partition(partition);
    }

    match producer.send(message, METADATA_TIMEOUT).await {
        Ok(delivered) => {
            log(format!(
                "produced to {}[{}] at offset {}",
                request.topic, delivered.partition, delivered.offset
            ));
            Ok(Delivery {
                topic: request.topic.clone(),
                partition: delivered.partition,
                offset: delivered.offset,
                timestamp_ms: delivered.timestamp.to_millis().unwrap_or(timestamp_ms),
                bytes: record.value.as_ref().map_or(0, Vec::len),
                schema_id: record.schema_id,
                preview: record.value.as_deref().map(hex_preview).unwrap_or_default(),
            })
        }
        Err((error, _)) => {
            let detail = context.last_error.lock().unwrap().clone();
            let mut message = format!("could not produce to {}: {error}", request.topic);
            if let Some(detail) = detail {
                message.push_str(&format!(" ({detail})"));
            }
            if let Some(hint) = listener_hint(&cluster).await {
                message.push_str(&format!("\n{hint}"));
            }
            Err(KafkaError::Broker(message))
        }
    }
}

/// The bootstrap server answered, but a broker may advertise an address that only resolves
/// inside its own network (the usual Docker setup).
async fn listener_hint(cluster: &ClusterInfo) -> Option<String> {
    for address in &cluster.brokers {
        let connect = tokio::net::TcpStream::connect(address.as_str());
        if !matches!(
            tokio::time::timeout(Duration::from_secs(2), connect).await,
            Ok(Ok(_))
        ) {
            return Some(format!(
                "the broker answered but advertised {address}, which this machine cannot reach; check `advertised.listeners`"
            ));
        }
    }
    None
}

fn unknown_topic(request: &KafkaRequest, cluster: &ClusterInfo) -> String {
    let close = closest(
        &request.topic,
        cluster.topics.iter().map(|t| t.name.as_str()),
    );
    let suggestion = if close.is_empty() {
        String::new()
    } else {
        format!("; did you mean {}?", close.join(", "))
    };
    format!(
        "topic \"{}\" does not exist on {}{suggestion} (Ctrl+P lists topics)",
        request.topic, request.brokers
    )
}

/// Up to three of `names` within a third of `typed`'s length in edits, closest first.
fn closest<'a>(typed: &str, names: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let limit = (typed.chars().count() / 3).max(2);
    let mut scored: Vec<(usize, &str)> = names
        .map(|name| (distance(typed, name), name))
        .filter(|(d, _)| *d <= limit)
        .collect();
    scored.sort();
    scored.into_iter().take(3).map(|(_, name)| name).collect()
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (diagonal + usize::from(ca != *cb))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_close_topics_only() {
        let names = ["orders", "users", "payments"];
        assert_eq!(closest("userz", names.into_iter()), ["users"]);
        assert!(closest("inventory-events", names.into_iter()).is_empty());
    }

    #[test]
    fn brokers_select_tls_by_prefix_or_insecure() {
        let plain = config("a:9092, b:9093", false).unwrap();
        assert_eq!(plain.get("bootstrap.servers"), Some("a:9092,b:9093"));
        assert_eq!(plain.get("security.protocol"), None);
        assert_eq!(plain.get("partitioner"), Some("murmur2_random"));

        let tls = config("ssl://a:9093", false).unwrap();
        assert_eq!(tls.get("bootstrap.servers"), Some("a:9093"));
        assert_eq!(tls.get("security.protocol"), Some("ssl"));
        assert_eq!(tls.get("enable.ssl.certificate.verification"), None);

        let insecure = config("a:9093", true).unwrap();
        assert_eq!(
            insecure.get("enable.ssl.certificate.verification"),
            Some("false")
        );
    }

    #[test]
    fn empty_brokers_and_unknown_schemes_are_refused() {
        assert!(config(" , ", false).is_err());
        assert!(config("http://a:9092", false).is_err());
    }

    #[tokio::test]
    async fn an_unreachable_advertised_broker_is_named() {
        // bound and dropped: nothing listens on it
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let cluster = ClusterInfo {
            brokers: vec![format!("127.0.0.1:{port}")],
            ..Default::default()
        };
        let hint = listener_hint(&cluster).await.unwrap();
        assert!(
            hint.contains(&format!("advertised 127.0.0.1:{port}")),
            "{hint}"
        );
    }
}
