//! Against a real broker and Schema Registry (`just kafka-up`). Skipped unless
//! `HOZD_KAFKA_BROKERS` and `HOZD_SR_URL` are set.

use hozd::client::kafka::{Encoder, ProduceEvent};
use hozd::client::{KafkaClient, KafkaRequest, RdKafka, ValueFormat};

#[tokio::test(flavor = "multi_thread")]
async fn registers_a_schema_and_produces_with_it() {
    let (Ok(brokers), Ok(registry)) = (
        std::env::var("HOZD_KAFKA_BROKERS"),
        std::env::var("HOZD_SR_URL"),
    ) else {
        eprintln!("skipped: HOZD_KAFKA_BROKERS and HOZD_SR_URL are not set");
        return;
    };
    let info = RdKafka::new().discover(&brokers, false).await.unwrap();
    assert!(info.topic("users").is_some());

    let encoder = Encoder::new();
    let schema = r#"{"type":"record","name":"User","fields":[{"name":"id","type":"int"}]}"#;
    let id = encoder
        .registry()
        .register(&registry, "users-value", schema)
        .await
        .unwrap();
    let request = KafkaRequest {
        brokers,
        topic: "users".into(),
        key: Some("user-1".into()),
        value: Some(r#"{ "id": 1 }"#.into()),
        format: ValueFormat::AvroRegistry {
            url: registry,
            subject: None,
        },
        ..Default::default()
    };
    let record = encoder.encode(&request).await.unwrap();
    assert_eq!(record.schema_id, Some(id));

    let mut handle = RdKafka::new().produce(request, record);
    let outcome = loop {
        if let ProduceEvent::Done(outcome) = handle.events.recv().await.unwrap() {
            break outcome;
        }
    };
    assert_eq!(outcome.error, None);
    assert_eq!(outcome.deliveries[0].schema_id, Some(id));
}
