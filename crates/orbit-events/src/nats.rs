use std::time::Duration;

use async_nats::jetstream;
use futures::StreamExt;

use orbit_contracts::{OrbitEvent, SubjectFilter};

use crate::{EventBus, EventBusError, EventStream};

/// NATS JetStream transport.
///
/// Published events are written to a JetStream stream (`ORBIT` by default). `publish`
/// returns an error when the message cannot be handed to the client within
/// [`DEFAULT_PUBLISH_ACK_TIMEOUT`]; the server acknowledgement is then confirmed in the
/// background (same timeout) and a missing ack or error is logged, so a slow JetStream
/// never adds latency to request paths.
/// `subscribe` is a plain core NATS subscription; nothing in ORBIT reads the bus yet, so
/// it serves outside consumers and the tests. There are **no durable pull consumers and no
/// replay**: the stream is a retained log only.
/// Execution work never depends on the bus: the worker polls the durable PostgreSQL queue
/// as the source of truth, and callers treat publish failures as non-fatal.
pub struct NatsEventBus {
    client: async_nats::Client,
    js: jetstream::Context,
    stream_name: String,
    ack_timeout: Duration,
}

/// Timeout for handing a message to the client, and for the background ack confirmation.
pub const DEFAULT_PUBLISH_ACK_TIMEOUT: Duration = Duration::from_secs(3);

/// How long one attempt to set the stream up may take before the start goes on without it.
const STREAM_SETUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Size cap of the retained log. Every execution event (output deltas, tool payloads)
/// lands in the stream and nothing consumes it durably, so without a cap it grows for
/// the whole `max_age` window. When full, JetStream drops the oldest messages.
pub const DEFAULT_STREAM_MAX_BYTES: i64 = 1024 * 1024 * 1024;
const STREAM_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
/// A republished event (same idempotency key) within this window is stored once.
const STREAM_DUPLICATE_WINDOW: Duration = Duration::from_secs(120);

fn stream_config(name: &str, max_bytes: i64) -> jetstream::stream::Config {
    jetstream::stream::Config {
        name: name.to_string(),
        subjects: vec!["orbit.>".to_string()],
        max_age: STREAM_MAX_AGE,
        max_bytes,
        duplicate_window: STREAM_DUPLICATE_WINDOW,
        ..Default::default()
    }
}

/// The update for a stream whose limits differ from `desired`: the stream's own config
/// with only the size cap and duplicate window replaced, so replicas, retention age and
/// storage an operator set are kept.
fn stream_update(
    current: jetstream::stream::Config,
    desired: &jetstream::stream::Config,
) -> jetstream::stream::Config {
    jetstream::stream::Config {
        max_bytes: desired.max_bytes,
        duplicate_window: desired.duplicate_window,
        ..current
    }
}

/// `ORBIT_NATS_STREAM_MAX_BYTES`, or the default. `-1` removes the cap.
fn configured_stream_max_bytes() -> i64 {
    std::env::var("ORBIT_NATS_STREAM_MAX_BYTES")
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|bytes| *bytes == -1 || *bytes > 0)
        .unwrap_or(DEFAULT_STREAM_MAX_BYTES)
}

/// Drive a JetStream publish (send + ack) to completion within `timeout`, mapping failures
/// and timeouts to [`EventBusError::Unavailable`]. Generic so the mapping is unit-testable
/// without a NATS server.
pub(crate) async fn confirm_publish<F>(fut: F, timeout: Duration) -> Result<(), EventBusError>
where
    F: std::future::Future<Output = Result<(), String>>,
{
    match tokio::time::timeout(timeout, fut).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(message)) => Err(EventBusError::Unavailable(format!(
            "NATS publish failed: {message}"
        ))),
        Err(_) => Err(EventBusError::Unavailable(format!(
            "NATS publish not acknowledged within {}ms",
            timeout.as_millis()
        ))),
    }
}

impl NatsEventBus {
    pub async fn connect(url: &str, stream_name: &str) -> Result<Self, EventBusError> {
        Self::connect_with_limit(url, stream_name, configured_stream_max_bytes()).await
    }

    /// Connect and make sure the stream exists with the given size cap. A server that is
    /// down, refuses the credentials or has no JetStream is an error in the log, not of the
    /// start: nothing depends on the bus (AGENTS.md rule 5), and both the client and the
    /// stream setup keep trying. Only an address that cannot be read is an error.
    pub async fn connect_with_limit(
        url: &str,
        stream_name: &str,
        max_bytes: i64,
    ) -> Result<Self, EventBusError> {
        let (client, connected) = match async_nats::connect(url).await {
            Ok(client) => (client, true),
            Err(error) => {
                let client = async_nats::ConnectOptions::new()
                    .retry_on_initial_connect()
                    .connect(url)
                    .await
                    .map_err(|e| EventBusError::Config(format!("NATS connect failed: {e}")))?;
                tracing::error!(%error, "could not connect to NATS; starting without the event bus and trying again until it answers");
                (client, false)
            }
        };
        let js = jetstream::new(client.clone());
        let desired = stream_config(stream_name, max_bytes);
        if !(connected && set_up_stream(&js, &desired).await) {
            let js = js.clone();
            tokio::spawn(async move {
                let mut wait = Duration::from_secs(1);
                loop {
                    tokio::time::sleep(wait).await;
                    if set_up_stream(&js, &desired).await {
                        tracing::info!(stream = %desired.name, "the event bus is available");
                        break;
                    }
                    wait = (wait * 2).min(Duration::from_secs(60));
                }
            });
        }
        Ok(Self {
            client,
            js,
            stream_name: stream_name.to_string(),
            ack_timeout: DEFAULT_PUBLISH_ACK_TIMEOUT,
        })
    }

    /// Without a connection a request would only end in its own timeout.
    fn require_connection(&self) -> Result<(), EventBusError> {
        match self.client.connection_state() {
            async_nats::connection::State::Connected => Ok(()),
            _ => Err(EventBusError::Unavailable("not connected to NATS".into())),
        }
    }
}

/// Make sure the stream exists with the wanted limits. `false`, with the reason in the log,
/// when that has to be tried again.
async fn set_up_stream(js: &jetstream::Context, desired: &jetstream::stream::Config) -> bool {
    let stream = tokio::time::timeout(
        STREAM_SETUP_TIMEOUT,
        js.get_or_create_stream(desired.clone()),
    );
    let mut stream = match stream.await {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => {
            tracing::error!(stream = %desired.name, %error, "could not create the JetStream stream");
            return false;
        }
        Err(_) => {
            tracing::error!(stream = %desired.name, "NATS did not answer; the JetStream stream is not set up");
            return false;
        }
    };
    // A stream created by an older version has no cap and no duplicate window:
    // `get_or_create` returns it as it is, so bring it in line here. Not fatal: the
    // bus is an accelerator and works with the old limits too.
    match stream.info().await {
        Ok(info)
            if info.config.max_bytes != desired.max_bytes
                || info.config.duplicate_window != desired.duplicate_window =>
        {
            if let Err(error) = js
                .update_stream(stream_update(info.config.clone(), desired))
                .await
            {
                tracing::warn!(stream = %desired.name, %error, "could not apply JetStream stream limits");
            } else {
                tracing::info!(stream = %desired.name, max_bytes = desired.max_bytes, "applied JetStream stream limits");
            }
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(stream = %desired.name, %error, "could not read JetStream stream info")
        }
    }
    true
}

#[async_trait::async_trait]
impl EventBus for NatsEventBus {
    fn driver(&self) -> &'static str {
        "nats"
    }

    async fn publish(&self, event: OrbitEvent) -> Result<(), EventBusError> {
        self.require_connection()?;
        let payload = event
            .encode()
            .map_err(|e| EventBusError::Protocol(format!("could not encode event: {e}")))?;
        let js = self.js.clone();
        let subject = event.subject.clone();
        // JetStream stores a message id once per duplicate window: a republished event
        // (a retry after a lost ack) does not become a second copy.
        let mut headers = async_nats::HeaderMap::new();
        if let Some(key) = event
            .idempotency_key
            .as_deref()
            .filter(|key| !key.is_empty())
        {
            headers.insert(async_nats::header::NATS_MESSAGE_ID, key);
        }
        // Hand the message to the client within the timeout and report failures to the
        // caller. The JetStream ack is confirmed in the background: publishes happen on
        // request paths (e.g. worker execution events), and waiting for the ack inline
        // would add up to `ack_timeout` of latency per event whenever JetStream is slow.
        // The bus is an accelerator (AGENTS.md rule 5), so a missing ack is logged, not
        // propagated.
        let mut pending_ack = None;
        confirm_publish(
            async {
                let ack = js
                    .publish_with_headers(subject.clone(), headers, payload.into())
                    .await
                    .map_err(|e| e.to_string())?;
                pending_ack = Some(ack);
                Ok(())
            },
            self.ack_timeout,
        )
        .await?;
        if let Some(ack) = pending_ack {
            let timeout = self.ack_timeout;
            tokio::spawn(async move {
                if let Err(error) = confirm_publish(
                    async { ack.await.map(|_| ()).map_err(|e| e.to_string()) },
                    timeout,
                )
                .await
                {
                    tracing::warn!(%subject, %error, "JetStream did not confirm event");
                }
            });
        }
        Ok(())
    }

    async fn subscribe(&self, filter: SubjectFilter) -> Result<EventStream, EventBusError> {
        let mut subscriber = self
            .client
            .subscribe(filter.as_str().to_string())
            .await
            .map_err(|e| EventBusError::Unavailable(format!("NATS subscribe failed: {e}")))?;
        let pattern = filter.as_str().to_string();
        let stream = async_stream::stream! {
            while let Some(message) = subscriber.next().await {
                match OrbitEvent::decode(&message.payload) {
                    Ok(event) => yield Ok(event),
                    Err(err) => yield Err(EventBusError::Protocol(format!(
                        "invalid event payload on {}: {err}",
                        message.subject
                    ))),
                }
            }
            tracing::debug!(pattern = %pattern, "NATS subscription ended");
        };
        Ok(Box::pin(stream))
    }

    async fn health(&self) -> Result<(), EventBusError> {
        self.require_connection()?;
        let mut account = self
            .js
            .get_stream(&self.stream_name)
            .await
            .map_err(|e| EventBusError::Unavailable(format!("NATS stream missing: {e}")))?;
        let _info = account
            .info()
            .await
            .map_err(|e| EventBusError::Unavailable(format!("NATS stream info failed: {e}")))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applying the cap and duplicate window keeps what an operator set on the stream
    /// (replicas, retention age, storage): only the two limits change.
    #[test]
    fn a_stream_update_changes_only_the_limits() {
        let current = jetstream::stream::Config {
            name: "orbit".into(),
            subjects: vec!["orbit.>".into()],
            num_replicas: 3,
            max_age: Duration::from_secs(30 * 24 * 3600),
            storage: jetstream::stream::StorageType::Memory,
            ..Default::default()
        };
        let desired = stream_config("orbit", 4096);
        let update = stream_update(current, &desired);
        assert_eq!(update.max_bytes, 4096);
        assert_eq!(update.duplicate_window, STREAM_DUPLICATE_WINDOW);
        assert_eq!(update.num_replicas, 3);
        assert_eq!(update.max_age, Duration::from_secs(30 * 24 * 3600));
        assert_eq!(update.storage, jetstream::stream::StorageType::Memory);
    }

    fn event() -> OrbitEvent {
        OrbitEvent::new("orbit.test", "test", serde_json::json!({}))
    }

    /// The bus is an accelerator: without a server ORBIT starts, and what needs the bus
    /// fails at once instead of waiting for it. An address that is no address is a mistake
    /// in the configuration and stops the start.
    #[tokio::test]
    async fn a_server_that_is_down_does_not_stop_the_start() {
        let started = std::time::Instant::now();
        let bus = NatsEventBus::connect_with_limit("nats://127.0.0.1:1", "ORBIT", -1)
            .await
            .expect("a bus without a server");
        assert!(bus.health().await.is_err());
        assert!(bus.publish(event()).await.is_err());
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert!(
            NatsEventBus::connect_with_limit("nats://bad host", "ORBIT", -1)
                .await
                .is_err()
        );
    }

    /// The client keeps trying after the server refused its credentials, so a corrected
    /// server or credential is picked up without a restart.
    #[tokio::test]
    async fn a_refused_client_connects_when_it_is_accepted() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("nats://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut accepted = 0;
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                accepted += 1;
                let refused = accepted <= 3;
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    let info = r#"INFO {"server_id":"t","version":"2.10.0","max_payload":1048576,"headers":true,"proto":1}"#;
                    stream
                        .get_mut()
                        .write_all(format!("{info}\r\n").as_bytes())
                        .await
                        .unwrap();
                    let mut line = String::new();
                    while stream.read_line(&mut line).await.unwrap_or(0) > 0 {
                        if line.starts_with("PING") {
                            let answer: &[u8] = if refused {
                                b"-ERR 'Authorization Violation'\r\n"
                            } else {
                                b"PONG\r\n"
                            };
                            let _ = stream.get_mut().write_all(answer).await;
                            if refused {
                                return;
                            }
                        }
                        line.clear();
                    }
                });
            }
        });
        let bus = NatsEventBus::connect_with_limit(&url, "ORBIT", -1)
            .await
            .expect("a bus that was refused");
        assert!(bus.publish(event()).await.is_err(), "refused so far");
        let accepted = async {
            while bus.publish(event()).await.is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), accepted)
            .await
            .expect("connected without a restart");
    }

    #[tokio::test]
    async fn ack_success_is_ok() {
        assert!(confirm_publish(async { Ok(()) }, Duration::from_secs(1))
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn ack_error_maps_to_unavailable() {
        let err = confirm_publish(
            async { Err("no responders".into()) },
            Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        assert!(matches!(&err, EventBusError::Unavailable(m) if m.contains("no responders")));
    }

    #[tokio::test]
    async fn missing_ack_times_out_as_unavailable() {
        let err = confirm_publish(std::future::pending(), Duration::from_millis(20))
            .await
            .unwrap_err();
        assert!(matches!(&err, EventBusError::Unavailable(m) if m.contains("not acknowledged")));
    }
}
