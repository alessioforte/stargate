//! Opt-in full-store sweep diagnostics. The production sweeper is disabled
//! only in this test process; the measured task calls the same `sweep` once
//! per second, through the same blocking pool as `run_sweeper`.
use super::*;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread;

type Interval = (u64, u64);
type Wait = (u64, u64, f64);

pub(super) struct Profile {
    origin: Instant,
    sweeps: Arc<Mutex<Vec<Interval>>>,
    waits: Arc<Mutex<Vec<Wait>>>,
    stop: Arc<AtomicBool>,
    probe: Option<thread::JoinHandle<()>>,
    sweeper: Option<tokio::task::JoinHandle<()>>,
    filled: Value,
}

fn rss_bytes() -> u64 {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    assert!(output.status.success());
    std::str::from_utf8(&output.stdout)
        .unwrap()
        .trim()
        .parse::<u64>()
        .unwrap()
        * 1024
}

/// Lifetime of the long-lived filler entries: session- and OTP-like keys in a
/// running store have deadlines, and the sweep has to skip them without
/// walking the map.
const FILLER_LONG_TTL_SECONDS: u64 = 12 * 60 * 60;
/// First lifetime of the small short-lived share; each such entry gets the
/// next value so the deadlines are spread across the workload as the
/// rate-limit and OTP buckets are in a running store.
const FILLER_SHORT_TTL_SECONDS: u64 = 10;
const FILLER_SHORT_TTL_SPREAD_SECONDS: u64 = 40;

async fn fill(store: &store::MemoryStore) -> u64 {
    let small = "s".repeat(64);
    let large = "l".repeat(1024);
    let field = "h".repeat(32);
    let mut index = 0_u64;
    loop {
        let key = store::keys::scoped(&format!("benchmark:{index}"), "fill");
        // Every filler has a deadline: 75% long simple values, 25% hashes with
        // four long-lived fields, and one in 128 hashes whose fields expire at
        // staggered short lifetimes, so some deadlines come due while the
        // workload runs without a single burst the frozen runs would see.
        let ttl = if index % 128 == 127 {
            Some(FILLER_SHORT_TTL_SECONDS + (index / 128) % FILLER_SHORT_TTL_SPREAD_SECONDS)
        } else {
            Some(FILLER_LONG_TTL_SECONDS)
        };
        let result = if index % 4 == 3 {
            let mut result = Ok(());
            for name in ["a", "b", "c", "d"] {
                result = store.hset(&key, name, &field, ttl).await.map(|_| ());
                if result.is_err() {
                    break;
                }
            }
            result
        } else {
            store
                .set(&key, if index % 4 == 2 { &large } else { &small }, ttl)
                .await
        };
        match result {
            Ok(()) => {}
            Err(store::StoreError::Full) => {
                break if store.exists(&key).await.unwrap() {
                    index
                } else {
                    index.checked_sub(1).expect("at least one filler fits")
                };
            }
            Err(error) => panic!("fill: {error}"),
        }
        index += 1;
    }
}

async fn leave_headroom(store: &store::MemoryStore, last: &mut u64, bytes: usize) {
    assert!(bytes < store.memory_limit_bytes());
    let target = store.memory_limit_bytes() - bytes;
    let mut projected = store.used_memory_bytes();
    while projected > target {
        let key = store::keys::scoped(&format!("benchmark:{last}"), "fill");
        let size = store.probe_entry_size(&key).expect("filler entry exists");
        assert!(store.delete(&key).await.unwrap());
        projected = projected
            .checked_sub(size)
            .expect("entry is included in capacity");
        *last = last
            .checked_sub(1)
            .expect("enough filler entries for headroom");
    }
    // Deletions are credited as they happen; the sweep only clears expirations
    // left in the fixture.
    store.sweep();
    assert!(store.used_memory_bytes() <= target);
}

impl Profile {
    pub(super) async fn prepare(
        client: &Client<HttpConnector, Body>,
        url: &str,
        fixtures: &Fixtures,
        gate: &Arc<Gate>,
    ) -> Self {
        let mut profile = Self {
            origin: Instant::now(),
            sweeps: Arc::default(),
            waits: Arc::default(),
            stop: Arc::new(AtomicBool::new(false)),
            probe: None,
            sweeper: None,
            filled: Value::Null,
        };
        if std::env::var("STARGATE_BENCH_FULL_STORE").as_deref() != Ok("1") {
            return profile;
        }
        assert_eq!(
            std::env::var("STARGATE_BENCH_MANUAL_SWEEP").as_deref(),
            Ok("1")
        );
        let sweep_enabled = match std::env::var("STARGATE_BENCH_SWEEP").as_deref() {
            Ok("on") => true,
            Ok("off") => false,
            _ => panic!("STARGATE_BENCH_SWEEP must be on or off"),
        };
        // Create every steady-state security and traffic key before filling.
        for scenario in &SCENARIOS {
            let credential = fixtures.credential(scenario);
            assert_eq!(
                request(client, url, scenario.path, credential.as_ref())
                    .await
                    .0,
                200
            );
            round_trips(gate, scenario, credential.as_ref()).await;
        }
        let store = use_store();
        let rss_before = rss_bytes();
        let mut last = fill(store).await;
        let full = store.used_memory_bytes();
        assert!(full > store.memory_limit_bytes() * 99 / 100);
        // Traffic keys can expire between scenarios. Leave only 64 KiB for
        // their recreation after proving the capacity refuses another entry.
        leave_headroom(store, &mut last, 64 * 1024).await;
        let stats = store.get_storage_stats();
        let mut health_request = Request::new(Body::empty());
        health_request.extensions_mut().insert(gate.clone());
        health_request.extensions_mut().insert(
            crate::api::admin::authorization::AdminAuthorization::admin_key(
                crate::api::admin::AdminPrincipal::AdminKey {
                    key_id: "benchmark-health".into(),
                },
                [crate::api::admin::authorization::Permission::HealthRead]
                    .into_iter()
                    .collect(),
            ),
        );
        let health = crate::api::admin::health::get_admin_health(health_request)
            .await
            .unwrap();
        assert_eq!(health.status(), 200);
        let health: Value =
            serde_json::from_slice(&health.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(
            health["store"]["estimatedMemoryBytes"],
            stats.estimated_memory_bytes
        );
        let rss = rss_bytes();
        profile.filled = json!({
            "sweep_enabled":sweep_enabled, "limit_bytes":store.memory_limit_bytes(),
            "refused_at_bytes":full, "health_stats":stats,
            "admin_health_store":health["store"],
            "rss_before_fill_bytes":rss_before, "rss_after_fill_bytes":rss,
            "rss_to_health_estimate":rss as f64 / stats.estimated_memory_bytes as f64,
            "rss_increment_to_health_estimate":rss.saturating_sub(rss_before) as f64 / stats.estimated_memory_bytes as f64,
            "composition":"50% simple 64-byte strings, 25% simple 1024-byte strings, 25% four-field hashes with 32-byte strings; every entry has a deadline, 1/128 of the hashes expire 10 to 49 seconds after filling, the rest in 12 hours",
        });
        profile.origin = Instant::now();
        // Separate native thread: a blocked shard must not prevent the probe
        // from sampling the next shard through Tokio scheduler starvation.
        let origin = profile.origin;
        let stop = profile.stop.clone();
        let waits = profile.waits.clone();
        let probe_keys: Vec<_> = (0..=last)
            .step_by((last as usize / 256).max(1))
            .map(|index| store::keys::scoped(&format!("benchmark:{index}"), "fill"))
            .collect();
        profile.probe = Some(thread::spawn(move || {
            let mut index = 0;
            while !stop.load(Ordering::Relaxed) {
                let begin = origin.elapsed().as_nanos() as u64;
                let wait = use_store().probe_shard_wait(&probe_keys[index % probe_keys.len()]);
                let end = origin.elapsed().as_nanos() as u64;
                waits
                    .lock()
                    .unwrap()
                    .push((begin, end, wait.as_secs_f64() * 1000.0));
                index += 1;
                thread::sleep(Duration::from_millis(1));
            }
        }));
        if sweep_enabled {
            let origin = profile.origin;
            let stop = profile.stop.clone();
            let sweeps = profile.sweeps.clone();
            profile.sweeper = Some(tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(1));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                while !stop.load(Ordering::Relaxed) {
                    ticker.tick().await;
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let sweeps = sweeps.clone();
                    tokio::task::spawn_blocking(move || {
                        let begin = origin.elapsed().as_nanos() as u64;
                        let index = {
                            let mut values = sweeps.lock().unwrap();
                            let index = values.len();
                            values.push((begin, u64::MAX));
                            index
                        };
                        use_store().sweep();
                        sweeps.lock().unwrap()[index].1 = origin.elapsed().as_nanos() as u64;
                    })
                    .await
                    .unwrap();
                }
            }));
        }
        profile
    }

    pub(super) fn now(&self) -> u64 {
        self.origin.elapsed().as_nanos() as u64
    }

    pub(super) fn origin(&self) -> Option<Instant> {
        (!self.filled.is_null()).then_some(self.origin)
    }

    pub(super) fn window(&self, begin: u64, requests: &[(u64, u64, f64)]) -> Value {
        let end = self.now();
        let sweeps: Vec<_> = self
            .sweeps
            .lock()
            .unwrap()
            .iter()
            .copied()
            .filter(|(a, b)| *a < end && *b > begin)
            .collect();
        let waits: Vec<_> = self
            .waits
            .lock()
            .unwrap()
            .iter()
            .copied()
            .filter(|(a, _, _)| *a >= begin)
            .collect();
        let overlap: Vec<_> = waits
            .iter()
            .filter(|(a, b, _)| sweeps.iter().any(|(s, e)| a < e && b > s))
            .map(|(_, _, wait)| *wait)
            .collect();
        let overlapping_requests: Vec<_> = requests
            .iter()
            .filter(|(a, b, _)| sweeps.iter().any(|(s, e)| a < e && b > s))
            .map(|(_, _, elapsed)| *elapsed)
            .collect();
        json!({"sweeps":sweeps.iter().filter(|(_,end)| *end != u64::MAX)
                .map(|(a,b)| (b-a) as f64 / 1e6).collect::<Vec<_>>(),
            "shard_probe_samples":waits.len(), "shard_wait_ms":latencies(waits.iter().map(|(_,_,w)| *w).collect()),
            "shard_probe_samples_overlapping_sweep":overlap.len(), "shard_wait_overlapping_sweep_ms":latencies(overlap),
            "requests_overlapping_sweep":overlapping_requests.len(), "request_latency_overlapping_sweep_ms":latencies(overlapping_requests)})
    }

    pub(super) async fn finish(mut self) -> Value {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(task) = self.sweeper.take() {
            task.await.unwrap();
        }
        if let Some(probe) = self.probe.take() {
            probe.join().unwrap();
        }
        let mut filled = self.filled;
        if !filled.is_null() {
            filled["sweep_intervals_ns"] = json!(*self.sweeps.lock().unwrap());
            filled["shard_wait_intervals_ns_ms"] = json!(*self.waits.lock().unwrap());
            filled["rss_after_workload_bytes"] = json!(rss_bytes());
        }
        filled
    }
}

#[tokio::test]
async fn prepared_store_retains_headroom_after_a_sweep() {
    let store = store::MemoryStore::with_config(store::memory::MemoryStoreConfig {
        max_memory_usage: 256 * 1024,
        ..Default::default()
    });
    let mut last = fill(&store).await;
    let full = store.used_memory_bytes();
    assert!(full > store.memory_limit_bytes() * 99 / 100);
    leave_headroom(&store, &mut last, 64 * 1024).await;
    let measured = store.get_storage_stats().estimated_memory_bytes;
    assert_eq!(store.used_memory_bytes(), measured);
    assert!(store.memory_limit_bytes() - measured >= 64 * 1024);
    assert!(
        store
            .exists(&store::keys::scoped("benchmark:0", "fill"))
            .await
            .unwrap()
    );
    store
        .set("traffic-headroom", &"x".repeat(60 * 1024), None)
        .await
        .unwrap();
}
