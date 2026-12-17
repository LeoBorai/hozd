//! The real client against librdkafka's in-process mock cluster: no Docker needed.

use std::time::Duration;

use hozd::client::kafka::{EncodedRecord, ProduceEvent};
use hozd::client::{Header, KafkaClient, KafkaOutcome, KafkaRequest, RdKafka};
use rdkafka::ClientConfig;
use rdkafka::consumer::{BaseConsumer, Consumer};
use rdkafka::message::{Headers, Message};
use rdkafka::mocking::MockCluster;
use rdkafka::producer::DefaultProducerContext;
use rdkafka::{Offset, TopicPartitionList};

type Cluster = MockCluster<'static, DefaultProducerContext>;

fn cluster() -> Cluster {
    let cluster = MockCluster::new(1).unwrap();
    cluster.create_topic("users", 3, 1).unwrap();
    cluster
}

fn request(cluster: &Cluster) -> KafkaRequest {
    KafkaRequest {
        brokers: cluster.bootstrap_servers(),
        topic: "users".into(),
        ..Default::default()
    }
}

async fn produce(request: KafkaRequest, record: EncodedRecord) -> KafkaOutcome {
    let mut handle = RdKafka::new().produce(request, record);
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match handle
                .events
                .recv()
                .await
                .expect("a produce ends with Done")
            {
                ProduceEvent::Done(outcome) => return outcome,
                ProduceEvent::Log(_) => {}
            }
        }
    })
    .await
    .expect("the produce finishes")
}

fn record(key: Option<&str>, value: &[u8]) -> EncodedRecord {
    EncodedRecord {
        key: key.map(|k| k.as_bytes().to_vec()),
        value: Some(value.to_vec()),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn discovers_topics_and_partitions() {
    let cluster = cluster();
    let info = RdKafka::new()
        .discover(&cluster.bootstrap_servers(), false)
        .await
        .unwrap();
    assert_eq!(info.topic("users").unwrap().partitions, [0, 1, 2]);
    assert_eq!(info.brokers.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_arrives_with_key_value_and_headers() {
    let cluster = cluster();
    let mut req = request(&cluster);
    req.partition = Some(2);
    let mut rec = record(Some("user-1"), b"hello");
    rec.headers = vec![
        Header::new("source", "hozd"),
        Header::new("source", "twice"),
    ];
    let outcome = produce(req, rec).await;
    assert_eq!(outcome.error, None);
    let delivery = &outcome.deliveries[0];
    assert_eq!((delivery.partition, delivery.bytes), (2, 5));
    assert_eq!(delivery.preview, "68 65 6c 6c 6f");

    let consumer: BaseConsumer = ClientConfig::new()
        .set("bootstrap.servers", cluster.bootstrap_servers())
        .set("group.id", "hozd-test")
        .create()
        .unwrap();
    let mut at = TopicPartitionList::new();
    at.add_partition_offset("users", 2, Offset::Offset(delivery.offset))
        .unwrap();
    consumer.assign(&at).unwrap();
    let message = (0..100)
        .find_map(|_| consumer.poll(Duration::from_millis(100)))
        .expect("the record can be read back")
        .unwrap();
    assert_eq!(message.key(), Some(b"user-1".as_slice()));
    assert_eq!(message.payload(), Some(b"hello".as_slice()));
    let headers: Vec<_> = message
        .headers()
        .unwrap()
        .iter()
        .map(|h| (h.key.to_owned(), h.value.unwrap().to_vec()))
        .collect();
    assert_eq!(
        headers,
        [
            ("source".to_owned(), b"hozd".to_vec()),
            ("source".to_owned(), b"twice".to_vec())
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_lands_where_the_java_partitioner_puts_it() {
    let cluster = cluster();
    // murmur2, masked to 31 bits, modulo 3: values computed with Kafka's Java algorithm
    for key in ["21", "foobar", "a-little-bit-long-string"] {
        let outcome = produce(request(&cluster), record(Some(key), b"x")).await;
        assert_eq!(outcome.error, None);
        assert_eq!(
            outcome.deliveries[0].partition,
            (murmur2(key.as_bytes()) & 0x7fff_ffff) as i32 % 3,
            "key {key}"
        );
    }
}

/// Kafka's `Utils.murmur2`.
fn murmur2(data: &[u8]) -> u32 {
    const M: u32 = 0x5bd1_e995;
    let mut h = 0x9747_b28c ^ data.len() as u32;
    let (chunks, rest) = data.as_chunks::<4>();
    for chunk in chunks {
        let mut k = u32::from_le_bytes(*chunk).wrapping_mul(M);
        k ^= k >> 24;
        h = h.wrapping_mul(M) ^ k.wrapping_mul(M);
    }
    for (i, byte) in rest.iter().enumerate().rev() {
        h ^= u32::from(*byte) << (8 * i);
    }
    if !rest.is_empty() {
        h = h.wrapping_mul(M);
    }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    h ^ (h >> 15)
}

#[test]
fn murmur2_matches_the_java_client() {
    // vectors from Kafka's UtilsTest
    for (input, expected) in [
        ("21", -973932308_i32),
        ("foobar", -790332482),
        ("a-little-bit-long-string", -985981536),
        ("a-little-bit-longer-string", -1486304829),
        (
            "lkjh234lh9fiuh90y23oiuhsafujhadof229phr9h19h89h8",
            -58897971,
        ),
        ("abc", 479470107),
    ] {
        assert_eq!(murmur2(input.as_bytes()) as i32, expected, "{input}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_null_value_is_a_tombstone() {
    let cluster = cluster();
    let outcome = produce(request(&cluster), EncodedRecord::default()).await;
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.deliveries[0].bytes, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_topic_names_the_closest_one() {
    let cluster = cluster();
    let mut req = request(&cluster);
    req.topic = "userz".into();
    let error = produce(req, record(None, b"x")).await.error.unwrap();
    assert!(error.contains("topic \"userz\" does not exist"), "{error}");
    assert!(error.contains("did you mean users?"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_partition_the_topic_does_not_have_is_refused() {
    let cluster = cluster();
    let mut req = request(&cluster);
    req.partition = Some(9);
    let error = produce(req, record(None, b"x")).await.error.unwrap();
    assert!(error.contains("no partition 9"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_brokers_are_an_error() {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let error = RdKafka::new()
        .discover(&format!("127.0.0.1:{port}"), false)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("cannot reach Kafka at 127.0.0.1"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_produce_waiting_on_the_broker_can_be_cancelled() {
    let cluster = cluster();
    cluster
        .broker_round_trip_time(1, Duration::from_secs(8))
        .unwrap();
    let mut handle = RdKafka::new().produce(request(&cluster), record(None, b"x"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    handle.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(ProduceEvent::Done(outcome)) = handle.events.recv().await {
                return outcome;
            }
        }
    })
    .await
    .expect("cancelling ends the produce");
    assert!(outcome.error.unwrap().contains("cancelled"));
}
