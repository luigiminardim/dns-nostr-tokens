use nostr_sdk::{Event, EventId};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NostrRelayError {
    InvalidRelayUrl(String),
    Connection(String),
    Timeout(String),
    Rejected { event_id: EventId, reason: String },
    Publish(String),
}

impl fmt::Display for NostrRelayError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRelayUrl(reason) => write!(formatter, "invalid Nostr relay URL: {reason}"),
            Self::Connection(reason) => {
                write!(formatter, "failed to connect to Nostr relay: {reason}")
            }
            Self::Timeout(reason) => write!(formatter, "Nostr relay operation timed out: {reason}"),
            Self::Rejected { event_id, reason } => write!(
                formatter,
                "Nostr relay rejected event {}: {reason}",
                event_id.to_hex()
            ),
            Self::Publish(reason) => {
                write!(formatter, "failed to publish event to Nostr relay: {reason}")
            }
        }
    }
}

impl std::error::Error for NostrRelayError {}

/// Synchronous outbound port for publishing pre-signed Nostr events to a relay.
pub trait NostrRelayPort: Send + Sync {
    fn publish_event(&self, event: &Event) -> Result<EventId, NostrRelayError>;
}

#[cfg(test)]
pub struct FakeNostrRelay {
    error: std::sync::Mutex<Option<NostrRelayError>>,
    published: std::sync::Mutex<Vec<Event>>,
    calls: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
impl FakeNostrRelay {
    pub fn new() -> Self {
        Self {
            error: std::sync::Mutex::new(None),
            published: std::sync::Mutex::new(Vec::new()),
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn with_error(error: NostrRelayError) -> Self {
        Self {
            error: std::sync::Mutex::new(Some(error)),
            published: std::sync::Mutex::new(Vec::new()),
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn published_events(&self) -> Vec<Event> {
        self.published.lock().unwrap().clone()
    }

    pub fn call_count(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
impl NostrRelayPort for FakeNostrRelay {
    fn publish_event(&self, event: &Event) -> Result<EventId, NostrRelayError> {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(error) = self.error.lock().unwrap().clone() {
            return Err(error);
        }
        self.published.lock().unwrap().push(event.clone());
        Ok(event.id)
    }
}
