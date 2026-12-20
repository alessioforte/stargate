# Stargate CLI

Stargate includes a built-in CLI for administrative tasks. The server checks CLI
arguments first, and when a command is provided it runs the CLI flow instead of
starting the HTTP server.

Current command tree:

```text
stargate admin bootstrap
stargate audit republish <selection> [--status <state>] [--dry-run]
stargate audit export-ids [--created-since <date>] [--created-until <date>] [--status <state>] [--output <file>]
stargate config versions --kind gateway|policies [--limit <count>]
stargate config export --kind gateway|policies [--version <number>] [--output <file>]
stargate config import --kind gateway|policies --file <file>
stargate db migrate
stargate internal-context generate-key
stargate jwt generate-key
```

`internal-context generate-key` is documented in
[Internal context operations](internal-context-operations.md).

`jwt generate-key --kid <kid> [--algorithm ES256] [--id-token] [--jwks-dir .stargate/jwks]`
creates the next JWT signing key in `keys/<kid>/` (refusing to overwrite) and
prints the rotation steps. With `--id-token` the key is RS256 and meant for
`JWT_ID_TOKEN_KID` (also with an HMAC `JWT_ALGORITHM`). It needs no database. See
[Signing keys and rotation](oauth-oidc-provider-guide.md#signing-keys-and-rotation).

## Database migrations

By default, startup and database-backed CLI commands apply the embedded
migrations. Set `DB_MIGRATE_ON_START=false` to require an already migrated
database instead; if any embedded migration is missing, initialization fails
with instructions to run `stargate db migrate`. Verification also compares the
stored migration checksums with this binary. A mismatch reports the modified
migration instead of suggesting migration as a remedy. The variable accepts
`true` or `false` and defaults to `true`.

Run migrations explicitly with credentials that can change the schema:

```bash
cargo run --no-default-features --features cluster -- db migrate
```

Use the same database connection variables as the server, or `--features edge`
for SQLite. The command applies migrations regardless of `DB_MIGRATE_ON_START`
and exits without starting the server. For a provisioned PostgreSQL database,
set `POSTGRES_CREATE_DATABASE=false` when the role cannot create databases.

## Export and import configuration documents

These commands use the selected profile's database without starting the HTTP
server, the state store, or the configuration synchronizer. Configuration command
stdout contains only the version table, exported document or import result, with no
banner or application logs.

```bash
cargo run --features edge -- config export --kind gateway --output gateway-backup.yaml
cargo run --features edge -- config export --kind policies > policies-backup
cargo run --features edge -- config import --kind gateway --file gateway.yaml
cargo run --features edge -- config import --kind policies --file policies
```

Use `--features cluster` for PostgreSQL, or run the same arguments with the built
binary (`/bin/server` in the container). Export writes the active document's exact
stored text to stdout or `--output`, including comments and formatting. It exits
unsuccessfully if the document is absent. An empty policies document exports as
empty content.

### List stored versions

```bash
stargate config versions --kind gateway
stargate config versions --kind policies --limit 10
stargate config export --kind gateway --version 41 --output gateway-v41.yaml
```

`config versions` lists up to 20 versions by default, in descending version order.
Its columns show active/historical status, version, full revision, source
(`seed`, `admin_api`, or `cli_import`), author (`-` for the system), RFC 3339
creation time, and stored size in UTF-8 bytes. The first result is the database's
active version.
`--limit` must be a positive integer. Each configuration kind has an independent
version history, and listing fetches metadata without downloading document contents.

`config export --version N` selects that stored version instead of the active one,
without modifying it. Both `--output` and stdout preserve the exact bytes. `N` must
be a positive integer; a missing version exits unsuccessfully with an error such as
`no gateway document version 41 in the database`. Omitting `--version` keeps the
active-version behavior. An empty policies document exports as an empty file.

Import requires an explicit `stargate/v1` gateway schema and parses/compiles the
configuration, or applies the same policy-document analysis as the admin validation
API. It does not read upstream TLS certificates or internal-context keys: those
files need only exist on the receiving server replicas. Invalid input is not saved.

Import reads the current database revision and uses it for the conditional write.
A concurrent revision conflict causes one reread/retry; a second conflict fails
the command. A changed document appends a version and its audit event in the same
transaction (`source: cli_import`, background system actor in the control plane).
Identical content adds neither a version nor an event. The result is exactly
`imported version <n> (<revision>)` or `unchanged`.

Running servers perform full transport/signer preparation before activation.
Cluster replicas react to PostgreSQL notifications and periodic checks. Edge uses
only the timer, so a CLI import from another process sharing the SQLite file is
applied within `CONFIG_SYNC_INTERVAL_SECS` (default 30 seconds), without restarting.
A failed activation keeps the prior snapshot; capacity changes require a restart.
`GET /admin/health` exposes the responding replica's active document revisions.

In Kubernetes edge deployments, run the import inside the existing pod rather
than creating a second pod that mounts the SQLite ReadWriteOnce PVC:

```bash
kubectl exec -n identity deployment/stargate -- /bin/server config import --kind gateway --file /etc/stargate/config.yaml
kubectl exec -n identity deployment/stargate -- /bin/server config import --kind policies --file /etc/stargate/policies
```

The chart's optional `gatewayConfig.importOnUpgrade` hook is cluster-only. See
[Gateway configuration](../k8s/stargate/README.md#gateway-configuration).

## Roll back to an earlier version

List the database history, export the desired document to a file, review it, then
import that file:

```bash
stargate config versions --kind gateway --limit 20
stargate config export --kind gateway --version 41 --output old.yaml
stargate config import --kind gateway --file old.yaml
```

Use `--kind policies` for ACE rules. Import appends a new active version with a
transactional `cli_import` audit event; it never rewinds or deletes history. If the
bytes already match the active document, the result is `unchanged`, with no new
version or audit event. Imports retain the existing revision conflict handling.

Servers validate and activate the imported document through their existing
synchronization. A local transport, signer, or validation failure can leave a
replica on its previous active revision. Process capacity changes require a
restart (`activation: restart_required` on the admin save path); the CLI import
result confirms persistence, not activation on every replica. After a rollback,
check each replica's active revisions in `/admin/health`, and restart when needed.

Database history is not an external backup. Export important gateway and policy
versions outside the database and include the database itself in your backup plan.

## Recover audit delivery and export event IDs

Audit commands validate the runtime profile and use its SQL database without
starting the server or connecting to Redis. They keep banners and application
logs out of stdout. Use the built binary, or `cargo run --features cluster --`
before the arguments below. Dates must be RFC 3339, with an explicit UTC or
numeric offset. All lower bounds are inclusive and upper bounds exclusive;
inverted windows and invalid IDs fail before any database initialization or
write. Status names are `pending`, `published`, `archived`, and `dead_lettered`.

### Republish previously sent events

`audit republish` requires a publication window (at least one bound), or event
IDs. The two selection forms cannot be mixed. `--event-id` is repeatable and
can be combined with `--ids-file`, which contains one uppercase ULID per line.
Blank lines are ignored and repeated IDs are deduplicated. The complete file
is validated before opening the database.

```bash
stargate audit republish \
  --published-since 2026-12-01T10:00:00Z \
  --published-until 2026-12-01T12:00:00Z --dry-run
stargate audit republish \
  --published-since 2026-12-01T10:00:00Z \
  --published-until 2026-12-01T12:00:00Z
stargate audit republish --ids-file missing-ids.txt --dry-run
stargate audit republish --event-id 01JZ0000000000000000000001 \
  --status dead_lettered
```

For a window, the default status is `published`; for IDs it is every sent
state (`published`, `archived`, `dead_lettered`). Repeat `--status` to override
that default. Pending rows are always excluded, even when explicitly requested.
Unknown IDs are ignored. The window uses the latest `published_at`, which can
change on automatic republication; it is independent of the creation window
used by export.

The result is a JSON count by original state, for example
`{"pending":0,"published":12,"archived":0,"dead_lettered":0}`.
`--dry-run` only counts; it makes no writes and emits no control event. Counts
can change between a preview and execution while the relay is running.

Execution clears publication time, archive outcome/reason/time, attempt count
and next-send deadline, returning selected rows to `pending`. It preserves
payload bytes, `event_id`, `seq`, creation time and operation ID. The relay
delivers them through its ordinary pending path, including when archive
acknowledgements are disabled. Rejected events can be explicitly retried by
ID, but an unchanged invalid payload may be rejected again.

When at least one row changes, the same SQL transaction appends
`audit_outbox.republished`, with a system actor and control-plane scope,
resource type `audit_outbox`, operation `update`, and metadata containing the
selection criteria, requested ID count (for an ID selection), statuses and
counts. It never includes the ID list or payloads. An empty selection adds no
event; failure to record the control event rolls back the state changes.
The command is cluster-only: edge has no relay and rejects it without opening
the SQLite database.

### Export IDs for reconciliation

```bash
stargate audit export-ids --output expected-ids.txt
stargate audit export-ids --created-since 2026-12-01T00:00:00Z \
  --created-until 2026-12-02T00:00:00Z > expected-ids.txt
stargate audit export-ids --status archived --output archived-ids.txt
stargate audit export-ids --status pending --status dead_lettered
```

Without `--status`, export selects only `published` and `archived`: events the
archive should have. Pending events have never been sent and dead-lettered
events were rejected; export them only when intentionally investigating those
states. `--status` is repeatable and replaces the default. The optional time
bounds filter `created_at`; omitting them includes all retained history.

Output is one valid uppercase event ID per line, in ascending `seq` order,
with no header, summary or payload, on stdout or in `--output`. The command
reads 1,000 IDs at a time using a sequence cursor, without offsets or loading
the entire result in memory. An output error or a closed pipe stops the export
with an unsuccessful exit; the outbox is unchanged. Discard partial exports
and rerun. Export works in both profiles and reads live state: for a stable
comparison, wait for the relay and archive to finish the selected backlog.

See [Recovery after Redis data loss](audit-events.md#recovery-after-redis-data-loss)
for the operational sequence and retention limits.

## Bootstrap the instance

Use the CLI to create the initial super-admin account and the public OAuth
client required by the Console. Stargate does not auto-create privileged
resources during normal startup.

A profile must be selected on every build/run (`edge` and `cluster` are
mutually exclusive, and there is no default). The examples below use
`--features edge`; swap in `--features cluster` for cluster deployments.

Pass the password directly:

```bash
cargo run --features edge -- admin bootstrap \
  --email admin@example.com \
  --password 'replace-with-a-strong-password' \
  --name 'Admin User' \
  --nickname admin \
  --oauth-redirect-uri https://identity.example.com/stargate/auth/callback
```

Or read the password from stdin so it does not appear in shell history:

```bash
printf '%s' 'replace-with-a-strong-password' | cargo run --features edge -- admin bootstrap \
  --email admin@example.com \
  --password-stdin \
  --name 'Admin User' \
  --nickname admin \
  --oauth-redirect-uri https://identity.example.com/stargate/auth/callback
```

Or let Stargate generate a one-time bootstrap password and print it after successful creation:

```bash
cargo run --features edge -- admin bootstrap \
  --email admin@example.com \
  --generate-password \
  --name 'Admin User' \
  --nickname admin \
  --oauth-redirect-uri https://identity.example.com/stargate/auth/callback
```

If you are running a built binary instead of `cargo run`, use the same arguments:

```bash
./stargate admin bootstrap \
  --email admin@example.com \
  --password-stdin \
  --oauth-redirect-uri https://identity.example.com/stargate/auth/callback
```

In the container image the binary is `/bin/server`, for example
`docker compose exec stargate /bin/server admin bootstrap ...`.

## Behavior

- `admin bootstrap` creates the first super-admin and the Console OAuth client
  in one database transaction.
- The OAuth client is a public Authorization Code + PKCE client with refresh
  tokens and the `openid`, `email`, `profile`, and `offline_access` scopes.
- `--oauth-client-id` defaults to `CONSOLE_OAUTH_CLIENT_ID`, then
  `stargate_console`.
- `--oauth-redirect-uri` defaults to `CONSOLE_OAUTH_REDIRECT_URI`. When it is
  unset, Stargate derives the callback from `CONSOLE_PUBLIC_URL` (the Console's
  origin when it is served by another listener), `OAUTH_BASE_URL`, or
  `JWT_ISSUER`, plus `CONSOLE_APP_BASE_PATH`. The `post_logout_redirect_uri`
  is the Console root, the callback without `/auth/callback`.
- Production redirect URIs must use HTTPS. HTTP is accepted only for loopback
  hosts such as `localhost`.
- Re-running the command leaves matching resources unchanged.
- When a super-admin already exists but the Console OAuth client is missing, run
  the command with only the OAuth options to repair it:

  ```bash
  ./stargate admin bootstrap \
    --oauth-redirect-uri https://identity.example.com/stargate/auth/callback
  ```

- If the configured client ID already exists with incompatible settings, the
  command fails without changing the administrator.
- `admin bootstrap` fails if the target email already exists as a user.
- `--password`, `--password-stdin`, and `--generate-password` are mutually exclusive.
- An email and one password option are required only when no super-admin exists.
- `--generate-password` prints the generated password only after a successful bootstrap.
- `--nickname` is optional and defaults to the email address.
- `--name` is optional and sets the initial given name.

## Runtime requirements

The CLI initializes the database before executing the command, so it uses the
same compiled backend profile and runtime database configuration as the server.

- In `edge` mode, ensure the process can create or access `DATA_PATH/sqlite.db`
  (default `.stargate/sqlite.db`). The server and the CLI resolve it from the
  same setting.
- In `cluster` mode, set the required Postgres environment variables before running the command.
- If `STARGATE_RUNTIME_PROFILE` is set, it must match the compiled profile.
