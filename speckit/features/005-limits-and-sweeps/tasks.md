---
description: "Task list for rate limits and background sweeps"
---

# Tasks: Rate limits and background sweeps

**Input**: `speckit/features/005-limits-and-sweeps/` (spec.md FR-001 to FR-010, SC-001 to SC-006; plan.md; research.md R1 to R5)

**Tests**: required; each phase writes its tests first. Feature 004 lands first. research.md R6 records the plan-review decisions and overrides earlier sections where they differ.

## Phase 1: User Story 1 - Rate limits (P1)

- [x] T001 [US1] Port Guardian's limiter to `crates/core/src/limits/address.rs` (R1): drop gRPC, `Stage` and Miden keys; key the burst by `MatchedPath`; keep its unit tests, adapted; record in `PROVENANCE.md`
- [x] T002 [US1] `crates/core/src/limits/keyed.rs` and `LimitsConfig` (env names of R2, `GUARDIAN_MAX_REPLICAS` partitioning, enabled switch with a startup warning when off); unit tests
- [x] T003 [US1] Apply the address layer as a `route_layer` on family routers (`crates/core/src/family.rs`); `/status`, `/ready` and unmatched paths unlimited; a request with no client key uses one shared key and logs
- [x] T004 [US1] Verify limit in `crates/core/src/auth/handlers.rs` after body parse, before challenge consumption; register and write limits in `crates/core/src/proposals/handlers.rs` after `authenticate`, before any chain call
- [x] T005 [US1] `crates/server/tests/limits.rs` (SC-001, SC-002): two addresses via `X-Forwarded-For`; each LIM-17 limit; the verify 429 leaves the challenge open; a register 429 makes no chain read; another address unaffected; `/status` unlimited
- [x] T006a [US1] Add 429 to the OpenAPI error sets of verify, logout, register, create, approve, cancel and reads; regenerate `docs/openapi/*.json`; update the snapshot test
- [x] T006 [US1] Config from env in `crates/server/src/lib.rs`; README configuration table and the ingress requirement; `docs/contract-changes.md`

## Phase 2: User Story 2 - Proposal sweep (P1)

- [x] T007 [US2] `Network::expiry_cutoff` and `SweepCutoff` in `crates/network-api/src/network.rs`; Stellar (latest ledger, configured network id) and EVM (clock, chain id) implementations with unit tests
- [x] T008 [US2] Batch delete in `crates/core/src/proposals/store.rs` filtered by family, network, network identity and cutoff, 500 per transaction
- [x] T009 [US2] `crates/core/src/sweep.rs`: interval, per-network session-level advisory lock, skip on cutoff error, counts logged; `run_once` for tests; spawned in `build_app`
- [x] T010 [US2] `crates/core/tests/postgres_sweep.rs` (SC-004, SC-005): expired deleted with signatures, active kept, other identity and unconfigured network kept, failed cutoff deletes nothing, two concurrent runs, more than 500 rows
- [ ] T011 [US2] Local-network e2e: a Stellar proposal expires, `run_once` deletes it without the account being loaded; an EVM proposal on Anvil the same (SC-003)

## Phase 3: User Story 3 - Challenges and sessions (P2)

- [x] T012 [US3] Migration: `sessions_revoked` partial index; batch deletes of expired challenges and expired or revoked sessions in `crates/core/src/auth/store.rs`, under their own lock key in the sweep
- [x] T013 [US3] Postgres tests (SC-006): expired deleted, live usable, a request racing the delete gets `authentication_failed` or succeeds

## Phase 4: Polish

- [x] T014 Docs: RFC 0003 §10.13 and §10.4 table, `GATE0.md` not-built list, summary; `GUARDIAN_SWEEP_INTERVAL_SECS` in the README
- [x] T015 Full validation; no em-dashes; mark tasks done

## Dependencies

Phase 1 and Phase 2 are independent of each other; Phase 3 needs T009.
