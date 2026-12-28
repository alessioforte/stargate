# Redis state keys

Every key Stargate writes to Redis or to the edge in-memory store follows one
schema:

```text
[REDIS_KEY_PREFIX]stargate:v1:{<entity>}:<name>[:<qualifier>...]
```

- **Namespace and version** — `stargate:v1:`. The version is part of every
  key, so a schema change starts from empty sessions and counters instead of
  reading incompatible state. This schema is the first version: deploying it
  leaves the older unnamespaced keys unread, so every user signs in again and
  limit counters restart from zero. No migration is needed; the old keys
  expire on their own TTL or can be deleted with the previous ACL pattern.
- **Entity hash tag** — `{<entity>}`. Redis Cluster assigns a slot from the
  first `{...}` pair. All keys used together in one command, Lua script or
  transaction carry the same tag, so they land in the same slot and never
  produce `CROSSSLOT` or `non local key`.
- **Name and qualifiers** — what the key stores. A qualifier may contain
  separators and limit names; it never contains braces.

`REDIS_KEY_PREFIX` (default empty) is the operator's literal prefix, applied
before the schema root. Use it to share one Redis instance between
deployments; changing it hides all state of the previous namespace. It must not
contain `{` or `}`: Redis hashes the first brace pair of the physical key, so a
prefix such as `{stargate}:` would put every key in one Cluster slot. Startup
rejects such a prefix.

The tag is built from generated identifiers (ULIDs, digests) or a client
network. Free-form values are hashed with SHA-256: emails, login identifiers and
OTP subjects never appear in a key or a tag.

`<net>` below is the client network the receiving listener counts: the IPv4
address, or the IPv6 address truncated to the listener's prefix
(`IPV6_PREFIX`, `LISTENER_<NAME>_IPV6_PREFIX`, default 64), written as
`2001:db8:1:2::/64`. With prefix 128 it is the IPv6 address itself. An
IPv4-mapped address (`::ffff:203.0.113.7`) counts as its IPv4 form.

## Keys

| Key | Stores | TTL |
|:--|:--|:--|
| `{s:<sid>}:subject` | Signed-in subject of a session | refresh-token TTL |
| `{s:<sid>}:refresh` | Current native refresh-token `jti` | refresh-token TTL |
| `{s:<sid>}:session` | Session record: owner, org, times, linked clients, `amr`, login generation | refresh-token TTL |
| `{u:<user_id>}:sessions` | The user's session index (sid → org, expiry) | per-field TTL |
| `{s:<sid>}:revoked:<jti>` | A revoked JWT `jti` bound to this session | token expiry |
| `{j:<jti>}:revoked` | A revoked sessionless JWT `jti` | token expiry |
| `{k:<key hash>}:subject` | Cached API-key subject | 300 s |
| `{c:<code hash>}:code` | Pending or redeemed authorization code | code TTL |
| `{f:<family id>}:refresh` | Rotating OAuth refresh-token family | refresh-token TTL |
| `{i:<id>}:authorize` | Parked authorization request | 10 min |
| `{i:<id>}:logout` | Parked RP-initiated logout request | 10 min |
| `{o:<state>}:state` | Social sign-in state consumed with `GETDEL` | 5 min |
| `{a:<client id>}:assertion:<jti hash>` | Accepted `private_key_jwt` assertion | assertion expiry |
| `{otp:<challenge>}:passwordless` | Passwordless email login challenge, with the login generation it must confirm | OTP TTL |
| `{otp:<challenge>}:login` | MFA challenge of a pending login | OTP TTL |
| `{u:<user_id>}:mfa:<challenge>` | Authenticated MFA challenge | OTP TTL |
| `{s:<sid>}:mfa:<purpose>` | Step-up marker verified in a session | step-up TTL |
| `{u:<user_id>}:otp-request` | MFA code requests of one user (login MFA and step-up, across networks) | 5 min |
| `{ip:<net>}:otp-request` | Passwordless OTP requests from one client network | 5 min |
| `{otp:<subject hash>}:requests:<net>` | Passwordless OTP requests for one subject and client network | 5 min |
| `{pr:<token hash>}:password-reset` | Pending password reset, keyed by the link token's hash | 1 h |
| `{em:<email hash>}:password-reset` | Address → current password-reset token hash | 1 h |
| `{v:<token hash>}:verification` | Pending signup email verification, keyed by the link token's hash | 1 h |
| `{em:<email hash>}:verification-lookup` | Address → current signup verification token hash | 1 h |
| `{em:<email hash>}:email:<flow>` | Per-recipient email throttle | 1 h |
| `{ip:<net>}:login-attempts` | Reserved password attempts from one client network | 5 min from the first reservation |
| `{u:<user_id>}:login-attempts:<net>` | Reserved password attempts against a user from one client network | 5 min from the first reservation |
| `{id:<identifier hash>}:login-attempts:<net>` | Reserved password attempts for an unknown identifier from one client network | 5 min from the first reservation |
| `{u:<user_id>}:login-generation` | Full-revocation fence for password, passwordless, social and organization-switch sessions | persistent for a live account; expires after the longest in-flight challenge once the user is deleted; replaced on every full revocation |
| `{u:<user_id>}:login-known` | Recognized client networks of completed password logins (network → deadline) | per-field TTL, 30 days renewed on completed password login |
| `{u:<user_id>}:login-attempts` | Account-wide password attempts and backoff timestamp | 5 min from the last reservation |
| `{id:<identifier hash>}:login-attempts` | Password attempts and backoff for an unknown identifier across addresses | 5 min from the last reservation |
| `{dev:<device_id>}:login-attempts` | Password attempts from one browser that completed a login (device cookie) | 5 min from the first reservation |
| `{ip:<net>}:ingress:<plane>` | Ingress allowance of a client network on one plane (`gateway`, `identity`, `admin`) | limiter |
| `{sub:<subject>}:rate` / `:quota` | Subject rate limit and short quota buckets (second, minute, hour) | limiter |
| `{org:<org_id>}:rate` / `:quota` | Organization rate limit and short quota buckets | limiter |
| `{ip:<net>}:org-rate` / `:org-quota` | Organization limits charged to the client network | limiter |
| `{org:<org_id>}:limit-overrides` | Cached named-limit overrides of an org | 60 s |
| `{admin:<user|key>:<id>}:requests` | An admin principal's own bucket | limiter |

The named-limiter suffix is appended by `crates/lim`: `Limiter::check` turns the
key above into `<key>:<limiter name>`, after the tag, so two named limits never
share state and the key keeps its slot. The token-bucket strategy declares two
keys, `<key>:tokens` and `<key>:time`; both keep the tag. The short quota
tracker keeps the window marker and the counter as fields of one hash key.
Calendar-window quotas (day and longer) keep their balance in SQL instead and
never touch a Redis key.

Client networks may be IPv6 (`{ip:2001:db8:1:2::/64}:ingress:gateway`): the
colons and the slash belong to the tag and do not change slot selection. When a
rate-limit policy charges an anonymous gateway request, its subject is the
client network too (`{sub:<net>}:rate`).

No key lists every session. A session's subject, refresh rotation and record
share its `{s:<sid>}` tag and change together: registration, renewal, record
updates, subject publication and revocation are each one Lua script in that
slot, and every write after registration requires the state it read, so a
revoked session never reappears. The user's index names the user's sessions
under `{u:<user_id>}`, another slot, and changes in its own command: a session
is indexed before any token names it, renewal extends the entry before the
session, and revocation removes the entry last. An entry can outlive its
session; a usable session always has one. Listings enumerate users from SQL
and read their indexes, one entity per command, so they work unchanged on Redis
Cluster.

Gateway verification reads the subject only while the token's revocation key is
absent, with a single Lua script in the session's slot. The OAuth path also reads
the live session record. There is no local identity cache: revocation and logout
are effective on the next verification. A token without a session keeps its own
`{j:<jti>}:revoked` key. Every replica must use the same revocation-key layout.
Redeemed authorization-code records retain the access token's session ID, so a
code replay writes the revocation marker in the same slot that verification reads.

The [password login guard](config-v1.md#password-login-guard) reserves each
bucket with a single-key atomic update. The source and account keys can occupy
different slots, so a later denial refunds earlier reservations for that
request. A live `login-known` field lets that account/network pair skip the
account-wide backoff bucket. Both network-related buckets are always enforced
for attempts without a valid device cookie.
Deleting the `login-known` hash forgets every recognized network of the account
in one command, with no `SCAN` or per-network index.

A browser that presents a valid device cookie charges only
`{dev:<device_id>}:login-attempts`, a fixed five-minute window of five failures;
that key occupies its own slot and needs no other entity. A browser whose window
is spent falls back to the shared buckets in the same request. The device cookie
itself is signed state in the browser, not a store key, and the login generation
it carries retires it after a password reset or full revocation.

Password login reads `login-generation` before loading its SQL credential and
checks it again after Argon2. Pending MFA carries that value. After indexing and
reconciling its new session, login compares the generation and writes its
`login-known` field in one transaction. A mismatch rejects the login with invalid
credentials and deletes the unconfirmed session. Full revocation replaces the
generation and deletes `login-known` atomically, before reading the session index;
it also covers password reset/change and expired-password completion. Thus a
revocation either finds the session or prevents its confirmation, and a delayed
login cannot restore a forgotten network. Missing generation means no prior full
revocation.

Every session record keeps the generation it was confirmed with; an
organization switch inherits it from the old session and compares the new session
against it, so a revocation that advances the marker after the old session was
confirmed still fences the switch. Passwordless challenges read the marker when the
background task stores them, before the code can be verified, and social callbacks
read it once the provider returns the account. After indexing and reconciling their
new session, these paths compare the generation without writing `login-known`; a
mismatch deletes the unconfirmed session. A refresh or OAuth refresh only extends an
existing session and fails once its record is gone, so it needs no separate fence.

For a live account the marker has no expiry: expiring it could make an arbitrarily
delayed login appear current again. Never clear it during ordinary state cleanup.
When a user is deleted, the `store_cleanup` intent that revokes their sessions
writes the generation with a lifetime longer than the longest in-flight
authentication (an email OTP challenge or a social state, plus a margin), so the
marker expires only after every login that read the old value can have ended.
Generation reads and confirmation are security state operations and fail closed
when the store is unavailable. The in-memory backend admits a revocation marker
even at its memory limit, like JWT revocations.

## Redis Cluster rules

- A command, Lua script or transaction may only touch keys with the same tag.
  The schema makes every co-accessed set share one tag by construction.
- Lua scripts declare **all** keys they touch in `KEYS`; the token bucket
  receives both of its keys, and the short quota tracker derives no key inside the
  script.
- A store transaction (`store::Transaction`) runs as one Lua script; one that
  spans two tags is rejected before it is sent.
- Batch store operations split their work by tag and send one pipeline per
  slot. `RedisStore::batch_get`, `batch_set`, `batch_delete` and `batch_exists`
  remain one round trip when their keys belong to one entity.
- Audit streams are the exception: `AUDIT_REDIS_STREAM` (default `audit.raw`)
  is an external contract, explicitly named and deliberately outside the
  namespaced keyspace.
- With `REDIS_MODE=cluster` the client sends each command, script or pipeline
  to the master of its slot and rejects a pipeline that spans two slots before
  sending it. See [Redis topologies](redis-topologies.md).

## Memory policy

Run Redis with `maxmemory` set and `maxmemory-policy noeviction`. Stargate sets
an expiry on most security state (sessions, JWT revocations, OAuth state, counters),
so the `volatile-*` policies can evict it as well as the `allkeys-*` ones.
Evicting a session signs its user out. Evicting a revocation
(`{s:<sid>}:revoked:<jti>` or `{j:<jti>}:revoked`) makes the revoked token valid
again until the token's own expiry. Evicting a persistent `login-generation`
marker can let an old, paused password login confirm after a revocation;
evicting a login-guard counter resets a brute-force budget. Redis itself starts
with `noeviction` and no bound (`maxmemory 0`), and many managed services start
with `volatile-lru`, so set both explicitly.

With `noeviction` a full Redis refuses writes that need memory. New sign-ins,
OTP and MFA challenges and OAuth state fail closed with
`503 auth.state_unavailable`, traffic limits follow their `on_store_error`
policy, and existing sessions stay readable until memory frees; the `memory-full`
scenario of the [Redis failure bench](redis-failure-bench.md) checks this. The
edge in-memory store applies the same policy at `STORE_MAX_MEMORY_MB` (see
[Ingress admission](config-v1.md#ingress-admission)).

## ACL

Restrict the Redis user to the schema root (and the audit stream):

```text
ACL SETUSER stargate reset on nopass ~stargate:v1:* ~audit.raw +@all -@admin -@dangerous
```

With `REDIS_KEY_PREFIX=tenant:` the pattern becomes `~tenant:stargate:v1:*`.
Redis glob patterns match the whole physical key; `{` and `}` are ordinary
characters there. In a cluster, set the same user on every node. Audit stream
keys are explicit and independent of `REDIS_KEY_PREFIX`.

To grant commands one by one instead, replace `+@all -@admin -@dangerous` with
every command of the cases that apply, writing a subcommand as `+script|load`.
Redis also checks the commands a Lua script calls, so the list includes them.
The last row is for the separate user of the Sentinel servers.

| Case | Commands |
|:--|:--|
| Always: connection | `HELLO`, `AUTH`, `CLIENT SETINFO`, `COMMAND INFO`, `PING`; `SELECT` when `REDIS_URL` names a database other than 0 |
| Always: state and limits | `GET`, `SET`, `SETEX`, `GETDEL`, `MGET`, `DEL`, `EXISTS`, `EXPIRE`, `TYPE`, `INCRBY`, `DECRBY`, `HGET`, `HSET`, `HDEL`, `HEXISTS`, `HGETALL`, `HKEYS`, `HVALS`, `HLEN`, `HEXPIRE`, `TIME` |
| Always: scripts | `EVALSHA`, `SCRIPT LOAD`, `EVAL` |
| Audit relay (`AUDIT_RELAY_ENABLED`, on by default) | `XADD`, `XLEN`; with `AUDIT_STREAM_CONSUMER_GROUPS` also `XINFO GROUPS`, `XPENDING`, `XRANGE`, `XTRIM` |
| Redis Cluster (`REDIS_MODE=cluster`) | `CLUSTER SLOTS`, `ASKING` |
| Redis Sentinel (`REDIS_MODE=sentinel`) | `ROLE` |
| Replica confirmation (`REDIS_WAIT_REPLICAS` above 0) | `WAIT` |
| Archive acknowledgements (`AUDIT_ACK_STREAM`) | `XGROUP CREATE`, `XREADGROUP`, `XAUTOCLAIM`, `XACK` |
| Sentinel servers: the user in `REDIS_SENTINEL_USERNAME` | `HELLO`, `AUTH`, `CLIENT SETINFO`, `SENTINEL get-master-addr-by-name`, `SENTINEL master` |

`EVAL` carries every confirmed deletion and transaction, such as logout and
session revocation, whether or not replicas are confirmed. `COMMAND INFO`
verifies `HEXPIRE` support on each connection. `ROLE` belongs to `@admin` and
`@dangerous`: with Sentinel, add `+role` after the two exclusions above.

The user of the Sentinel servers needs only the commands in its row and no key
pattern. The two `SENTINEL` subcommands find the primary and read its
configuration epoch. See [Redis Sentinel](redis-topologies.md#redis-sentinel).

With archive acknowledgements enabled, also give Stargate access to its exact
`AUDIT_ACK_STREAM` key, normally `~audit.acks.stargate`. The archive's separate
user needs `XADD` on that stream. See
[Archive acknowledgements](audit-events.md#archive-acknowledgements).

## Revocation retries and replica confirmation

On standalone and Sentinel Redis, an idempotent revocation gets one reconnect attempt when
its socket drops, including when Redis executed the write but its reply was
lost. This covers `delete_confirmed` and `commit_confirmed` transactions
containing only unconditional deletions, with or without
`REDIS_WAIT_REPLICAS`. The explicit `commit_confirmed_rebuilt` API additionally
accepts a constructor for an atomic transaction. Every permitted attempt through
this API reconstructs the operation and its optional write + WAIT pipeline; it
never replays the bytes already sent. In particular, login invalidation generates
a fresh generation on each construction. Replaying an old generation after a
concurrent invalidation could make an earlier login's final comparison pass.
The constructor is the caller's explicit promise that another complete execution
is safe. Transactions with requirements are rejected before dispatch. Arbitrary
pipelines that can apply only in part are not supported. Other transactions, CAS, counters and consuming reads
(`GETDEL`) are never retried after a lost reply. Redis Cluster retains its own
routing and retry policy.

Session revocation scopes `with_revocation_retries` around its registry work.
Within that scope only `GET`, `EXISTS`, `HKEYS`, `HGETALL` and unconditional
hash-field cleanup may reconnect once on the ordinary pool. The scope does not
make arbitrary writes retryable. Both attempts use the original request's
remaining security-state budget; bulk revocations and replica confirmation keep
their existing timeout policies. A timeout or a server error is returned without another attempt.

When confirmation is enabled, each attempt sends the whole write and `WAIT`
in one plain pipeline on the dedicated socket. A new socket's replication
offset cannot confirm a write sent on the old socket. Therefore a deletion
that finds nothing still performs a temporary write and deletion inside Lua,
forcing propagation before `WAIT`. No temporary value is visible outside the
script. A replica
shortfall is returned as `503 auth.state_unavailable` when configured to fail;
it is never converted into success by reconnecting and issuing a bare `WAIT`.
Deletion return values describe the successful attempt, so a reconnect may
return `false` after the lost first attempt already removed the key or field.

A second connection failure still reaches the caller. Separately, SQL mutations
persist their required cleanup in `store_cleanup` and the worker repeats the
logical revocation until it succeeds, across process exits. Each worker execution
also creates a new login generation. Session index fields remain until deletion
is confirmed, retaining the addresses needed to repeat a deletion on replicas.
See [durable store cleanup](store-cleanup.md) for diagnostics, retention and admin APIs.

## Verification

`benches/scripts/test_redis_prefix.py` runs the store and limiter suites, the
gateway smoke test and the audit relay on a single instance under this ACL.
`benches/scripts/test_redis_cluster.py` runs the store, limiter and stream
tests and the server's session flows (`REDIS_MODE=cluster`) on a disposable 3+3
cluster through the production client, under the same ACL. It includes
session-shaped transactions confirmed by a replica, plus cross-slot pipeline and
`EVAL` negative controls. The Redis CI workflow runs both.
