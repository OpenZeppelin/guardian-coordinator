---
description: "Task list for RPC endpoint identity and health"
---

# Tasks: RPC endpoint identity and health

**Input**: `speckit/features/004-rpc-endpoint-health/` (spec.md FR-001 to FR-011, SC-001 to SC-006; plan.md; research.md R1 to R8)

**Tests**: required (constitution VI). Each phase writes its tests first.

## Phase 1: Foundation

- [x] T001 Write `crates/network-api/src/endpoints.rs` tests first: unchecked is `CheckFirst`; `Matches` usable; `Mismatch` not usable; a transport failure records nothing (verdict and `checked_at` unchanged, still due); `due` is true when unchecked or older than the recheck; `record` returns `BecameMismatch` once, `Unchanged` on repeats, `Recovered` on the way back; a result older than the stored one is ignored
- [x] T002 Implement `EndpointIdentity` (std mutex, no await while held) and export it
- [x] T003 Change `Network::probe(network, budget)` to return `ProbeReport {usable, total}` and add `rpc_url_count`; `HealthStatus::Degraded`; `NetworkHealth` gains `rpc_urls_usable`, `rpc_urls_total`; the registry probes networks concurrently with a per-network backstop of one interval (records usable 0 with the known total); `HealthConfig.identity_recheck` validated in `HealthConfig::new`; update `crates/core/src/health.rs` tests (healthy, degraded, unavailable, unknown, single URL never degraded, a backstop timeout)

## Phase 2: User Story 1 - Identity rechecks (P1)

- [x] T004 [US1] `crates/stellar/src/rpc.rs`: endpoints use `EndpointIdentity`; request path per R2; `probe_urls(recheck, budget)` concurrently rechecks due URLs and reads `getLatestLedger` through each URL alone, each URL inside its own timeout; log one error per `BecameMismatch` (network, served passphrase, no URL) and info on `Recovered`
- [x] T005 [P] [US1] `crates/evm/src/rpc.rs`: the same with `eth_chainId` and `eth_blockNumber`
- [x] T006 [US1] Families: `probe` returns the report from `probe_urls`; unit tests with a stub HTTP server for each family (mismatch skipped on requests, transport failure retried next request, recovery, one hung URL leaves the network `degraded`); add `axum` as a dev-dependency of `coordinator-stellar` and `coordinator-evm`
- [x] T007 [US1] `crates/server/tests/common/rpc_proxy.rs` (R7) and `StartOptions` fields for URL lists, probe interval and recheck
- [x] T008 [US1] `crates/server/tests/rpc_endpoints.rs` (`#[ignore]`, run by `test-e2e.sh`): for each family, `[proxy, real]`; switch the proxy to `WrongNetwork`; wait for 1 of 2 usable, reset the counter, send requests: they succeed and the counter stays 0; switch back; after one recheck the proxy receives reads again (SC-001, SC-002)

## Phase 3: User Story 2 - Degraded health (P1)

- [x] T009 [US2] In `rpc_endpoints.rs`: `Down` on the proxy gives `degraded` with 1 of 2; a single-URL network goes `unavailable`; restore gives `healthy`; the other family's health and `/ready` unchanged; `/status` JSON contains neither proxy nor real host (SC-003, SC-005)
- [x] T010 [P] [US2] `packages/stellar-client`: `GuardianNetworkHealth` type and parser for `domains.stellar.health` (optional), with unit tests; README status line

## Phase 4: User Story 3 - NET-14 (P2)

- [x] T011 [US3] `ledger::max_entry_ttl` decoder (and `min_temporary_ttl` for the vector); `vectors.rs` runs `live/state-archival-settings` (remove from `NOT_RUN`; `live_recorded_state` count 23 to 24; 385 of 422)
- [x] T012 [US3] `StellarFamily::check_entry_ttl` with one 30 s timeout over the read, called in `build_app` before `spawn_prober` (`TooLong` fails startup with network and both values; `NotRead` warns); per-network last-checked time and re-read from the probe once per recheck interval
- [x] T013 [US3] In `crates/server/tests/rpc_endpoints.rs` (Postgres and Stellar from `test-e2e.sh`): read the local `maxEntryTTL`; `build_app` with lifetime `max + 1` fails naming the network, `max` succeeds; with every URL down (proxy `Down`) it starts and warns (SC-004)

## Phase 5: Polish

- [x] T014 `GUARDIAN_RPC_IDENTITY_RECHECK_SECS` in `AppConfig::from_env`; README settings list
- [x] T015 Log capture test in `crates/server/tests` (R6): no marker URL in mismatch, transport and NET-14 logs
- [x] T016 Docs: `docs/contract-changes.md` (status fields, `degraded`), RFC 0003 §4.2 (degraded built) and new §10.12, `GATE0.md` not-built list, summary coverage 385
- [x] T017 Full validation (fmt, clippy, cargo test, openapi check, postgres, stellar-local, e2e, both client scripts, npm, TLA, actionlint); no em-dashes; mark tasks done

## Dependencies

T001-T003 first. US1 (T004-T008) before US2's e2e (T009). US3 independent after T003. Polish last.
