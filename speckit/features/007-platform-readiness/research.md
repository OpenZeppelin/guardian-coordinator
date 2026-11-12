# Research: Platform readiness

## R1. Postgres TLS: port Guardian's TLS plan

**Decision**: Port Guardian's `crates/server/src/storage/postgres.rs` lines
~183-630 into `crates/core/src/storage/tls.rs` (recorded in `PROVENANCE.md`):
`TlsPlan {Disable, EncryptOnly, Verify {level: Ca|Full, ca_path}}`,
`parse_tls_plan` (strict URL parse; refusal set of spec FR-001, plus the
parameters `sslcert`, `sslkey`, `sslcrl`, `sslnegotiation`, `hostaddr`),
`normalized_sync_url` (libpq gets the explicit `sslmode` and `sslrootcert`),
`sanitized_async_url` (tokio-postgres gets `sslmode=require` or `disable` and no
`sslrootcert`), `load_root_store` (PEM, at least one certificate),
`ChainOnlyVerifier` (verify-ca: chain via `WebPkiServerVerifier`, host name
error tolerated), and a rustls `ClientConfig` used by
`tokio_postgres_rustls::MakeRustlsConnect` in the pool's `custom_setup`.
`EncryptOnly` keeps Guardian's accept-any verifier (libpq `require` semantics,
documented as unauthenticated). Errors use `CredentialUrl::scheme_and_host`, never
the full URL.

**New dependencies** (workspace, versions as Guardian pins): `rustls 0.23`,
`rustls-pemfile 2`, `tokio-postgres 0.7`, `tokio-postgres-rustls 0.12`.

**Test**: a TLS Postgres in Docker (`postgres:16` with a generated test CA and a
server certificate for `localhost`, mounted and enabled with `ssl=on`) started by
`scripts/test-postgres-tls.sh`; Rust tests connect both paths with each mode and
assert the refusals; a unit test asserts no error text contains the password.

## R2. Metrics: `metrics` + Prometheus exporter on a separate listener

**Decision**: `crates/core/src/metrics/`:

- `config.rs`: `GUARDIAN_METRICS_ENABLED` (default false),
  `GUARDIAN_METRICS_ADDR` (default `127.0.0.1:9464`, refuses to start when
  invalid), `GUARDIAN_METRICS_PATH` (default `/metrics`, must start with `/`),
  `GUARDIAN_METRICS_BEARER_TOKEN` (optional secret, constant-time compare);
- `names.rs`: every metric name and label value as constants or closed enums;
- `recorder.rs`: installs `metrics_exporter_prometheus` without its own HTTP
  server; a small axum listener serves the render with the token check;
- instrumentation points (all call `metrics::counter!` etc., no-ops when no
  recorder is installed):
  - an HTTP middleware on family and operator routers using `MatchedPath`
    (unmatched: `operation="unmatched"`), status class and error code from the
    response, in-flight gauge;
  - `SorobanRpc::post` and `EvmRpc::post`: method (fixed `&'static str`),
    outcome enum (`ok`, `transport`, `http_status`, `rpc_error`,
    `invalid_body`), duration; fallback counter in `call`; identity mismatch on
    `BecameMismatch`;
  - health registry: status gauge and observation age gauge per network on
    every round, usable URL gauge;
  - limiter: refusal counter by `limit`;
  - sweep: runs by outcome and deleted rows by kind;
  - proposal store deletions by reason (load-path expired/consumed, cancel,
    sweep) and lifecycle reads refused (`rpc_unavailable` on load);
  - pool gauges from `Pool::status()` refreshed every 15 s;
  - operator actions by action.
- RFC 0003 §8 amended with the label list.

**Test**: an e2e test enables metrics on a random port, drives traffic (a login,
a create, a refused request, a 429, an RPC failure through the feature 004 proxy,
a sweep run), scrapes, asserts each family exists and that no label value
matches the identifier patterns of SC-002.

## R3. Graceful shutdown and timeouts

**Decision**: `main.rs` waits for SIGTERM or SIGINT, then
`axum::serve(...).with_graceful_shutdown` stops accepting; a
`GUARDIAN_SHUTDOWN_GRACE_SECS` timer (default 20) bounds the drain; background
tasks receive a `tokio_util::sync::CancellationToken` (or a watch channel) and
stop. A timeout layer with `GUARDIAN_REQUEST_TIMEOUT_SECS` (default 30)
answers with a new common code `request_timeout` (HTTP 504, retryable), added
to the registry and both client code lists; neither `storage_error` nor
`rpc_unavailable` describes a slow request truthfully. The pool's
`custom_setup` runs `SET statement_timeout = <request timeout>`.

## R4. Image

**Decision**: `Dockerfile` multi-stage:
`rust:1.98.1-bookworm@sha256:<digest>` builder (`cargo build --release -p
coordinator-server --locked`, `ARG GUARDIAN_GIT_COMMIT` passed into the build
env) and `debian:bookworm-slim@sha256:<digest>` runtime with `ca-certificates`
(Guardian's minimum version floor) and `libpq5`, user `coordinator` (uid 10001),
`ENV GUARDIAN_HTTP_ADDR=0.0.0.0:3100 GUARDIAN_METRICS_ADDR=0.0.0.0:9464`,
`EXPOSE 3100 9464`, `ENTRYPOINT ["/usr/local/bin/guardian-coordinator"]`. A
`.dockerignore` excludes `target`, `node_modules`, `.git`.

Workflow `.github/workflows/image.yml` (SHA-pinned actions from Guardian's
`docker-publish.yml`, harden-runner): on pull requests build linux/amd64 and run
`scripts/test-image.sh` (Postgres container plus the image, `/status`, `/ready`,
a 404 JSON body and, with the local Stellar fixture, a challenge); on `main` and
`v*` tags push `ghcr.io/openzeppelin/guardian-coordinator:{sha,tag,main}` with
`permissions: packages: write` on that job only. arm64 and provenance
attestations are deferred until the runner and plan support for this private
repository is confirmed (noted in the README).

## R5. Restart test

**Decision**: `crates/server/tests/restart.rs` (`#[ignore]`, run by
`scripts/test-e2e.sh`): spawns the `guardian-coordinator` binary as a child
process against the test Postgres and Anvil (EVM writers are cheapest), runs 20
concurrent writers (create, approve, login) and kills the child with SIGKILL at a
random offset (100 to 900 ms) for 10 cycles, restarting each time. After each
restart it checks:

- every proposal a client got a 200 for is readable with its signatures;
- SQL invariants: every proposal has at least one signature; no signature or
  session signer row without its parent; no (instance, signer) twice; no
  session with zero signers;
- sessions not mutated at the kill still authenticate;
- retried creates return the stored proposal; retried approves answer
  `proposal_already_signed` or succeed.

After the cycles it sends SIGTERM and asserts exit within the grace period and
that an in-flight request completed.

## R6. CI placement

TLS tests join the `postgres` job (`scripts/test-postgres-tls.sh`); metrics and
restart tests join `test-e2e.sh`; the image workflow is separate.

## R7. Decisions from the plan review

These override the sections above where they differ.

- **Third connection path.** Sweeps open dedicated connections (session advisory
  locks); they use `storage::connect`, which applies the same TLS plan, and
  `postgres_tls.rs` covers it. Done with T002.
- **Metric names for network crates.** RPC metric names and the outcome enum
  live in `network-api` (network crates must not depend on core);
  `SorobanRpc::call` and `EvmRpc` calls take `&'static str` methods.
- **Request timeout.** An axum `from_fn` middleware with `tokio::time::timeout`
  returns `CommonError::RequestTimeout` (504, retryable, "outcome unknown": a
  commit may land after the 504; retry is safe because create is idempotent and
  approve answers `proposal_already_signed`). The metrics middleware sits outside
  it. `request_timeout` is added to the operator code list and document too, and
  OpenAPI is regenerated before the TS code lists are updated.
- **Error code in metrics.** `ApiError::into_response` attaches the code as a
  response extension that the metrics middleware reads.
- **Statement timeout.** Applied in the pool setup on every path (TLS or not),
  never on migrations or sweep connections, and set to the request timeout minus
  2 s.
- **Shutdown.** `build_app` takes a `CancellationToken`; background tasks stop on
  it. `main` bounds the drain with the grace timer (exit code 1 on timeout),
  stops the metrics listener too, and `/ready` answers 503 once shutdown starts.
- **Restart test.** Kill offsets are measured from readiness, the RNG seed is
  logged, the child is spawned from `CARGO_BIN_EXE_guardian-coordinator` with a
  full environment, and the SIGTERM in-flight request is held by a delayed
  response from the feature 004 RPC proxy.
- **Image.** The builder installs `libpq-dev`; build `--bin guardian-coordinator`
  only. GHCR packages of a private repository are private: pulls need
  authentication, and the first push needs the org's package permission. The
  README warns that metrics on `0.0.0.0` need the bearer token or a private
  network.
- **Metrics details.** The recorder installs once per test process
  (`OnceLock`); pool gauges are separate names (`db_pool_connections`,
  `db_pool_available`, `db_pool_waiting`); EVM network labels are configured
  chain ids.
