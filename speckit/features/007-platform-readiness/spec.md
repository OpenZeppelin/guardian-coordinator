# Feature Specification: Platform readiness

**Feature Branch**: `007-platform-readiness`
**Created**: 2026-11-09
**Status**: Draft
**Input**: User description: "Postgres TLS verification, Prometheus metrics, a container image with CI publishing, and a process restart test."

**Source requirements**: RFC 0003 §8 (observability: labels, RPC and lifecycle
metrics, never log secrets), §10.4 and §10.5 ("Core to production": Postgres TLS,
metrics, deployment, restart test), constitution invariants (no RPC URLs or
secrets in logs); Guardian's Postgres TLS design (Guardian feature 001,
`crates/server/src/storage/postgres.rs`), Guardian's metrics configuration
(`GUARDIAN_METRICS_*` in Guardian `docs/CONFIGURATION.md`) and its Docker image
and publish workflow.

## Context

Four gaps stand between the coordinator and a production deployment:

- **Postgres TLS.** Migrations connect through libpq, which honors `sslmode`
  (and also `PGSSLMODE`, `PGSSLROOTCERT` and `~/.postgresql/root.crt`, defaulting
  to `prefer`). The request pool (diesel-async on tokio-postgres) has no TLS
  connector: `require` fails, `verify-ca` and `verify-full` fail to parse, and
  only the implicit `prefer` connects, in plaintext. The two paths can disagree. A managed database (RDS and
  others) requires TLS, and the coordinator must verify the server certificate
  to resist interception.
- **Metrics.** The coordinator exposes no metrics. RFC 0003 §8 lists what
  operators need: RPC latency and errors per network and method, fallbacks,
  identity-check failures, lifecycle deletions, sweep runs, rate-limit refusals,
  health observation age.
- **Container image.** There is no Dockerfile or published image, so there is
  nothing to deploy.
- **Restart.** The Gate 0 restart test starts a new app instance in the same
  process. A real crash (the process killed while requests are in flight) has
  not been tested.

Infrastructure (Terraform, ECS, DNS) is out of scope: where the coordinator runs
is a separate decision. This feature produces the image and the evidence a
deployment needs.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - The coordinator verifies its database (Priority: P1)

An operator points the coordinator at a managed Postgres with
`sslmode=verify-full&sslrootcert=/path/ca.pem`. Both the migration connection and
every pooled connection use TLS and verify the server certificate and host name;
a server with a certificate from another CA is refused.

**Why this priority**: Without it the coordinator cannot use a managed database
safely, and a deployment is blocked.

**Independent Test**: Against a local Postgres with a test CA, `verify-full`
connects; a certificate for another host name fails under `verify-full` and
passes under `verify-ca`; a certificate from another CA fails both.

**Acceptance Scenarios**:

1. **Given** `sslmode=disable` (or no `sslmode`), **Then** both paths connect
   without TLS; the libpq URL is rewritten with an explicit `sslmode` so libpq
   environment variables and files cannot change the result.
2. **Given** `sslmode=require` without `sslrootcert`, **Then** it uses TLS and
   does not verify the certificate (the libpq meaning of `require`).
3. **Given** `sslmode=require` or `verify-ca` with `sslrootcert=<file>`, **Then**
   it verifies the chain to that CA and not the host name (libpq promotes
   `require` with a root certificate to `verify-ca`).
4. **Given** `sslmode=verify-full` with `sslrootcert=<file>`, **Then** it
   verifies the chain and the host name.
5. **Given** `sslmode=allow` or `prefer`, `verify-ca` or `verify-full` without
   `sslrootcert`, `sslrootcert=system`, or an unreadable CA file, **Then** the
   coordinator refuses to start with an error naming the problem and not the
   password.
6. **Given** any of these settings, **Then** the migration connection and the
   pool apply the same verification.

---

### User Story 2 - Operators see how the coordinator is doing (Priority: P1)

An operator scrapes Prometheus metrics from a separate listener and builds
alerts: RPC errors and latency per network, identity mismatches, health,
rate-limit refusals, sweep deletions, request outcomes.

**Why this priority**: RFC 0003 §8; the Guardian production review found that
alarms without metrics notify nobody.

**Independent Test**: With metrics enabled, drive requests, an RPC failure, a
429 and a sweep, then scrape and find each counter or histogram with only the
allowed labels.

**Acceptance Scenarios**:

1. **Given** `GUARDIAN_METRICS_ENABLED=true`, **Then** a listener at
   `GUARDIAN_METRICS_ADDR` (default `127.0.0.1:9464`) serves Prometheus text at
   `GUARDIAN_METRICS_PATH` (default `/metrics`); with it off (default), no
   listener and no recorder run.
2. **Given** `GUARDIAN_METRICS_BEARER_TOKEN`, **Then** a scrape without the
   matching `Authorization: Bearer` gets 401, compared in constant time.
3. **Given** traffic, **Then** the scrape includes at least:
   - HTTP requests by `family`, `operation` and `outcome` (status class and
     error code), with a duration histogram;
   - RPC calls by `family`, `network`, `method` and `outcome`, with a duration
     histogram, and fallback and identity-mismatch counters per network;
   - network health as a gauge per `family`, `network` and `status`, and usable
     URL counts;
   - rate-limit refusals by `limit` (`burst`, `sustained`, `verify`, `register`,
     `proposal_writes`);
   - sweep runs by `family`, `network` and `outcome`, and rows deleted by
     `kind` (`proposals`, `challenges`, `sessions`);
   - proposal deletions by `reason` (`expired`, `consumed`, `cancelled`,
     `swept`), and lifecycle reads refused for uncertainty;
   - health observation age per `family` and `network`;
   - database pool gauges (size, available, waiting) and HTTP requests in
     flight;
   - operator actions by `action`.
4. **Given** any metric, **Then** its labels never include account, signer,
   proposal, session or operator identifiers, RPC URLs or hosts.
5. **Given** the metrics listener, **Then** the API port does not serve
   `/metrics`.

---

### User Story 3 - There is an image to deploy (Priority: P1)

A release produces a container image that runs the coordinator with its
configuration from the environment.

**Why this priority**: Nothing can be deployed without it.

**Independent Test**: CI builds the image, starts it against Postgres and the
local Stellar network, and `/status` and a login work; on `main` the image is
pushed to the registry.

**Acceptance Scenarios**:

1. **Given** the Dockerfile, **Then** the image builds reproducibly (pinned
   toolchain and base image digests), runs as a non-root user, contains only the
   server binary, CA certificates and `libpq5` (migrations are embedded), binds
   the API and metrics listeners to `0.0.0.0` by default inside the image, and
   exposes both ports. The git commit is passed as a build argument. Health is
   left to the orchestrator's probes on `/ready` (no `HEALTHCHECK` binary).
2. **Given** a pull request, **Then** CI builds the image and runs a smoke test
   (start with Postgres, `/status`, `/ready`, a Stellar challenge).
3. **Given** a push to `main` or a version tag, **Then** CI publishes the image to
   the GitHub Container Registry of the repository with the commit and tag, and
   the image records the git commit in `/status`. The workflow pins actions by
   SHA, uses harden-runner and `permissions: packages: write` only on the
   publish job, and builds linux/amd64; linux/arm64 and attestations are added
   when the plan confirms the runners and features are available to this
   private repository.
4. **Given** the image, **Then** it runs without any secret baked in; all
   configuration comes from the environment and mounted files (allowlist, CA
   bundle, network JSON).

---

### User Story 4 - A crash loses nothing (Priority: P2)

The coordinator process is killed while requests are in flight and started
again. Every committed proposal, signature, session and pause survives, no
half-written record exists, and clients recover by retrying.

**Why this priority**: RFC 0003 §10.5 lists the real restart test as missing;
atomic units are a constitution invariant (III).

**Independent Test**: A script starts the server binary, drives concurrent
creates, approves and logins, kills it with SIGKILL, restarts it, and checks
storage invariants and that the same sessions keep working.

**Acceptance Scenarios**:

1. **Given** at least ten kill cycles at randomized offsets during concurrent
   writes, **When** the coordinator restarts each time, **Then** every proposal
   returned to a client before a kill is readable, every signature attached to
   it is present, and SQL checks find no proposal without its first signature,
   no orphan signature or session signer, and no signer recorded twice.
2. **Given** sessions issued and not being changed at the kill, **Then** they
   keep working after restart (a login or join cut off by the kill may already
   have rotated the token, so its old cookie answers `session_changed`, as
   RFC 0003 §4.3 intends).
3. **Given** a request that got no response because of the kill, **When** the
   client retries it, **Then** it succeeds or reports the existing state
   (idempotent create returns the proposal, approve reports
   `proposal_already_signed`), never a duplicate.
4. **Given** a sweep running at the kill, **Then** the restart completes and the
   next sweep acquires its lock (advisory locks die with their connection).
5. **Given** SIGTERM, **Then** in-flight requests complete, new ones are
   refused, and the process exits within the grace period.

### Edge Cases

- A CA bundle with several certificates is accepted; an empty or non-PEM file
  stops startup.
- Errors about TLS never print the password or other query parameters of the
  database URL.
- Metrics recording failures never fail a request.
- A metrics bearer token is never logged.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: Both Postgres connection paths MUST follow the libpq `sslmode`
  ladder (`disable`, `require`, `verify-ca`, `verify-full`, with
  `require`+`sslrootcert` treated as `verify-ca`; `verify-full` checks DNS and IP
  names), MUST refuse `allow`, `prefer`, unknown modes, duplicate or empty
  `sslmode`/`sslrootcert`, `sslrootcert=system`, verifying modes without a CA
  file, multi-host URLs, keyword/value connection strings, and the parameters
  `sslcert`, `sslkey`, `sslcrl`, `sslnegotiation` and `hostaddr`, and MUST apply
  identical verification (the libpq URL is rewritten with the explicit mode).
- **FR-002**: Errors from database configuration MUST NOT contain the password or
  other secret query parameters.
- **FR-003**: Metrics MUST be off by default; when on, they MUST be served on a
  separate listener with an optional bearer token, and MUST cover the families
  of metrics in User Story 2.
- **FR-004**: Metric labels MUST be limited to `family`, `network`,
  `operation`, `method`, `outcome`, `status`, `limit`, `kind`, `reason` and
  `action`, each with a bounded set of values: `operation` is the matched route
  template (unmatched paths are one series), `method` a fixed RPC method name,
  `outcome` and `reason` closed enums (never error text), `network` an
  operator-configured name. RFC 0003 §8 is amended to list these labels.
- **FR-008**: The coordinator MUST stop on SIGTERM and SIGINT by refusing new
  connections, finishing in-flight requests within a bounded drain
  (`GUARDIAN_SHUTDOWN_GRACE_SECS`, default 20) and stopping background tasks.
- **FR-009**: Every request MUST be bounded by a timeout
  (`GUARDIAN_REQUEST_TIMEOUT_SECS`, default 30) that answers with a common error
  body, and pooled database statements by a `statement_timeout`.
- **FR-010**: An invalid metrics address, path or token setting MUST stop
  startup.
- **FR-005**: The repository MUST contain a Dockerfile building a non-root
  runtime image with pinned versions, and a workflow that builds and smoke-tests
  it on pull requests and publishes it to GHCR on `main` and tags.
- **FR-006**: A restart test MUST kill the server process with SIGKILL during
  concurrent writes, restart it, and check the invariants of User Story 4; it
  MUST run in CI.
- **FR-007**: Configuration (README settings list, `docs/contract-changes.md` for
  any client-visible change) and RFC 0003 MUST describe the new settings and the
  image.

### Key Entities

- **TLS mode**: the parsed `sslmode` and CA bundle, shared by both connection
  paths.
- **Metric**: name, kind (counter, histogram, gauge) and its label set.
- **Image**: the published container and its tags.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: An automated test against a TLS Postgres shows the four modes and
  the refusal cases of User Story 1 on both connection paths.
- **SC-002**: An automated scrape after driven traffic finds every metric family
  of User Story 2, and a test fails if any label value contains an identifier
  pattern (`stellar:`, `evm:`, `external:`, `delegated:`, 64-hex strings, URLs).
- **SC-003**: CI builds and smoke-tests the image on every pull request and
  publishes it on `main`.
- **SC-004**: The restart test passes in CI with at least 20 concurrent writers
  killed mid-flight.

## Assumptions

- Postgres TLS is ported from Guardian's implementation (verified chain, host
  name, refusal set), recorded in `PROVENANCE.md`.
- Metrics use the `metrics` crate with the Prometheus exporter, as Guardian does.
- GHCR publishing uses the repository's `GITHUB_TOKEN`; the repository is
  private, so the image is private.
- No Terraform, ECS, DNS or secrets-manager integration in this feature.
- Structured JSON logs are out of scope; logs stay text.
