//! Gateway verification metadata only; client secrets and provider operations
//! keep their uncached SQL reads. Other replicas observe changes within 5s.

use moka::sync::Cache;
use once_cell::sync::Lazy;
use std::{future::Future, sync::Arc, time::Duration};
use tokio::{sync::Mutex, time::Instant};

const TTL: Duration = Duration::from_secs(5);
static CLIENTS: Lazy<ClientCache> = Lazy::new(ClientCache::new);

#[derive(Clone)]
pub(crate) struct Client {
    pub(crate) enabled: bool,
    pub(crate) audiences: Vec<String>,
}

struct Entry {
    until: Instant,
    client: Option<Client>,
}

type Slot = Arc<Mutex<Option<Entry>>>;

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
        load: impl Future<Output = anyhow::Result<Option<Client>>>,
    ) -> anyhow::Result<Option<Client>> {
        let slot = self
            .slots
            .get_with_by_ref(id, || Arc::new(Mutex::new(None)));
        let mut entry = slot.lock().await;
        let started = Instant::now();
        if let Some(cached) = entry.as_ref()
            && started < cached.until
        {
            return Ok(cached.client.clone());
        }
        let client = load.await?;
        // Start the TTL before SQL: a slow query cannot extend stale metadata.
        *entry = Some(Entry {
            until: started + TTL,
            client: client.clone(),
        });
        Ok(client)
    }

    fn invalidate(&self, id: &str) {
        // Detach the slot as well as its value. An old in-flight loader may
        // finish, but can no longer refill the slot subsequent requests use.
        self.slots.invalidate(id);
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
