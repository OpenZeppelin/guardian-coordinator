---
description: "Task list for the Stellar acceptance scenarios on the local profile"
---

# Tasks: Stellar acceptance scenarios on the local profile

**Input**: spec.md (FR-001 to FR-006, SC-001 to SC-003), plan.md (R1 to R8).

## Phase 1: Harness

- [x] T001 Copy `nested-transfer.wasm` (SHA-256 checked) into `crates/stellar/tests/contracts/`; `PROVENANCE.md`; deploy it in `scripts/stellar-local.sh`; export `STELLAR_LOCAL_NESTED_TRANSFER` and `STELLAR_LOCAL_FRIENDBOT_URL`
- [x] T002 `common/stellar_submit.rs`: `SourceAccount::funded`, `prepare` for any call and rule-id list, `signed_by`, `simulation_error`, `execute`, `view`, `invoke`, `deploy_account`, `fund`, signer and policy values; `prepare_transfer` keeps its behavior
- [x] T003 `StartOptions::stellar_networks` (none, one or several networks)

## Phase 2: User Story 2 - Missing scenarios (P1)

- [x] T004 [US2] AS-2.3, AS-5.1, AS-6.2, AS-6.3, AS-16, AS-17.2, AS-20, AS-21 on the fixture account
- [x] T005 [US2] AS-10, AS-12, AS-13 on accounts the test deploys
- [x] T006 [US2] AS-18, AS-24.1 to AS-24.5 on a two-rule account; AS-24.6 with 17 keys
- [x] T007 [US2] AS-15.1 with two configured networks; AS-22 through the RPC proxy
- [x] T008 [US2] Fix what the scenarios expose: `stellar_session_network_mismatch` (R4)

## Phase 3: User Story 3 - Status (P2)

- [x] T009 [US3] Omit a family without networks from `domains` (R5); AS-1.2 test; AS-1.1 test checks passphrase, network id and allowlists

## Phase 4: User Story 1 - Scenario map (P1)

- [x] T010 [US1] `crates/server/tests/acceptance_map.rs`; remove one row once by hand to see it fail (SC-002)

## Phase 5: User Story 4 - Round trips (P3)

- [x] T011 [US4] `crates/server/tests/stellar_round_trips.rs` (R8)

## Phase 6: Polish

- [x] T012 Feature 005 T011: the EVM half of the sweep e2e test
- [x] T013 README, `docs/contract-changes.md`, RFC 0003 §10.16, `GATE0.md`
- [x] T014 Full validation, e2e three times on one fixture (SC-001); no em-dashes; mark tasks done
