-- Applied migrations are append-only: never edit this file once released.
-- Kafka rows only. JSON with what the shared columns cannot hold: partition, key, value
-- format and schema source, insecure flag, and the deliveries with their encoded-bytes preview.
-- The shared columns hold: method = topic, url = brokers, request_headers = record headers,
-- request_body = the value as written, response_body = the delivery report as text.
ALTER TABLE history ADD COLUMN kafka TEXT;
