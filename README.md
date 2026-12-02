# Guardian Coordinator

Collects and verifies signatures for smart-account proposals on several chain
families (Stellar and EVM today), reads chain state, and never writes to a
chain. Design: [RFC 0003](docs/rfcs/0003-guardian-coordinator.md). Both
families have a server, a TypeScript client, qualification against the
released image, and Docker Compose examples ([examples/](examples/README.md)).
What still needs agreement or access before the first release is listed in
[docs/AGREEMENTS.md](docs/AGREEMENTS.md).

## Run

The build needs [guardian-commons](https://github.com/OpenZeppelin/guardian-commons)
checked out next to this repository at the commit in `COMMONS_REF`
(`scripts/check-commons.sh` says whether it is); see
[CONTRIBUTING.md](CONTRIBUTING.md#guardian-commons-and-commons_ref) for what
the pin controls and how to bump it.

```bash
cargo run -p coordinator-server
curl localhost:3100/status
```

`GUARDIAN_HTTP_ADDR` sets the listen address (default `127.0.0.1:3100`).

## Validate

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
scripts/check-schema.sh        # schema constraints; needs Docker and psql
scripts/test-postgres.sh       # storage tests against Postgres
scripts/test-stellar-local.sh  # RPC client against a local Stellar network
scripts/test-e2e.sh            # HTTP flows against Postgres, local Stellar and Anvil
models/session-auth/check.sh   # TLA+ model of session join, rotation and revocation
scripts/test-evm-client.sh     # EVM TypeScript client against the server on Anvil
scripts/test-stellar-client.sh # Stellar TypeScript client against the server on local Stellar, in Node and Chromium
npm ci && npm run typecheck && npm run build && npm test   # TypeScript packages (npm workspace at the root)
scripts/test-testnet-stellar.sh   # passkey and delegated scenarios on Stellar testnet; needs STELLAR_TESTNET_SOURCE_SECRET
scripts/test-evm-real.sh          # EVM flow against the deployed OpenZeppelin account contracts on a local fork of Sepolia; needs a Sepolia RPC (EVM_SEPOLIA_RPC_URL, a public one by default)
```

`scripts/load-local.sh [--users N] [--duration S] [--warmup S]` is the load
test: a release build against a fresh Postgres and the Anvil fixture, rate
limits off, with virtual users each running create, approve, executable,
cancel and list through the TypeScript client (`loadtest/run.ts`). It writes
per-operation successful requests per second, p50/p95/p99 and error codes to
`target/loadtest/`, and exits 1 when over 1% of requests fail. Every user works
on the fixture's single account, so writes serialise on that account: it
measures one very busy account, with client, server, database and chain on one
machine. On an Apple M5 laptop (10 cores) a 15-second run at 5 users gave about
123 lifecycles per second, and a 60-second run at 50 users about 174 (870
requests per second) with p95 at 39 to 58 ms for reads and 141 to 150 ms for
create and approve. Use it to compare builds, not to size production. Pointing
it at another deployment (`COORDINATOR_URL`) needs that deployment's rate
limits off, which `GUARDIAN_ENV=prod` refuses, so only dev stacks.

`scripts/observability-local.sh up` starts Prometheus and Grafana (from
guardian-commons `observability/local`) with the coordinator dashboard
(`observability/dashboards/coordinator.json`) at http://127.0.0.1:3001;
`LOAD_OBSERVE=1 scripts/load-local.sh` runs the load test with metrics exposed
to it.

Try it in a browser: `scripts/smoke-web.sh` starts local Stellar and Anvil,
Postgres and the coordinator, and serves a smoke page
(`examples/smoke-web/`) that logs in, registers, creates, approves, lists and
cancels proposals for both families through the TypeScript clients, and
executes Stellar bundles on the local chain. It has no npm dependencies of its
own.

Run the image with Docker Compose: `examples/` has stacks for Stellar only,
EVM only, both families, two replicas behind a proxy, and a production setup
(`examples/README.md`).

Adding a chain family: `docs/ADDING_A_NETWORK.md`.

Operating it: `docs/CONFIGURATION.md` (every setting), `docs/DEPLOY.md` (the
AWS stack and deploys), `docs/RUNBOOK.md` (alarms, secrets, backups, restore)
and `docs/TROUBLESHOOTING.md` (startup and request errors). What still needs
someone's agreement before production is listed in `docs/AGREEMENTS.md`.

Qualification checks the shipped image instead of the code in a test process:
`qualification/stack/run.sh --profile deterministic` (or `--profile live
--network evm-sepolia-fork|stellar-testnet`) builds the image, runs it against
Postgres and the networks, drives the scenarios through the TypeScript clients,
restarts it, and writes a report with a qualification claim. It needs
guardian-commons cloned next to this repository; see `docs/QUALIFICATION.md`.

`crates/server/tests/acceptance_map.rs` maps every step of the Stellar spec's
acceptance scenarios (AS-1 to AS-24) to the test that covers it; `cargo test`
fails when a step has no test.

CI (`.github/workflows/ci.yml`) runs all of these except the testnet script and the Sepolia fork script on
every pull request and push to `main`, with the Stellar CLI, Foundry, the quickstart image and
tla2tools pinned to the versions used locally. The testnet script runs from
the manual `Testnet Stellar` workflow.

`GUARDIAN_ENV=prod` (case-insensitive; `dev` or unset otherwise; any other
value is a startup error, where Guardian would treat it as dev) logs JSON by default and refuses to
start, listing every reason at once, unless: the database URL uses
`sslmode=verify-full`; `GUARDIAN_INSECURE_COOKIES` is unset or `false`; rate limits are on;
`GUARDIAN_MAX_REPLICAS` is set and no rate limit is below it; at least one
network is configured; storage encryption is configured; and every CORS
origin, and every operator origin when the operator API is on, is `https://`. The AWS stack (`infra/`) sets it for staging and
prod.

Running the server needs `GUARDIAN_DATABASE_URL` and `GUARDIAN_DEPLOYMENT_ID`;
`GUARDIAN_STELLAR_CONFIG` and `GUARDIAN_EVM_CONFIG` point at JSON files of
Stellar networks and EVM chains, and
`GUARDIAN_INSECURE_COOKIES=true` drops `Secure` for local HTTP.
`GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT` limits active proposals per account
(default 100; a create at the cap first removes executed and expired
proposals). `GET /<family>/proposals` returns pages of `limit` stored rows
(default 100, at most 500) with a sealed `next_cursor`; pages include expired
rows not yet removed, so read until `next_cursor` is null, as the clients do. Each Stellar
network may list `account_wasm_hashes`: for that account code, registration
reads the rules straight from contract storage (every rule id below its
`NextId`, up to 1000); any other Wasm account is read through its views, rule
ids 0 to 31, as the spec describes. The Stellar login message names no web
origin, a recorded risk (`docs/contract-changes.md`). `GUARDIAN_RPC_IDENTITY_RECHECK_SECS` (default 3600, 15
to 3600) sets how often each RPC URL's network identity is checked again; a
URL that serves another network is not used until it serves the configured one.
An RPC answer larger than 8 MiB (Stellar) or 1 MiB (EVM) is treated as a failed
read, and RPC redirects are not followed.
The server refuses to start when a Stellar network's maximum proposal lifetime
exceeds the network's `maxEntryTTL`. Logging comes from `guardian-logging`:
`GUARDIAN_LOG_FORMAT` is `text` (default) or `json` (one object per line, event
fields at the top level), colour codes appear only on a terminal, and events of
the HTTP client libraries and the AWS SDK are always dropped, whatever
`RUST_LOG` says, because they can name RPC hosts, secret ids and signed
requests. An unknown format or an invalid `RUST_LOG` stops startup.

Rate limits, per instance, divided by `GUARDIAN_MAX_REPLICAS` (default 1):
`GUARDIAN_RATE_BURST_PER_SEC` (default 200, per client address and route),
`GUARDIAN_RATE_PER_MIN` (5,000, per client address),
`GUARDIAN_RATE_VERIFY_PER_MIN` (10, per address, network and signer),
`GUARDIAN_RATE_REGISTER_PER_MIN` (10, per session and per account and address),
`GUARDIAN_RATE_REGISTER_PER_ADDRESS_PER_MIN` (30, per address)
and `GUARDIAN_RATE_PROPOSAL_WRITES_PER_MIN` (60 creates and approvals per
session); `GUARDIAN_RATE_LIMIT_ENABLED=false` turns them off. The client address
is the rightmost `X-Forwarded-For` entry, then `X-Real-IP` (only when there is
no `X-Forwarded-For` header; one whose rightmost entry is not an address is
ignored together with `X-Real-IP`), then the connection address, so the server must be reachable only through a load balancer that sets
these headers. A CDN in front of the load balancer makes its own address the
rightmost entry; then every user shares the CDN's few addresses, so configure the
CDN to forward the client address. List, get, executable and cancel have only the
per-address limits. `GUARDIAN_SWEEP_INTERVAL_SECS` (default 3600, at least 60)
sets how often expired proposals, challenges and sessions are deleted.

Operators (pause and account listing, RFC 0003 section 7) are enabled by
`GUARDIAN_OPERATOR_ALLOWLIST_PATH`, a JSON file
`{"operators": [{"public_key": "<Ed25519 hex>", "label": "alice", "permissions": ["dashboard:read", "accounts:pause"]}]}`.
Every operator call checks the file's metadata and reads it again when it
changed, so removing a key ends its sessions on its next call; a file that cannot be read refuses every operator call. Replace
it by atomic rename. `GUARDIAN_OPERATOR_SESSION_TTL_SECS` (300 to 28800, default
28800) sets the session lifetime. Operator routes send no CORS headers and refuse
any request whose `Origin` is not listed in `GUARDIAN_OPERATOR_ORIGINS` (comma
separated, empty by default). Browsers send `Origin` even on same-origin POSTs,
so a web operator console must have its origin listed, even when it is served
from the coordinator's own host; command-line tools send no `Origin`.
The pause reason is returned to signers in `GUARDIAN_ACCOUNT_PAUSED`, so it must
not contain incident details. Pauses, unpauses, logins, logouts, permission
denials and revocations are recorded in the `operator_actions` table; pruning it
is an operator database task. The API is in `docs/openapi/openapi-operator.json`.

`GUARDIAN_DATABASE_URL` takes libpq's `sslmode`: `disable`, `require` (encrypted,
server not verified), `verify-ca` and `verify-full`, the last two with
`sslrootcert=<CA file>`. `allow`, `prefer`, `sslrootcert=system`, client
certificates, multi-host, `host` and `port` query parameters and keyword/value
strings are refused at startup, and so are the libpq environment variables that
would change the migration connection only (`PGHOSTADDR`, `PGSSLROOTCERT`,
`PGSSLCERT`, `PGSSLKEY`, `PGSSLCRL`, `PGSSLCRLDIR`, `PGSSLNEGOTIATION`,
`PGSERVICE`, `PGSERVICEFILE`, `PGOPTIONS`, and `PGPORT` when the URL names no
port). Use
`verify-full` in production; a URL without `sslmode` connects without TLS (not
libpq's `prefer`) and logs a warning at startup. `GUARDIAN_REQUEST_TIMEOUT_SECS` (default 30, 5 to
300) ends a request with `504 request_timeout`, whose outcome is unknown: the
handler keeps running to its end, so its transaction commits or rolls back as a
whole. The database statement timeout is two seconds less, and so is the wait
for a pooled connection, after which the request fails with `storage_error`. A
handler that panics answers `500 internal_error`. On SIGTERM `/ready`
returns 503 for `GUARDIAN_SHUTDOWN_READY_DELAY_SECS` (default 5, 0 to 60) so the
load balancer stops routing, then the server stops accepting connections and
in-flight requests get `GUARDIAN_SHUTDOWN_GRACE_SECS` (default 20, 1 to 300) to
finish; after that the process exits with status 1. The platform's stop timeout
must exceed the sum of both. A SIGTERM or SIGINT during startup (for example
while waiting for the migration lock) ends the process at once with status 0.

Storage encryption is off unless a key is configured. With one,
`accounts.settings` and the proposal `facts`, `snapshot` and `payload` are
stored as AES-256-GCM envelopes bound to their row and column; identity,
routing, expiry and signature columns stay plaintext. Set exactly one of:

- `GUARDIAN_STORAGE_ENCRYPTION_KEY`: base64 of 32 bytes, its key id from
  `GUARDIAN_STORAGE_ENCRYPTION_KEY_ID` (default `k1`);
- `GUARDIAN_STORAGE_ENCRYPTION_KEY_FILE`: an owner-only `0600` JSON file
  `{"active": "<kid>", "keys": {"<kid>": "<base64>"}}`, which allows rotation
  (new writes use `active`, older envelopes keep opening by their key id);
- `GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID`: the same document in AWS Secrets
  Manager, read once at startup with the default AWS credentials (the ECS task
  role in production). Startup fails if the secret cannot be read.

Two sources, or a key id without `GUARDIAN_STORAGE_ENCRYPTION_KEY`, is a
startup error.
The first encrypted start writes a marker to `storage_metadata`. Startup then
fails if encryption is enabled on a database that already holds plaintext
accounts or proposals, if an encrypted database starts without a key, or if the
key that initialized it is no longer configured. The names match Guardian's.

Prometheus metrics are off unless `GUARDIAN_METRICS_ENABLED=true`. They are
served on their own listener, `GUARDIAN_METRICS_ADDR` (default
`127.0.0.1:9464`), at `GUARDIAN_METRICS_PATH` (default `/metrics`), never on the
API port. `GUARDIAN_METRICS_BEARER_TOKEN` (at least 16 characters) requires
`Authorization: Bearer` and is required when the address is not loopback, so
the image (which binds `0.0.0.0:9464`) needs a token to enable metrics. Unknown
HTTP methods are counted as `unmatched`. Labels are `family`, `network`, `operation` (the
route template), `method` (the RPC method), `outcome`, `status`, `limit`, `kind`,
`reason` and `action`; no account, signer, proposal, session or URL appears in a
label. `coordinator_build_info` is a constant 1, refreshed every 15 seconds:
a heartbeat that does not depend on traffic. A gauge not set for 60 seconds
leaves the scrape, so if the refresh stops, the heartbeat and the health and
pool gauges disappear instead of freezing. Each database operation records
its wait for a pooled connection
(`coordinator_db_pool_acquire_duration_seconds{store,outcome}`, outcome `ok`
or `failed`) and, once it holds one, its duration
(`coordinator_storage_operation_duration_seconds{store,operation}`); storage
errors are counted per store (`coordinator_storage_errors_total`, stores
`auth`, `session`, `proposals`, `operator`).
The standard `process_*` series (CPU, resident memory, file descriptors,
threads) come from `metrics-process`, as in Guardian. `coordinator_sweep_runs_total`
counts proposal sweeps per family and network and the session sweep as
`family="core", network="auth"`; a proposal sweep whose network clock could
not be read counts as `failed`. An invalid metrics setting stops
startup.

The image is built from `Dockerfile` (`docker build -t guardian-coordinator .`;
`scripts/test-image.sh` runs it against Postgres). It runs as uid 10001, listens
on `0.0.0.0:3100` and serves metrics on `0.0.0.0:9464` when enabled. The `Image`
workflow builds it on every pull request and pushes
`ghcr.io/openzeppelin/guardian-coordinator` (tags: commit, git tag, `main`) on
pushes; the package is private, so pulls need a GitHub token with
`read:packages`.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## Layout

| Path | Contents |
|---|---|
| `crates/core` | chain-neutral HTTP server, sessions, proposal store, lifecycle, errors, status |
| `crates/network-api` | the network interface shared by core and the network crates |
| `crates/stellar` | Stellar (Soroban) family |
| `crates/evm` | EVM family |
| `crates/server` | the `guardian-coordinator` binary |
| `packages/client-core` | request, cookie, error and lock code shared by the TypeScript clients; bundled into each, never published |
| `packages/evm-client` | TypeScript client for the EVM family |
| `packages/stellar-client` | TypeScript client for the Stellar family |
| `speckit/` | constitution and feature specs |
