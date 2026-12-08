//! Gateway verification metadata only; client secrets and provider operations
//! keep their uncached SQL reads. Other replicas observe changes within 5s.

use moka::sync::Cache;
use once_cell::sync::Lazy;
use std::sync::{Arc, Mutex};
use std::{future::Future, time::Duration};
use tokio::{sync::watch, time::Instant};

const TTL: Duration = Duration::from_secs(5);
static CLIENTS: Lazy<ClientCache> = Lazy::new(ClientCache::new);

#[derive(Clone, Debug)]
pub(crate) struct Client {
    pub(crate) enabled: bool,
    pub(crate) audiences: Vec<String>,
}

struct Entry {
    until: Instant,
    client: Option<Client>,
}

/// The result of one SQL read, shared with the requests that joined it.
/// `anyhow::Error` is not `Clone`, so waiters rebuild the error from its text.
type Outcome = Result<Option<Client>, String>;

#[derive(Default)]
struct SlotState {
    entry: Option<Entry>,
    /// One read at a time; later requests subscribe to its outcome. Errors are
    /// never stored in `entry`, so the next request starts a fresh read.
    inflight: Option<watch::Sender<Option<Outcome>>>,
}

type Slot = Arc<Mutex<SlotState>>;

struct ClientCache {
    slots: Cache<String, Slot>,
}

impl ClientCache {
    fn new() -> Self {
        Self {
            slots: Cache::builder()
                .max_capacity(1024)
                .time_to_idle(Duration::from_secs(60))
                .build(),
        }
    }

    async fn get(
        &self,
        id: &str,
        read: impl Future<Output = anyhow::Result<Option<Client>>>,
    ) -> anyhow::Result<Option<Client>> {
        let slot = self.slots.get_with_by_ref(id, Default::default);
        loop {
            let started = Instant::now();
            let mut waiting = None;
            {
                let mut state = slot.lock().expect("OAuth client cache lock poisoned");
                if let Some(cached) = &state.entry
                    && started < cached.until
                {
                    return Ok(cached.client.clone());
                }
                match &state.inflight {
                    Some(sender) => waiting = Some(sender.subscribe()),
                    None => {
                        let (sender, _) = watch::channel(None);
                        state.inflight = Some(sender);
                    }
                }
            }
            let Some(mut waiting) = waiting else {
                return Self::load(slot, started, read).await;
            };
            let Ok(outcome) = waiting.wait_for(Option::is_some).await else {
                // The request performing the read was cancelled and published no
                // outcome: the first waiter to take the lock reads instead.
                continue;
            };
            let outcome = outcome
                .clone()
                .expect("wait_for returns only for a published outcome");
            return outcome.map_err(anyhow::Error::msg);
        }
    }

    async fn load(
        slot: Slot,
        started: Instant,
        read: impl Future<Output = anyhow::Result<Option<Client>>>,
    ) -> anyhow::Result<Option<Client>> {
        let guard = Read {
            slot,
            started,
            published: false,
        };
        let result = read.await;
        guard.publish(match &result {
            Ok(client) => Ok(client.clone()),
            Err(error) => Err(format!("{error:#}")),
        });
        result
    }

    fn invalidate(&self, id: &str) {
        // Detach the slot as well as its value. An old in-flight loader may
        // finish, but can no longer refill the slot subsequent requests use.
        self.slots.invalidate(id);
    }
}

/// Owns one in-flight read. Dropping it before publication means the request
/// was cancelled: the marker is removed and its sender dropped, so a waiter
/// starts the next read instead of receiving an outcome that does not exist.
struct Read {
    slot: Slot,
    started: Instant,
    published: bool,
}

impl Read {
    fn publish(mut self, outcome: Outcome) {
        self.published = true;
        let sender = {
            let mut state = self.slot.lock().expect("OAuth client cache lock poisoned");
            let sender = state
                .inflight
                .take()
                .expect("the loading request owns the in-flight read");
            if let Ok(client) = &outcome {
                // Start the TTL before SQL: a slow query cannot extend stale metadata.
                state.entry = Some(Entry {
                    until: self.started + TTL,
                    client: client.clone(),
                });
            }
            sender
        };
        let _ = sender.send(Some(outcome));
    }
}

impl Drop for Read {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        // No outcome exists to share; dropping the sender wakes the waiters,
        // whose `get` starts a fresh read.
        let mut state = self.slot.lock().expect("OAuth client cache lock poisoned");
        state.inflight = None;
    }
}

pub(crate) async fn get(id: &str) -> anyhow::Result<Option<Client>> {
    CLIENTS
        .get(id, async {
            Ok(crate::data::db::get_oauth_client_by_client_id(id)
                .await?
                .map(|client| Client {
                    enabled: client.enabled,
                    audiences: client.audiences.0,
                }))
        })
        .await
}

/// Call after committing an OAuth client mutation on this replica.
pub(crate) fn invalidate(id: &str) {
    CLIENTS.invalidate(id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::oneshot;

    fn client(enabled: bool) -> Option<Client> {
        Some(Client {
            enabled,
            audiences: vec!["api".into()],
        })
    }

    #[tokio::test(start_paused = true)]
    async fn another_replica_observes_changes_at_the_five_second_bound() {
        let cache = ClientCache::new();
        assert!(
            cache
                .get("app", async { Ok(client(true)) })
                .await
                .unwrap()
                .unwrap()
                .enabled
        );
        tokio::time::advance(TTL - Duration::from_millis(1)).await;
        assert!(
            cache
                .get("app", async { panic!("unexpired entry must be cached") })
                .await
                .unwrap()
                .unwrap()
                .enabled
        );
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(
            !cache
                .get("app", async { Ok(client(false)) })
                .await
                .unwrap()
                .unwrap()
                .enabled
        );
    }

    #[tokio::test]
    async fn invalidation_discards_a_late_load_without_blocking_the_mutation() {
        let cache = Arc::new(ClientCache::new());
        let (entered, waiting) = oneshot::channel();
        let (resume, paused) = oneshot::channel();
        let reader = cache.clone();
        let old = tokio::spawn(async move {
            reader
                .get("app", async {
                    entered.send(()).unwrap();
                    paused.await.unwrap();
                    Ok(client(true))
                })
                .await
                .unwrap()
        });
        waiting.await.unwrap();
        cache.invalidate("app");
        assert!(
            !cache
                .get("app", async { Ok(client(false)) })
                .await
                .unwrap()
                .unwrap()
                .enabled
        );
        resume.send(()).unwrap();
        assert!(old.await.unwrap().unwrap().enabled);
        assert!(
            !cache
                .get("app", async { panic!("late load refilled the cache") })
                .await
                .unwrap()
                .unwrap()
                .enabled
        );
    }

    #[tokio::test]
    async fn concurrent_misses_share_one_sql_load() {
        let cache = Arc::new(ClientCache::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..16 {
            let cache = cache.clone();
            let calls = calls.clone();
            tasks.spawn(async move {
                cache
                    .get("app", async {
                        calls.fetch_add(1, Ordering::SeqCst);
                        tokio::task::yield_now().await;
                        Ok(client(true))
                    })
                    .await
                    .unwrap()
            });
        }
        while let Some(result) = tasks.join_next().await {
            assert!(result.unwrap().is_some());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn waiters_share_a_slow_failure_and_the_next_request_loads_again() {
        let cache = Arc::new(ClientCache::new());
        let (entered, loading) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        let reader = cache.clone();
        let failing = tokio::spawn(async move {
            reader
                .get("app", async {
                    entered.send(()).unwrap();
                    gate.await.unwrap();
                    anyhow::bail!("SQL unavailable")
                })
                .await
        });
        loading.await.unwrap();
        let mut waiters = tokio::task::JoinSet::new();
        for _ in 0..8 {
            let cache = cache.clone();
            waiters.spawn(async move {
                cache
                    .get("app", async {
                        panic!("a waiting request repeated the failed read")
                    })
                    .await
            });
        }
        // Let every waiter join the in-flight read before it fails.
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        release.send(()).unwrap();
        let error = failing.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("SQL unavailable"), "{error}");
        while let Some(result) = waiters.join_next().await {
            let error = result.unwrap().unwrap_err();
            assert!(error.to_string().contains("SQL unavailable"), "{error}");
        }
        // The failure was not cached: the next request performs a new read.
        assert!(
            cache
                .get("app", async { Ok(client(true)) })
                .await
                .unwrap()
                .unwrap()
                .enabled
        );
    }

    #[tokio::test]
    async fn a_cancelled_read_lets_one_waiter_read_again() {
        let cache = Arc::new(ClientCache::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let (entered, loading) = oneshot::channel();
        let (_release, gate) = oneshot::channel::<()>();
        let reader = cache.clone();
        let cancelled = tokio::spawn(async move {
            reader
                .get("app", async {
                    entered.send(()).unwrap();
                    gate.await.unwrap();
                    Ok(client(true))
                })
                .await
        });
        loading.await.unwrap();
        let mut waiters = tokio::task::JoinSet::new();
        for _ in 0..8 {
            let cache = cache.clone();
            let calls = calls.clone();
            waiters.spawn(async move {
                cache
                    .get("app", async {
                        calls.fetch_add(1, Ordering::SeqCst);
                        tokio::task::yield_now().await;
                        Ok(client(true))
                    })
                    .await
            });
        }
        // Let every waiter subscribe to the read before it is cancelled.
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        cancelled.abort();
        assert!(cancelled.await.unwrap_err().is_cancelled());
        while let Some(result) = waiters.join_next().await {
            assert!(result.unwrap().unwrap().unwrap().enabled);
        }
        // Exactly one waiter performed the read after the cancellation.
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn slow_reads_do_not_extend_the_bound_and_failures_are_not_cached() {
        let cache = ClientCache::new();
        assert!(
            cache
                .get("app", async { anyhow::bail!("SQL unavailable") })
                .await
                .is_err()
        );
        cache
            .get("app", async {
                tokio::time::advance(TTL).await;
                Ok(client(true))
            })
            .await
            .unwrap();
        assert!(
            cache
                .get("app", async { Ok(None) })
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            cache
                .get("app", async {
                    panic!("missing clients are cached briefly")
                })
                .await
                .unwrap()
                .is_none()
        );
    }
}
