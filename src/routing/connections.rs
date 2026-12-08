//! The clients a WebSocket endpoint is holding.

use std::sync::Arc;
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

/// The open connections of one registration: how many it may hold, and the way to tell
/// all of them that it is gone.
///
/// Nothing lists the connections. Each one holds a slot, which it gives back when it
/// ends, and listens for the signal that the registration left the store.
#[derive(Debug)]
pub struct Connections {
    slots: Arc<Semaphore>,
    closed: watch::Sender<bool>,
}

impl Connections {
    pub fn new(limit: usize) -> Self {
        Self { slots: Arc::new(Semaphore::new(limit)), closed: watch::Sender::new(false) }
    }

    /// Takes a slot for a new client, or nothing when every slot is taken.
    pub fn try_open(&self) -> Option<Connection> {
        let slot = Arc::clone(&self.slots).try_acquire_owned().ok()?;

        Some(Connection { _slot: slot, closed: self.closed.subscribe() })
    }

    /// Tells every connection to end. One opened after this is told at once.
    pub fn close(&self) {
        self.closed.send_replace(true);
    }

    /// How many more clients can connect right now.
    pub fn free_slots(&self) -> usize {
        self.slots.available_permits()
    }
}

/// One client of a WebSocket endpoint. Dropping it frees its slot.
#[derive(Debug)]
pub struct Connection {
    _slot: OwnedSemaphorePermit,
    closed: watch::Receiver<bool>,
}

impl Connection {
    /// Waits until the registration this connection belongs to is gone.
    pub async fn closed(&mut self) {
        // An error means the sender was dropped, and the registration with it.
        let _ = self.closed.wait_for(|closed| *closed).await;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;
    use tokio::time::timeout;
    use super::*;

    const SOON: Duration = Duration::from_millis(50);

    #[test]
    fn connection_over_the_limit_is_refused_until_another_one_ends() {
        let connections = Connections::new(2);
        let first = connections.try_open().unwrap();
        let _second = connections.try_open().unwrap();

        assert!(connections.try_open().is_none());

        drop(first);

        assert_eq!(connections.free_slots(), 1);
        assert!(connections.try_open().is_some());
    }

    #[tokio::test]
    async fn connection_stays_open_until_it_is_told_to_close() {
        let connections = Connections::new(1);
        let mut connection = connections.try_open().unwrap();

        assert!(timeout(SOON, connection.closed()).await.is_err());

        connections.close();

        assert!(timeout(SOON, connection.closed()).await.is_ok());
    }

    #[tokio::test]
    async fn connection_opened_after_the_close_is_told_at_once() {
        let connections = Connections::new(1);
        connections.close();
        let mut connection = connections.try_open().unwrap();

        assert!(timeout(SOON, connection.closed()).await.is_ok());
    }

    #[tokio::test]
    async fn connection_ends_when_its_registration_is_dropped() {
        let connections = Connections::new(1);
        let mut connection = connections.try_open().unwrap();

        drop(connections);

        assert!(timeout(SOON, connection.closed()).await.is_ok());
    }
}
