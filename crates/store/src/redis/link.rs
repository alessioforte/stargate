//! Sockets to one Redis server: opened on demand, checked for the required
//! capability, and probed before reuse once they have gone silent.

use super::sentinel::Sentinel;
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use redis::aio::MultiplexedConnection;
use redis::{AsyncConnectionConfig, RedisError, RedisResult, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::time::Instant;

/// A socket without a reply for this long is probed with `PING` before the
/// next command, and a probe unanswered for this long marks it dead. A socket
/// closed while idle (failover, server restart) thus fails a `PING`, not a
/// command whose outcome would be unknown, and a silent peer is replaced even
/// when request budgets cancel every wait for its replies.
const SILENCE: Duration = Duration::from_secs(1);

static INCOMPATIBLE_CONNECTIONS: AtomicU64 = AtomicU64::new(0);
static LAST_INCOMPATIBLE_LOG: StdMutex<Option<Instant>> = StdMutex::new(None);

/// Connections refused because the server lacks `HEXPIRE` or denies
/// `COMMAND INFO`, since the process started. Process-wide: Redis Cluster
/// opens node connections through a constructor without pool state.
pub fn incompatible_connections() -> u64 {
    INCOMPATIBLE_CONNECTIONS.load(Ordering::Relaxed)
}

/// Opens validated connections to one server.
#[derive(Clone)]
pub(super) struct Connector {
    source: Source,
    config: AsyncConnectionConfig,
    track_disconnects: bool,
}

#[derive(Clone)]
enum Source {
    Server(Arc<redis::Client>),
    Sentinel(Arc<Sentinel>),
}

impl Connector {
    pub(super) fn new(client: redis::Client, config: AsyncConnectionConfig) -> Self {
        Self {
            source: Source::Server(Arc::new(client)),
            config,
            track_disconnects: false,
        }
    }

    pub(super) fn sentinel(sentinel: Arc<Sentinel>, config: AsyncConnectionConfig) -> Self {
        Self {
            source: Source::Sentinel(sentinel),
            config,
            track_disconnects: true,
        }
    }

    /// Cluster connections already forward RESP3 disconnects to the cluster
    /// client's topology worker; other slots track their own disconnects.
    pub(super) fn with_disconnect_notifications(mut self) -> Self {
        self.track_disconnects = true;
        self
    }

    pub(super) fn with_response_timeout(&self, timeout: Duration) -> Self {
        Self {
            source: self.source.clone(),
            config: self.config.clone().set_response_timeout(Some(timeout)),
            track_disconnects: self.track_disconnects,
        }
    }

    fn is_sentinel(&self) -> bool {
        matches!(&self.source, Source::Sentinel(_))
    }

    pub(super) fn db(&self) -> i64 {
        match &self.source {
            Source::Server(client) => client.get_connection_info().redis_settings().db(),
            Source::Sentinel(sentinel) => sentinel.db(),
        }
    }

    async fn open(&self) -> RedisResult<Arc<Link>> {
        match &self.source {
            Source::Server(client) => {
                Self::open_server(client, self.config.clone(), self.track_disconnects).await
            }
            Source::Sentinel(sentinel) => sentinel.open(self.config.clone()).await,
        }
    }

    /// `config` bounds TCP, TLS and authentication on every new socket.
    pub(super) async fn open_server(
        client: &redis::Client,
        mut config: AsyncConnectionConfig,
        track_disconnects: bool,
    ) -> RedisResult<Arc<Link>> {
        let closed = Arc::new(AtomicBool::new(false));
        if track_disconnects {
            let closed = closed.clone();
            config = config.set_push_sender(move |info: redis::PushInfo| {
                if info.kind == redis::PushKind::Disconnection {
                    closed.store(true, Ordering::Release);
                }
                Ok::<(), redis::aio::SendError>(())
            });
        }
        let mut connection = client
            .get_multiplexed_async_connection_with_config(&config)
            .await?;
        require_hash_field_expiry(&mut connection).await?;
        Ok(Arc::new(Link::new(connection, closed)))
    }
}

/// Test the capability after authentication on every socket. `COMMAND INFO`
/// uses no application keys and works on both Redis and Valkey.
async fn require_hash_field_expiry(connection: &mut MultiplexedConnection) -> RedisResult<()> {
    let supported = redis::cmd("COMMAND")
        .arg("INFO")
        .arg("HEXPIRE")
        .query_async::<(Option<Value>,)>(connection)
        .await;
    match supported {
        Ok((Some(_),)) => Ok(()),
        Err(error) if error.is_io_error() => Err(error),
        result => {
            INCOMPATIBLE_CONNECTIONS.fetch_add(1, Ordering::Relaxed);
            let mut last = LAST_INCOMPATIBLE_LOG.lock().expect("Redis diagnostic lock");
            if last.is_none_or(|last| last.elapsed() >= Duration::from_secs(60)) {
                *last = Some(Instant::now());
                tracing::error!(
                    ?result,
                    "Redis capability check failed: HEXPIRE requires Redis 7.4 or Valkey 9.0 and COMMAND INFO permission"
                );
            }
            Err(RedisError::from((
                redis::ErrorKind::InvalidClientConfig,
                "HEXPIRE requires Redis 7.4 or Valkey 9.0 and COMMAND INFO permission",
            )))
        }
    }
}

/// An open socket and when it last answered.
pub(super) struct Link {
    connection: StdMutex<Option<MultiplexedConnection>>,
    invalidated: tokio::sync::watch::Sender<bool>,
    silence: StdMutex<Silence>,
    closed: Arc<AtomicBool>,
}

/// When a socket last answered and when an unanswered probe was sent.
struct Silence {
    answered: Instant,
    probe_sent: Option<Instant>,
}

#[derive(Debug, PartialEq)]
enum Health {
    Live,
    Silent,
    Dead,
}

impl Silence {
    fn at(now: Instant) -> Self {
        Self {
            answered: now,
            probe_sent: None,
        }
    }

    fn health(&self, now: Instant) -> Health {
        let since = |instant: Instant| now.saturating_duration_since(instant);
        if since(self.answered) < SILENCE {
            Health::Live
        } else if self.probe_sent.is_some_and(|sent| since(sent) >= SILENCE) {
            Health::Dead
        } else {
            Health::Silent
        }
    }

    fn probing(&mut self, now: Instant) {
        self.probe_sent.get_or_insert(now);
    }
}

impl Link {
    fn new(connection: MultiplexedConnection, closed: Arc<AtomicBool>) -> Self {
        Self {
            connection: StdMutex::new(Some(connection)),
            invalidated: tokio::sync::watch::channel(false).0,
            silence: StdMutex::new(Silence::at(Instant::now())),
            closed,
        }
    }

    fn silence(&self) -> std::sync::MutexGuard<'_, Silence> {
        self.silence.lock().expect("Redis link lock")
    }

    fn health(&self) -> Health {
        if self.closed.load(Ordering::Acquire) {
            Health::Dead
        } else {
            self.silence().health(Instant::now())
        }
    }

    fn answered(&self) {
        *self.silence() = Silence::at(Instant::now());
    }

    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.invalidated.send_replace(true);
        self.connection
            .lock()
            .expect("Redis connection lock")
            .take();
    }

    pub(super) async fn send<T>(
        &self,
        command: impl AsyncFnOnce(&mut MultiplexedConnection) -> RedisResult<T>,
    ) -> RedisResult<T> {
        let mut invalidated = self.invalidated.subscribe();
        let mut connection = self
            .connection
            .lock()
            .expect("Redis connection lock")
            .clone()
            .ok_or_else(disconnected)?;
        if *invalidated.borrow() {
            return Err(disconnected());
        }
        tokio::select! {
            biased;
            _ = invalidated.changed() => Err(disconnected()),
            result = command(&mut connection) => result,
        }
    }

    /// Cancellation leaves the probe timestamp for the next caller.
    async fn probe(&self) -> bool {
        self.silence().probing(Instant::now());
        let answered = self
            .send(async |connection| redis::cmd("PING").query_async::<()>(connection).await)
            .await
            .is_ok();
        if answered {
            self.answered();
        }
        answered
    }
}

fn disconnected() -> RedisError {
    std::io::Error::new(std::io::ErrorKind::ConnectionReset, "Redis primary changed").into()
}

/// Why a command failed, which decides whether it may be sent again.
pub(super) enum Failure {
    /// No usable socket: the command never left the client.
    Unsent(RedisError),
    /// The command was sent and no reply arrived: it may have run.
    Unanswered(RedisError),
}

impl Failure {
    pub(super) fn into_error(self) -> RedisError {
        match self {
            Self::Unsent(error) | Self::Unanswered(error) => error,
        }
    }
}

type Opening = Shared<BoxFuture<'static, RedisResult<Arc<Link>>>>;

#[derive(Default)]
enum State {
    #[default]
    Closed,
    Opening(Opening),
    Open(Arc<Link>),
}

/// One socket at a time, replaced after it drops, dies or goes silent
/// without answering a probe. Commands are never resent here.
///
/// No lock is held across an `await`: the cluster client stops polling its
/// in-flight requests while it refreshes the topology, and its refresh sends
/// `PING` through the same slots. A concurrent opening is shared, and any
/// caller awaiting it drives it.
#[derive(Default)]
pub(super) struct Slot(StdMutex<State>);

impl Slot {
    pub(super) async fn send<T>(
        &self,
        connector: &Connector,
        command: impl AsyncFnOnce(&mut MultiplexedConnection) -> RedisResult<T>,
    ) -> Result<T, Failure> {
        let link = self.usable(connector).await.map_err(Failure::Unsent)?;
        let result = link.send(command).await;
        match &result {
            Ok(_) => link.answered(),
            Err(error)
                if error.is_connection_dropped()
                    || (connector.is_sentinel()
                        && (error.is_timeout()
                            || matches!(error.code(), Some("READONLY" | "NOREPLICAS")))) =>
            {
                self.forget(&link)
            }
            Err(_) => {}
        }
        result.map_err(Failure::Unanswered)
    }

    /// Open the socket now, so an unreachable server fails before any command.
    pub(super) async fn open(&self, connector: &Connector) -> RedisResult<()> {
        self.usable(connector).await.map(drop)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().expect("Redis slot lock")
    }

    async fn usable(&self, connector: &Connector) -> RedisResult<Arc<Link>> {
        let current = match &*self.state() {
            State::Open(link) => Some(link.clone()),
            State::Closed | State::Opening(_) => None,
        };
        if let Some(link) = current {
            match link.health() {
                Health::Live => return Ok(link),
                Health::Silent if link.probe().await => return Ok(link),
                Health::Silent | Health::Dead => self.forget(&link),
            }
        }
        self.opened(connector).await
    }

    async fn opened(&self, connector: &Connector) -> RedisResult<Arc<Link>> {
        let opening = match &mut *self.state() {
            State::Open(link) => return Ok(link.clone()),
            State::Opening(opening) => opening.clone(),
            state @ State::Closed => {
                let connector = connector.clone();
                let opening = async move { connector.open().await }.boxed().shared();
                *state = State::Opening(opening.clone());
                opening
            }
        };
        let result = opening.clone().await;
        let mut state = self.state();
        if matches!(&*state, State::Opening(current) if current.ptr_eq(&opening)) {
            *state = match &result {
                Ok(link) => State::Open(link.clone()),
                Err(_) => State::Closed,
            };
        }
        result
    }

    fn forget(&self, link: &Arc<Link>) {
        let mut state = self.state();
        if matches!(&*state, State::Open(active) if Arc::ptr_eq(active, link)) {
            link.close();
            *state = State::Closed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_socket_is_probed_then_dead_while_the_probe_stays_unanswered() {
        let start = Instant::now();
        let mut silence = Silence::at(start);
        assert_eq!(silence.health(start + SILENCE / 2), Health::Live);
        assert_eq!(silence.health(start + SILENCE), Health::Silent);

        silence.probing(start + SILENCE);
        silence.probing(start + SILENCE * 3 / 2);
        assert_eq!(
            silence.health(start + SILENCE * 3 / 2),
            Health::Silent,
            "probes share the first send time"
        );
        assert_eq!(silence.health(start + SILENCE * 2), Health::Dead);

        silence = Silence::at(start + SILENCE * 2);
        assert_eq!(
            silence.health(start + SILENCE * 2),
            Health::Live,
            "a reply clears the probe"
        );
    }
}
