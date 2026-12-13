use crate::domain::nostr_relay_port::{NostrRelayError, NostrRelayPort};
use nostr_sdk::{Client, Event, EventId, RelayUrl};
use std::time::Duration;

/// Synchronous `NostrRelayPort` adapter backed by `nostr-sdk` and a local `current_thread`
/// Tokio runtime constructed on demand inside `publish_event`.
#[derive(Debug, Clone)]
pub struct NostrSdkRelayAdapter {
    relay_url: String,
    connect_timeout: Duration,
    send_timeout: Duration,
}

impl NostrSdkRelayAdapter {
    pub fn new(relay_url: impl Into<String>) -> Self {
        const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
        const DEFAULT_SEND_TIMEOUT: Duration = Duration::from_secs(10);
        Self::with_timeouts(relay_url, DEFAULT_CONNECT_TIMEOUT, DEFAULT_SEND_TIMEOUT)
    }

    pub fn with_timeouts(
        relay_url: impl Into<String>,
        connect_timeout: Duration,
        send_timeout: Duration,
    ) -> Self {
        Self {
            relay_url: relay_url.into(),
            connect_timeout,
            send_timeout,
        }
    }

    async fn publish_async(&self, event: &Event) -> Result<EventId, NostrRelayError> {
        let relay_url = RelayUrl::parse(&self.relay_url)
            .map_err(|error| NostrRelayError::InvalidRelayUrl(error.to_string()))?;

        let client = Client::default();

        if let Err(error) = client.add_relay(relay_url.clone()).await {
            client.shutdown().await;
            return Err(NostrRelayError::Connection(error.to_string()));
        }

        match tokio::time::timeout(
            self.connect_timeout,
            client.try_connect_relay(relay_url, self.connect_timeout),
        )
        .await
        {
            Err(_) => {
                client.shutdown().await;
                return Err(NostrRelayError::Timeout(format!(
                    "connecting to {} exceeded {:?}",
                    self.relay_url, self.connect_timeout
                )));
            }
            Ok(Err(error)) => {
                client.shutdown().await;
                return Err(NostrRelayError::Connection(error.to_string()));
            }
            Ok(Ok(())) => {}
        }

        let send_result = tokio::time::timeout(self.send_timeout, client.send_event(event)).await;
        client.shutdown().await;

        match send_result {
            Err(_) => Err(NostrRelayError::Timeout(format!(
                "publishing event {} exceeded {:?}",
                event.id.to_hex(),
                self.send_timeout
            ))),
            Ok(Err(error)) => Err(NostrRelayError::Publish(error.to_string())),
            Ok(Ok(output)) => {
                if !output.success.is_empty() {
                    return Ok(event.id);
                }
                let mut failures: Vec<(String, String)> = output
                    .failed
                    .into_iter()
                    .map(|(url, msg)| (url.to_string(), msg))
                    .collect();
                failures.sort_by(|a, b| a.0.cmp(&b.0));
                let reason = if failures.is_empty() {
                    "relay did not acknowledge event".to_owned()
                } else {
                    failures
                        .into_iter()
                        .map(|(url, msg)| format!("{url}: {msg}"))
                        .collect::<Vec<_>>()
                        .join("; ")
                };
                Err(NostrRelayError::Rejected {
                    event_id: event.id,
                    reason,
                })
            }
        }
    }
}

impl NostrRelayPort for NostrSdkRelayAdapter {
    fn publish_event(&self, event: &Event) -> Result<EventId, NostrRelayError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| NostrRelayError::Publish(error.to_string()))?;
        runtime.block_on(self.publish_async(event))
    }
}

#[cfg(test)]
mod test_nostr_sdk_relay_adapter {
    use super::*;
    use nostr_sdk::{EventBuilder, Keys};
    use std::net::TcpListener;
    use std::time::Instant;

    fn sample_event() -> Event {
        let keys = Keys::generate();
        EventBuilder::text_note("hello").sign_with_keys(&keys).unwrap()
    }

    #[test]
    fn rejects_invalid_relay_url() {
        let adapter = NostrSdkRelayAdapter::new("not-a-valid-url");
        let err = adapter.publish_event(&sample_event()).unwrap_err();
        assert!(matches!(err, NostrRelayError::InvalidRelayUrl(_)), "{err:?}");
    }

    #[test]
    fn fails_within_bounded_timeout_against_closed_local_port() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let adapter = NostrSdkRelayAdapter::with_timeouts(
            format!("ws://127.0.0.1:{port}"),
            Duration::from_millis(500),
            Duration::from_millis(500),
        );
        let started = Instant::now();
        let err = adapter.publish_event(&sample_event()).unwrap_err();
        assert!(
            matches!(
                err,
                NostrRelayError::Connection(_) | NostrRelayError::Timeout(_)
            ),
            "unexpected error: {err:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "elapsed: {:?}",
            started.elapsed()
        );
    }
}
