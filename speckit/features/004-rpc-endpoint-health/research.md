# Research: RPC endpoint identity and health

## R1. One endpoint state machine in `network-api`, used by both RPC clients

**Decision**: Add `crates/network-api/src/endpoints.rs` with
`EndpointIdentity`, a per-URL record `{verdict: Unchecked | Matches | Mismatch,
checked_at: Option<Instant>}` behind a `std::sync::Mutex` that is never held
across an await. It exposes:

- `usable_now() -> Usable::{Yes, No, CheckFirst}` for the request path;
- `due(now, recheck) -> bool` for the prober;
- `record(verdict, started_at) -> Transition` that returns `BecameMismatch`,
  `Recovered` or `Unchanged`, so the caller logs once per transition. A result
  whose `started_at` is older than the stored `checked_at` is ignored, so a slow
  inline first check cannot overwrite a newer probe result.
- a transport failure records nothing: the verdict and `checked_at` stay as
  they were, so `due` stays true and the next probe round retries the URL.

`SorobanRpc` and `EvmRpc` keep their own HTTP calls (`getNetwork` passphrase,
`eth_chainId`) and replace their `tokio::sync::Mutex` identity fields with this
type.

**Rationale**: Both clients have the same gap and the same shape; the core rule
(no reads through a mismatched URL, transport failures leave the URL unchecked,
log on transitions) lives once and is unit tested once. `network-api` already
holds shared types both families use (`CredentialUrl`, `CommonError`), and
constitution II allows shared mechanisms that are not family specific.

**Alternatives**: copying the logic into both clients (drift risk); a generic
RPC client in core (core must not know families' methods).

## R2. Request path never waits for a recheck

**Decision**: On a request, a `Matches` URL is used, a `Mismatch` URL is skipped,
and an `Unchecked` URL is checked inline before its first read (NET-6 MUST).
Two requests that both find a URL unchecked may both check it; that is two
`getNetwork` calls, harmless, and avoids holding a lock across HTTP. Rechecks
happen only in the prober.

**Rationale**: The review found the current async mutex is held across the HTTP
check, so a slow URL stalls every request behind it. Dropping the lock removes
that stall.

## R3. The prober checks every URL concurrently, with a bounded timeout

**Decision**: `Network::probe(network, budget)` returns `ProbeReport {usable:
u32, total: u32}` instead of `Result<(), E>`, and `Network::rpc_url_count(network)`
gives the total without a call. Each family probes its URLs with
`futures::future::join_all`; each URL's work (identity recheck if due, then one
read through that URL alone: `getLatestLedger`, `eth_blockNumber`) runs inside
its own `tokio::time::timeout(budget)`, and a URL that times out counts as
unusable without affecting the others. `budget = min(rpc_timeout, probe_interval
* 2 / 3)`. The registry keeps a backstop timeout of one probe interval per
network; a backstop timeout records `usable: 0` with the total from
`rpc_url_count`. Networks are probed concurrently.

The probe's chain head is not kept: feature 005's sweep reads its own cutoff,
and EVM consumption uses the finalized block, so this read must not be reused
for it.

Health: `total == 0` cannot happen (config requires URLs); `usable == total` is
`healthy`; `0 < usable < total` is `degraded`; `usable == 0` is `unavailable`;
an observation older than the maximum age is `unknown`. Single-URL networks
cannot be `degraded`.

**Rationale**: FR-004 and the review's point that sequential probes with 10 s
RPC timeouts cannot finish within one interval.

## R4. Recheck interval setting

**Decision**: `GUARDIAN_RPC_IDENTITY_RECHECK_SECS` (default 3,600), carried in
`HealthConfig.identity_recheck` and validated in `HealthConfig::new` (at least
the probe interval, at most 3,600), so tests that build the config directly get
the same check. `AppConfig::from_env` parses it; a bad value stops startup.

## R5. NET-14: read at startup in `build_app`, re-read with the recheck

**Decision**: `StellarFamily::check_entry_ttl() -> Vec<EntryTtlCheck>` reads
`CONFIG_SETTING_STATE_ARCHIVAL` per network with one `getLedgerEntries` call and
decodes `ConfigSettingEntry::StateArchival(settings).max_entry_ttl`.

- `build_app` calls it after building the families and before `spawn_prober`,
  so a failed start leaves no background tasks. The whole read is bounded by one
  timeout (30 s). `Fits` passes; `TooLong {network, lifetime, max_entry_ttl}`
  returns an error and startup fails; `NotRead {network}` logs a warning with no
  RPC error text.
- An absent entry or one that does not decode counts as `NotRead`.
- The Stellar family keeps a last-checked time per network and re-runs the check
  from its probe once per recheck interval, logging an error for `TooLong`
  without stopping.
- Boundary: `lifetime ≤ maxEntryTTL` passes (the derivation is in the spec,
  FR-007).

The pure decoder `ledger::max_entry_ttl(&LedgerEntryData) -> Option<u32>` runs
against `live/state-archival-settings` in `vectors.rs` (expected `max_entry_ttl`
3,110,400 and `min_temporary_ttl` 720), which leaves `NOT_RUN`; the
`live_recorded_state` count rises from 23 to 24.

## R6. No URL in any log

**Decision**: Every RPC error path already maps reqwest errors to an opaque
`Failed`; the new code keeps that. A test in `crates/server/tests` (which has
`tracing-subscriber`) captures the tracing output of a mismatch, a transport
failure and a NET-14 warning with a URL containing a marker host, and asserts
the marker never appears.

## R7. Test proxy for endpoint switching

**Decision**: `crates/server/tests/common/rpc_proxy.rs`: an axum server on
`127.0.0.1:0` that forwards JSON-RPC bodies to a target URL, with a shared mode:
`Forward`, `WrongNetwork` (answers `getNetwork` with another passphrase and
`eth_chainId` with another id, and answers every other method with 503, so a
regression that reads through it fails visibly), and `Down` (503). It counts
every non-identity call it receives, from requests and probes alike. A test
waits for `/status` to show 1 of 2 usable, resets the counter, sends requests,
and asserts the counter stays 0. e2e tests start the coordinator with two URLs
per network, `[proxy, real]`, a probe interval of 1 s, a per-URL budget of
600 ms and a recheck of 2 s through `StartOptions`; the tests are `#[ignore]`d so
`scripts/test-e2e.sh` runs them.

## R8. Status and clients

**Decision**: `NetworkHealth` gains `rpc_urls_usable` and `rpc_urls_total`
(always present) and `HealthStatus::Degraded`. `/status` is not in the OpenAPI
documents, so the change is recorded in `docs/contract-changes.md`. The Stellar
client's `GuardianStellarDomainStatus` gains `health:
GuardianNetworkHealth[]` parsed from `domains.stellar.health` (status enum,
`observedAt`, `lastSuccessAt`, `observationAgeMs`, `rpcUrlsUsable`,
`rpcUrlsTotal`); the EVM client has no status call, so it is untouched.
