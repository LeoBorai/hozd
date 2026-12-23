//! Schema Registry encoding against a mock registry.

use hozd::client::kafka::Encoder;
use hozd::client::{KafkaRequest, ValueFormat};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn request(url: &str, subject: Option<&str>, value: Value) -> KafkaRequest {
    KafkaRequest {
        topic: "users".into(),
        value: Some(value.to_string()),
        format: ValueFormat::AvroRegistry {
            url: url.into(),
            subject: subject.map(Into::into),
        },
        ..Default::default()
    }
}

async fn serve(server: &MockServer, at: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

#[tokio::test]
async fn frames_with_the_id_of_the_latest_schema() {
    let server = MockServer::start().await;
    serve(
        &server,
        "/subjects/users-value/versions/latest",
        json!({"id": 7, "schema": "\"string\""}),
    )
    .await;
    let record = Encoder::new()
        .encode(&request(&server.uri(), None, json!("hi")))
        .await
        .unwrap();
    assert_eq!(record.value.unwrap(), [0, 0, 0, 0, 7, 4, b'h', b'i']);
    assert_eq!(record.schema_id, Some(7));
}

#[tokio::test]
async fn references_are_fetched_recursively() {
    let server = MockServer::start().await;
    let record_of = |name: &str, field: &str, ty: &str| {
        json!({"type": "record", "name": name, "fields": [{"name": field, "type": ty}]}).to_string()
    };
    serve(
        &server,
        "/subjects/orders/versions/latest",
        json!({"id": 3, "schema": record_of("Order", "total", "Money"),
               "references": [{"name": "Money", "subject": "money", "version": 2}]}),
    )
    .await;
    serve(
        &server,
        "/subjects/money/versions/2",
        json!({"schema": record_of("Money", "amount", "Cents"),
               "references": [{"name": "Cents", "subject": "cents", "version": 1}]}),
    )
    .await;
    serve(
        &server,
        "/subjects/cents/versions/1",
        json!({"schema": record_of("Cents", "n", "string")}),
    )
    .await;
    let value = json!({"total": {"amount": {"n": "1"}}});
    let record = Encoder::new()
        .encode(&request(&server.uri(), Some("orders"), value))
        .await
        .unwrap();
    assert_eq!(record.value.unwrap(), [0, 0, 0, 0, 3, 2, b'1']);
}

#[tokio::test]
async fn the_schema_is_cached_until_cleared() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"id": 1, "schema": "\"boolean\""})),
        )
        .expect(2)
        .mount(&server)
        .await;
    let encoder = Encoder::new();
    let request = request(&server.uri(), None, json!(true));
    encoder.encode(&request).await.unwrap();
    encoder.encode(&request).await.unwrap();
    encoder.registry().clear();
    encoder.encode(&request).await.unwrap();
}

#[tokio::test]
async fn credentials_in_the_url_are_sent_as_basic_auth_and_kept_out_of_errors() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(header("Authorization", "Basic YW5hOnMzY3JldA=="))
        .respond_with(ResponseTemplate::new(403).set_body_string("nope"))
        .expect(1)
        .mount(&server)
        .await;
    let url = server.uri().replace("://", "://ana:s3cret@");
    let error = Encoder::new()
        .encode(&request(&url, None, json!(1)))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("403"), "{error}");
    assert!(!error.contains("s3cret"), "{error}");
}

#[tokio::test]
async fn a_non_avro_subject_is_refused() {
    let server = MockServer::start().await;
    serve(
        &server,
        "/subjects/users-value/versions/latest",
        json!({"id": 1, "schema": "syntax = \"proto3\";", "schemaType": "PROTOBUF"}),
    )
    .await;
    let error = Encoder::new()
        .encode(&request(&server.uri(), None, json!(1)))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("PROTOBUF"), "{error}");
}

#[tokio::test]
async fn lists_subjects_and_registers_a_schema() {
    let server = MockServer::start().await;
    serve(&server, "/subjects", json!(["b-value", "a-value"])).await;
    Mock::given(method("POST"))
        .and(path("/subjects/users-value/versions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 42})))
        .expect(1)
        .mount(&server)
        .await;
    let encoder = Encoder::new();
    let registry = encoder.registry();
    assert_eq!(
        registry.subjects(&server.uri()).await.unwrap(),
        ["a-value", "b-value"]
    );
    let id = registry
        .register(&server.uri(), "users-value", "\"string\"")
        .await
        .unwrap();
    assert_eq!(id, 42);
}
