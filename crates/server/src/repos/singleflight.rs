//! Serializes work per key, so concurrent requests for one upstream resource
//! do the upstream call once.
//!
//! The lock only orders callers. A caller that waited must re-read the state
//! it needs, because the caller that held the lock has already changed it.

use std::{future::Future, sync::Arc};

use dashmap::DashMap;
use tokio::sync::Mutex;

/// Per-key async mutexes, shared by every request handler.
type Locks = DashMap<(i64, String), Arc<Mutex<()>>>;

#[derive(Debug, Default, Clone)]
pub struct SingleFlight {
    locks: Arc<Locks>,
}

impl SingleFlight {
    /// Runs `work` while holding the lock for `key`. Callers with the same key
    /// run one at a time, in arrival order.
    pub async fn run<F, T>(&self, key: (i64, String), work: F) -> T
    where
        F: Future<Output = T>,
    {
        let lock = Arc::clone(
            self.locks
                .entry(key.clone())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .value(),
        );
        let output = {
            let _guard = lock.lock().await;
            work.await
        };
        drop(lock);
        // Forget the key once nobody holds or waits on its lock. The check and
        // the removal run under the same shard lock that `entry` takes, so a
        // waiter cannot be left holding a lock the map has forgotten.
        self.locks
            .remove_if(&key, |_, lock| Arc::strong_count(lock) == 1);
        output
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[tokio::test]
    async fn same_key_runs_one_at_a_time() {
        let flight = SingleFlight::default();
        let active = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));
        let tasks = (0..8).map(|_| {
            let flight = flight.clone();
            let active = Arc::clone(&active);
            let max_seen = Arc::clone(&max_seen);
            tokio::spawn(async move {
                flight
                    .run((1, "serde".into()), async {
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        max_seen.fetch_max(now, Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                        active.fetch_sub(1, Ordering::SeqCst);
                    })
                    .await;
            })
        });
        for task in tasks.collect::<Vec<_>>() {
            task.await.expect("task");
        }
        assert_eq!(max_seen.load(Ordering::SeqCst), 1);
        assert!(flight.locks.is_empty());
    }
}
