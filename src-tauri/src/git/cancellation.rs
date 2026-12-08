//! Lightweight cooperative cancellation token for async Git operations.

use tokio::sync::watch;

/// Cloneable cooperative cancellation handle backed by a [`tokio::sync::watch`] channel.
///
/// Dropping a [`CancellationToken`] does **not** trigger cancellation; callers must invoke
/// [`CancellationToken::cancel`] explicitly.
#[derive(Debug, Clone)]
pub struct CancellationToken {
    tx: watch::Sender<bool>,
    rx: watch::Receiver<bool>,
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancellationToken {
    /// Creates a new uncancelled token.
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self { tx, rx }
    }

    /// Signals cancellation to all clones and waiters.
    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    /// Returns `true` if [`CancellationToken::cancel`] has been called.
    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    /// Resolves immediately if already cancelled, or waits until [`CancellationToken::cancel`]
    /// is invoked.
    pub async fn cancelled(&self) {
        let mut rx = self.rx.clone();
        if *rx.borrow_and_update() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn token_resolves_when_cancelled() {
        let token = CancellationToken::new();
        assert!(!token.is_cancelled());

        let waiter_token = token.clone();
        let handle = tokio::spawn(async move {
            waiter_token.cancelled().await;
            true
        });

        token.cancel();
        assert!(token.is_cancelled());
        assert!(handle.await.expect("waiter task should finish"));
    }

    #[tokio::test]
    async fn already_cancelled_token_resolves_immediately() {
        let token = CancellationToken::new();
        token.cancel();
        token.cancelled().await;
        assert!(token.is_cancelled());
    }
}
