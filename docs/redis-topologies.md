# Redis topologies

The cluster profile keeps sessions, token revocations, OAuth state, account-flow
state, traffic limits and the audit stream in Redis 7.4+ or Valkey 9.0+.
`REDIS_MODE` selects how Stargate reaches it:

| `REDIS_MODE` | `REDIS_URL` | Use |
| --- | --- | --- |
| `standalone` (default) | One endpoint | A single primary, or one stable endpoint in front of the current primary (a managed service, an operator-managed Service). |
| `cluster` | Seed nodes, comma-separated | Redis Cluster or a Valkey cluster. |
| `sentinel` | Redis connection template (address discovered through Sentinel) | A primary monitored by Redis Sentinel. |

Any other value stops startup with an error naming `REDIS_MODE`. The store,
the traffic limiters and the audit relay share one pool in every mode. `REDIS_USERNAME`, `REDIS_PASSWORD`, `REDIS_CA_FILE`,
`REDIS_KEY_PREFIX` and the time budgets below apply to every mode.

## Redis Cluster

```text
REDIS_MODE=cluster
REDIS_URL=rediss://redis-0.redis:6379,rediss://redis-1.redis:6379,rediss://redis-2.redis:6379
```

- **Seeds.** Any reachable seed discovers the topology. List several, so that a
  replica starting while one node is down still connects; a managed cluster's
  configuration endpoint works as a single seed. Every seed uses the same
  scheme: with `REDIS_CA_FILE`, each must be `rediss://`. Seeds that carry
  credentials in the URL must all carry the same ones.
- **Routing.** Each command goes to the master that owns its key's slot, reads
  included. The key schema keeps every set of keys used together in one slot
  ([Redis Cluster rules](redis-keys.md#redis-cluster-rules)). Only database 0
  exists in a cluster.
- **Topology changes.** The client follows `MOVED`, `ASK`, `TRYAGAIN`,
  `CLUSTERDOWN` and `READONLY`, waiting 10–250 ms between attempts. A command
  is sent again only when it never left Stargate or the server refused it.
  When a socket closes or times out after a command was sent, the command may
  have run, so it is not resent: a limiter charge or a compare-and-set never
  runs twice. The request then fails like any store error (traffic checks
  follow `on_store_error`, security state returns `503`).
- **Connections.** Each of the `REDIS_POOL_SIZE` pool entries keeps one socket
  per node, replicas included; replica confirmation adds one more entry. Every
  socket passes the `COMMAND INFO HEXPIRE` capability check.
- **TLS.** Nodes must announce addresses that Stargate reaches and that their
  certificates name. With IP addresses in the certificates the defaults work;
  otherwise set `cluster-announce-hostname` and
  `cluster-preferred-endpoint-type hostname` on the nodes.
- **ACL.** The [ACL in the key reference](redis-keys.md#acl) also covers the
  commands the cluster client issues on every node: `CLUSTER SLOTS`, `PING`
  and `SCRIPT LOAD`.
- **Replica confirmation.** With `REDIS_WAIT_REPLICAS`, `WAIT` runs on the
  master that received the write, so the count applies per shard.
- **Audit stream.** `AUDIT_REDIS_STREAM` is one key and lives on one shard.

### Failover

When a master fails, requests whose keys live in its slots fail as documented in
[Health and readiness probes](health-probes.md) until the cluster promotes a
replica, after `cluster-node-timeout` and an election. Other shards keep
serving, except while the cluster reports `CLUSTERDOWN` for missing slot
coverage. Once the new master accepts writes, Stargate routes to it without a
restart, and the old master rejoins as a replica when it returns. The
[failure bench](redis-failure-bench.md) measures both a crashed master and one
that stops answering without closing its sockets.

How quickly a Stargate process follows the promotion depends on how the master
failed. A crashed master closes its sockets, and every process routes to the
new master within a few hundred milliseconds of the promotion. A master that
stops answering, after a host or network loss, keeps its sockets open; a
process abandons such a socket after up to two seconds without replies (see
[Connection timeouts and budgets](#connection-timeouts-and-budgets)). A process
with steady traffic does this during the outage and recovers within the same
few hundred milliseconds. A process with almost no traffic starts with its
first request after the promotion; the socket has usually already been silent
for the two-second bound, so it is replaced at once and the recorded recovery
is a few hundred milliseconds
([recorded results](redis-failure-bench.md#cluster-failover)).

Each Cluster pool entry follows the topology on its own. A process under load
can therefore still answer a documented `503` for about two seconds after its
first success, while the remaining entries replace their silent sockets; the
five-second recovery bound covers that window, and no other failure is
accepted.

Replication is asynchronous. A session or revocation that reached the replica
survives the promotion; a write acknowledged by the master alone can be lost.
`REDIS_WAIT_REPLICAS` confirms logout, revocations and the removal of a revoked
API key's cached subject before the request returns. Standalone revocations have
an explicit, bounded reconnect exception for idempotent operations; see
[Revocation retries and replica confirmation](redis-keys.md#revocation-retries-and-replica-confirmation).
The Cluster client's routing and retry policy is unchanged.

## Redis Sentinel

```text
REDIS_MODE=sentinel
REDIS_SENTINEL_URLS=rediss://sentinel-a:26379,rediss://sentinel-b:26379,rediss://sentinel-c:26379
REDIS_SENTINEL_MASTER=sessions
REDIS_SENTINEL_USERNAME=discovery
REDIS_SENTINEL_PASSWORD=sentinel-secret
REDIS_SENTINEL_CA_FILE=/etc/stargate/sentinel-ca.pem
REDIS_URL=rediss://unused:6379/0
REDIS_USERNAME=stargate
REDIS_PASSWORD=redis-secret
REDIS_CA_FILE=/etc/stargate/redis-ca.pem
```

`REDIS_SENTINEL_URLS` and a nonempty `REDIS_SENTINEL_MASTER` are required.
Each Sentinel URL must use database 0. Credentials can be in those URLs or in
`REDIS_SENTINEL_USERNAME` / `REDIS_SENTINEL_PASSWORD`, never both. Sentinel
credentials are independent of the Redis credentials. Public CA roots are used
unless `REDIS_SENTINEL_CA_FILE` supplies a private PEM bundle; that setting
requires every Sentinel URL to use `rediss://`. Certificate verification cannot
be disabled on either connection.

In this mode `REDIS_URL` supplies the Redis database, credentials and TLS policy;
its host and port are replaced by the address Sentinel reports. The placeholder
host is never contacted. Set `rediss://` to require TLS on every discovered
primary, including after failover. Sentinel must report reachable addresses
named in the Redis certificates (IP SANs for IP addresses). Configure Sentinel's
hostname resolution and announcement when DNS names are needed. Redis and
Sentinel may use different CAs and TLS modes.

Stargate follows the [Sentinel client specification](https://redis.io/docs/latest/develop/reference/sentinel-clients/):
every socket opening resolves `SENTINEL get-master-addr-by-name`, tries the last
responsive Sentinel first, and verifies the discovered server with `ROLE` before
sending application commands. An unreachable Sentinel or an unknown service
moves discovery to the next seed. While opening a primary, Stargate polls the
Sentinels independently about every 50ms and abandons that opening if another
address is announced. A failed address is tried only once per discovery pass,
even when several Sentinels announce it. A stale replica is rejected and
discovery repeats after a short wait. The Redis user needs `ROLE` in addition to the
[store ACL](redis-keys.md#acl); the Sentinel user needs connection setup commands
(`AUTH` / `HELLO`, `CLIENT SETINFO`), `SENTINEL get-master-addr-by-name`
and `SENTINEL master` (for the configuration epoch).

A dropped, timed-out, `READONLY` or `NOREPLICAS` socket is discarded and its replacement
resolves through Sentinel again. Discovering a changed primary closes every
socket to the previous primary, including the confirmation socket. `WAIT` still
runs on the socket that wrote the revocation. Explicitly idempotent revocations
and rebuilt confirmed transactions inherit the standalone reconnect retry; the
replacement socket resolves through Sentinel, so a retry after a failover reaches
the promoted primary, never the old one. Other commands with lost replies and
pipelines that may have partly executed are returned as store failures and are
never replayed automatically.

Redis replication remains asynchronous and Sentinel failover requires a quorum.
A primary isolated from Sentinels and replicas but still reachable by Stargate
is abandoned even while its sockets keep answering. Once the pool is first
used, one shared monitor polls every configured Sentinel independently every
500ms, with the Sentinel credentials and TLS settings. Each seed keeps one
connection across polls, discarding it on an error or timeout and reconnecting
on the next tick. Each poll resolves the address and checks its `SENTINEL master`
configuration epoch; a lone older epoch cannot restore the previous primary,
even when it still reports `ROLE master`.
A newer announcement immediately invalidates all old-primary sockets, including
idle and confirmation sockets, before attempting to open the replacement.
Polling recovers missed changes without depending on Pub/Sub delivery.

If Sentinel configuration is lost (for example after recreating its pods without
persistent state), the monitor can adopt a lower epoch after a sustained
confirmation. In every 500ms monitor round for five seconds, more than half of
the configured Sentinels must reply with lower epochs, no reply may have an
equal or higher epoch, and every such round must select the same lower
announcement.
Five seconds exceeds the two-second Sentinel HELLO period, so a majority that is
still propagating a promotion cannot undo it. Any equal or higher reply, or a
round without that majority, restarts the wait; missing or unknown seeds supply
no vote. After confirmation Stargate adopts the highest of the lower epochs and
still verifies `ROLE` before using a new data socket. Discovery never lowers the
epoch on its own: it waits for the monitor's decision, so a lagging minority
does not make each opening query every seed. Until the monitor confirms, the
existing sockets and epoch stay in place; after a socket is lost, discovery
fails for about five seconds until the condition has held long enough.
Replies already in flight before a confirmed reset cannot restore the retired
epoch.

This rule protects against a stale minority but cannot distinguish a genuine
reset from a reachable stale majority while the Sentinel with the latest
configuration stays unreachable. Such a majority can restore an isolated server
that still reports `ROLE master` only after the condition has held without
interruption for the full confirmation period; a brief lag during failover
propagation does not qualify. Keep Sentinel configurations persistent and retain
the Redis replica write limits and revocation confirmations described below to
limit this residual partition risk.

With the default 250ms connect timeout, no new command is dispatched through the
old primary later than **750ms after the first announcement**, provided at least
one configured Sentinel reports the new configuration and completes a poll
within that timeout. The entire poll (connect, authentication and all replies)
shares that timeout. More generally the bound is `max(500ms, T) + T`, where `T`
is `REDIS_CONNECT_TIMEOUT_MS`. Commands already sent before invalidation have an
unknown outcome and follow the existing retry rules. This bound does not include
opening the new primary; traffic recovery is checked separately below. If every
updated Sentinel is unreachable, there is no bounded discovery guarantee.

Before the promotion is announced and detected, the isolated old primary may
still serve stale reads and accept writes that are discarded on resynchronization.
Configure `min-replicas-to-write` / `min-replicas-max-lag` on Redis servers to
reject writes without healthy replicas, and set `REDIS_WAIT_REPLICAS` with
`REDIS_WAIT_FAIL_ON_TIMEOUT=true` so unconfirmed revocations return `503`.
`NOREPLICAS` triggers rediscovery but does not by itself authorize replaying a
command or a partly executed pipeline.

Readiness stays independent of Redis. During discovery failures, traffic checks
follow `on_store_error` and security state fails closed with `503`, as for the
other topologies. The [failure bench](redis-failure-bench.md) includes primary
crash, silent-primary and isolated-primary scenarios on one primary, two replicas and three
Sentinels. These scenarios verify session retention, confirmed logout, traffic budgets,
recovery after the first Sentinel announcement of the new primary, and that
Stargate leaves no connections or write attempts on the returning old primary.
Sentinel can announce a promotion later than the new primary starts accepting
writes. The bench records both instants and measures Sentinel recovery from
the first announcement: the first traffic check within one second, and every
endpoint within five seconds. Standalone and Cluster use the first accepted
write as their reference.

## Connection timeouts and budgets

| Setting | Default | Bounds |
| --- | --- | --- |
| `REDIS_CONNECT_TIMEOUT_MS` | 250 | Opening one connection: TCP, TLS and authentication. Every Cluster node, Sentinel and discovered primary connection; also the entire Sentinel poll. |
| Response timeout | 5 s | Waiting for one reply. Also bounds Cluster command retries and Sentinel discovery. |
| `ingress.timeout` | 250 ms | All traffic checks of one request ([config](config-v1.md)). |
| `REDIS_SECURITY_TIMEOUT_MS` | 1000 | All security-state commands of one request, ingress included. |

`REDIS_CONNECT_TIMEOUT_MS` must be a positive integer; zero or any other value
stops startup with an error naming the variable. The request budgets include
any connection opened for the request, so a connection opened inside a traffic
check gets at most what remains of `ingress.timeout`. Work without a request
budget (the audit relay, bulk revocations, replica confirmation) waits up to
the connect timeout. Opening a TLS connection takes three or four round trips:
raise the value for a distant endpoint, and keep it at or below the request
budgets so that a check waiting on an unreachable server still answers within
its budget.

Pool sockets open on demand, using RESP3 disconnect notifications to replace
closed idle sockets before their next command. A socket that has received no
reply for one second is probed with `PING` before its next command and replaced when the probe fails
or stays unanswered for another second. A socket closed while idle by a
failover, a restart or a load balancer is replaced without failing a command.
A server that stops answering without closing its sockets, after a host or
network loss, is abandoned even when request budgets cancel every wait for its
replies. A socket lost while a command is in flight fails that command; only
explicitly idempotent standalone or Sentinel revocations and the reads in their revocation
scope get the single reconnect attempt described in the key guide.
