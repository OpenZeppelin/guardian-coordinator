# Research: Rate limits and background sweeps

## R1. Port Guardian's HTTP limiter into core

**Decision**: Copy `guardian/crates/server/src/middleware/rate_limit.rs` into
`crates/core/src/limits/address.rs` (recorded in `PROVENANCE.md`), keeping its
in-memory fixed-window entries, cleanup task, replica partitioning and
`retry_after` computation. Remove the gRPC layer, the `Stage` dependency
(defaults are Guardian's production values, 200 per second and 5,000 per
minute), and the Miden keys (`account_id` query, `x-pubkey`). Key the burst by
`MatchedPath` (the route template) instead of the raw path.

The layer is a `route_layer` on each family router, so `MatchedPath` is present
and `/status`, `/ready` and unmatched paths are not limited. The client key is
the one `client_key_layer` already computes (address, /64 for IPv6).

**Rationale**: Reuses reviewed code with known behavior and settings; operators
of both services configure the same variables.

## R2. Narrow LIM-17 limits as one `Limits` service in `FamilyState`

**Decision**: `crates/core/src/limits/keyed.rs`: a `KeyedLimiter` (same
fixed-window entry type, per-minute window) with three instances:

| Limit | Key | Default per minute | Where checked |
|---|---|---|---|
| verify | (client key, family, network, signer id from the body) | 10 (`GUARDIAN_RATE_VERIFY_PER_MIN`) | `verify` handler after body parse, before challenge consumption |
| register | session id; (client key, account id) | 10 each (`GUARDIAN_RATE_REGISTER_PER_MIN`) | `register` after `authenticate`, before `network.register` (the chain read) |
| proposal writes | session id | 60 (`GUARDIAN_RATE_PROPOSAL_WRITES_PER_MIN`) | `create` and `approve` after `authenticate`, before admission or signature checks |

Each limit is divided by `GUARDIAN_MAX_REPLICAS` like the address limits. A
refusal is `CommonError::RateLimitExceeded {retry_after_secs}`, which already
maps to 429 with `meta.retry_after_secs`.

**Rationale**: The handlers are generic over the family, so one placement
covers both families. Checking before the chain read stops RPC amplification.

## R3. Sweep cutoff on the network interface

**Decision**: Add to `Network`:

```rust
fn expiry_cutoff(&self, network: &str) -> impl Future<Output = Result<SweepCutoff, Self::Error>> + Send;

pub struct SweepCutoff { pub network_identity: String, pub expired: ExpiredBefore }
pub enum ExpiredBefore { LedgerAtOrBelow(i64), UnixMsAtOrBelow(i64) }
```

Stellar returns the configured network id (hex) and `LedgerAtOrBelow(L)` from
`latest_ledger()` through the passphrase-checked client; a failure is an error,
and the sweep skips the network. EVM returns the chain id and
`UnixMsAtOrBelow(now_ms)`.

## R4. Sweep runner in core

**Decision**: `crates/core/src/sweep.rs`, spawned by `build_app` with each
family's `Arc<N>`, every `GUARDIAN_SWEEP_INTERVAL_SECS` (default 3,600, at least
60). Per (family, network):

1. Take a connection and `pg_try_advisory_lock(key)` with a key derived from
   `"sweep:<family>:<network>"`; if not acquired, skip (another instance runs).
2. Read the cutoff; on error, unlock and skip.
3. Loop `DELETE FROM proposals WHERE instance_id IN (SELECT instance_id FROM
   proposals WHERE family=$1 AND network=$2 AND network_identity=$3 AND
   expires_at_ledger <= $4 LIMIT 500)` (or `expires_at_ms`), each in its own
   short transaction, until fewer than 500 rows go; signatures go by `ON DELETE
   CASCADE`.
4. `pg_advisory_unlock` and log the count (no identifiers).

Then, under its own lock key, delete expired challenges, and sessions that are
expired or revoked (signers cascade), in batches. A new migration adds
`sessions_revoked (revoked_at) WHERE revoked_at IS NOT NULL`.

The 720-ledger rule is not part of the cutoff (spec: Q15 deviation kept).

**Rationale**: Uses the existing expiry indexes; short transactions keep
locks brief; the session-level advisory lock gives one runner per network
without a leader service.

## R5. Testing

- Unit tests for the ported limiter (existing Guardian tests, adapted) and the
  keyed limiter.
- e2e (`crates/server/tests/limits.rs`): low limits through `StartOptions`;
  address burst with two client addresses (`X-Forwarded-For`), verify per
  (address, signer), register per session and per (account, address), proposal
  writes per session; a 429 makes no chain read (count RPC calls through the
  proxy of feature 004 or check the challenge is still open); `/status` never
  limited.
- Postgres tests (`crates/core/tests/postgres_sweep.rs`): expired proposals of
  both kinds deleted, active kept, other network identity and unconfigured
  network kept, failed cutoff deletes nothing, two concurrent runs, batches over
  500, challenges and sessions.
- Local Stellar: a proposal created near expiry is gone after a sweep run
  triggered in the test (a `run_once` entry point).

## R6. Decisions from the plan review

These override the sections above where they differ.

- **Port size and shape.** Port only the limiter core (fixed-window entries,
  burst and sustained checks, cleanup, `retry_after` as the time left in the
  window, at least 1 s; Guardian uses a fixed 1 s or 60 s), about 250 lines, as an `axum::middleware::from_fn_with_state`
  middleware that reads the `ClientKey` extension. Not ported: `Stage`,
  metrics, `GuardianError`, the gRPC and tonic parts, Guardian's own IP
  extractor, `tower::Layer`.
- **Layer order.** In `crates/core/src/family.rs` the limiter is added with
  `route_layer` before `.layer(client_key_layer)`, so `client_key_layer` runs
  first and the limiter sees the `ClientKey`. A test fails if the limiter ever
  falls back to the shared key for a normal request.
- **Replicas.** Each per-instance limit is `max(1, limit / replicas)`. An invalid
  `GUARDIAN_MAX_REPLICAS` (not a positive integer) stops startup.
- **Verify key.** Built from `network.signer_id(&parse_login_signer(..))` after
  `check_network`, so a re-encoded signer id cannot get a fresh bucket; still
  before `open_challenge` and `commit_login`. The handler gains an
  `Extension<ClientKey>` argument.
- **Session limits.** Checked immediately after `authenticate` in register,
  create and approve (approve's `load_active` reads the chain).
- **OpenAPI.** 429 is added to the error sets of verify, logout, register,
  create, approve, cancel and the reads; the documents are regenerated and the
  snapshot test updated.
- **Advisory locks.** The sweep takes its lock on a dedicated connection made
  with `AsyncPgConnection::establish` (as the migration lock does), never a
  pooled one, so a lock can never return to the pool. Keys are the first 8
  bytes of SHA-256 of `"coordinator.sweep:<family>:<network>"` and
  `"coordinator.sweep:auth"`, checked in a test not to equal the existing
  advisory lock keys (`auth/store.rs`, `storage/mod.rs`).
- **Identity values.** Stellar `hex::encode(network_id)` (lowercase), EVM
  `chain_id.to_string()` (decimal), exactly as the load path stores them.
- **Testability.** `sweep::run_once` takes precomputed
  `(family, network, Result<SweepCutoff, ()>)` items, so Postgres tests need no
  `Network` implementation. "Two concurrent runs" is tested by holding the lock
  from the test's own connection and asserting the run is skipped. "No chain
  read" is shown by the challenge staying open (verify) and by counting only
  `getLedgerEntries` and `simulateTransaction` (register). Burst limits are
  tested in unit tests only; e2e tests use per-minute limits. The local-network
  test polls until the latest ledger reaches `E`.
- **Config naming.** The new config struct is `RateLimitConfig` and `SweepConfig`
  (the existing `ProposalLimits` keeps its name); `StartOptions` gains fields for
  both.
- **Docs.** The README warns that a CDN in front of the load balancer makes the
  rightmost `X-Forwarded-For` the CDN's address; the contract-changes row "No
  per-endpoint rate limits yet" is removed. The shared-key fallback logs at most
  once a minute. List, get, executable and cancel are limited only by the
  address limits (within LIM-17), noted in the README.
