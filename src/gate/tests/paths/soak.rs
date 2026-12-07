//! RSS under sustained traffic, followed by reduced traffic and an idle period.
//! The short baseline above owns the exact latency samples. Sustained workers
//! retain only counts, so the load generator cannot grow RSS with every request.
use super::*;
use std::io::Write;

fn rss_bytes() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("Linux process status");
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .expect("VmRSS")
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap()
        * 1024
}

async fn phase(
    name: &str,
    duration: Duration,
    concurrency: usize,
    client: &Client<HttpConnector, Body>,
    url: &str,
    fixtures: &Fixtures,
    log: &mut std::fs::File,
) -> Value {
    let scenarios: Vec<_> = SCENARIOS.iter().filter(|s| selected(s)).collect();
    assert_eq!(scenarios.len(), SCENARIOS.len(), "soak requires every path");
    let started = Instant::now();
    let deadline = started + duration;
    let mut tasks = JoinSet::new();
    for _ in 0..concurrency {
        let client = client.clone();
        let url = url.to_owned();
        let credentials: Vec<_> = scenarios.iter().map(|s| fixtures.credential(s)).collect();
        tasks.spawn(async move {
            let mut counts = [0_u64; SCENARIOS.len()];
            while Instant::now() < deadline {
                // Rotate every five seconds while keeping the clients active
                // across path boundaries, with the same sixteen-client load.
                let index = (started.elapsed().as_secs() / 5) as usize % SCENARIOS.len();
                let status = request(
                    &client,
                    &url,
                    SCENARIOS[index].path,
                    credentials[index].as_ref(),
                )
                .await
                .0;
                assert_eq!(status, 200, "{} sustained traffic", SCENARIOS[index].name);
                counts[index] += 1;
            }
            counts
        });
    }
    let mut samples = Vec::new();
    let mut counts = [0_u64; SCENARIOS.len()];
    loop {
        let sample = json!({
            "phase": name,
            "seconds": started.elapsed().as_secs_f64(),
            "rss_bytes": rss_bytes(),
        });
        writeln!(log, "{sample}").unwrap();
        log.flush().unwrap();
        samples.push(sample);
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::select! {
            result = tasks.join_next(), if !tasks.is_empty() => {
                for (total, count) in counts.iter_mut().zip(result.unwrap().unwrap()) {
                    *total += count;
                }
            }
            () = tokio::time::sleep(remaining.min(Duration::from_secs(30))) => {}
        }
    }
    while let Some(result) = tasks.join_next().await {
        for (total, count) in counts.iter_mut().zip(result.unwrap()) {
            *total += count;
        }
    }
    json!({
        "phase": name,
        "seconds": started.elapsed().as_secs_f64(),
        "workers": concurrency,
        "successful_by_path": SCENARIOS.iter().zip(counts)
            .map(|(s, n)| (s.name, n)).collect::<BTreeMap<_, _>>(),
        "rss_samples": samples,
    })
}

pub(super) async fn run(
    client: &Client<HttpConnector, Body>,
    url: &str,
    fixtures: &Fixtures,
) -> Option<Value> {
    let seconds = match std::env::var("STARGATE_BENCH_SOAK_SECONDS") {
        Ok(value) => value.parse::<u64>().expect("positive soak duration"),
        Err(std::env::VarError::NotPresent) => return None,
        Err(error) => panic!("soak duration: {error}"),
    };
    if !cfg!(target_os = "linux") {
        panic!("RSS soak requires Linux");
    }
    assert!(seconds >= 3600, "at least one hour of sustained traffic");
    assert!(
        session_jwt::jwt_config().access_exp.as_seconds_f64() > seconds as f64 + 1800.0,
        "credentials must cover the whole workload, including reduced traffic"
    );
    assert_eq!(workers(), 16, "use the baseline concurrency");
    assert!(std::env::var_os("STARGATE_BENCH_FULL_STORE").is_none());
    let path = std::env::var("STARGATE_BENCH_RSS_OUTPUT").expect("persistent RSS log path");
    let mut log = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap();
    let mut phases = Vec::new();
    for (name, duration, concurrency) in [
        ("sustained", seconds, workers()),
        ("reduced", 600, 1),
        ("idle", 300, 0),
    ] {
        phases.push(
            phase(
                name,
                Duration::from_secs(duration),
                concurrency,
                client,
                url,
                fixtures,
                &mut log,
            )
            .await,
        );
    }
    Some(json!({"scope": "client and gateway in the same process", "phases": phases}))
}
