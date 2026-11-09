---
description: "Task list for operator login and account pause"
---

# Tasks: Operator login and account pause

**Input**: spec.md (FR-001 to FR-010, SC-001 to SC-006), plan.md, research.md R1 to R12 (R12 overrides). Tests first in each phase.

## Phase 1: Foundation

- [x] T001 Migration `2026-11-10-000001_operator` (R5, plus `accounts (created_at, account_id)` index) and `schema.rs`; `scripts/check-schema.sh` applies every migration in order; `tests/sql/schema_checks.sql` checks the new tables
- [x] T002 Operator-only error type implementing `WireError` with `operator_forbidden` (403, `meta.permission` or `meta.reason`) and its own code list (R12)
- [x] T003 [P] `operator/message.rs` (R3) with unit tests, including that the Stellar session tag never appears
- [x] T004 [P] `operator/allowlist.rs` (R4) with unit tests (strict parse, unknown permission, duplicate key, empty file)
- [x] T005 [P] `operator/cursor.rs` (R9) with unit tests

## Phase 2: User Story 1 - Login (P1)

- [x] T006 [US1] `operator/store.rs`: issue challenge with bounds, consume once, create session, load session, revoke, audit insert
- [x] T007 [US1] `operator/handlers.rs`: challenge, verify, logout, session; session middleware with the allowlist reread, revocation on removal, permission check, Origin check (R7, R8)
- [x] T008 [US1] Reshape `http::finish` (R12); mount under `/operator/` outside CORS with `client_key_layer`, the address limiter and an operator verify limit, when `GUARDIAN_OPERATOR_ALLOWLIST_PATH` is set; config (`GUARDIAN_OPERATOR_ORIGINS`, `GUARDIAN_OPERATOR_SESSION_TTL_SECS`); startup fails on a bad allowlist
- [x] T009 [US1] e2e `crates/server/tests/operator.rs` login cases (SC-001, SC-002, SC-006)

## Phase 3: User Story 2 - Pause (P1)

- [x] T010 [US2] `ProposalStore::set_pause` (R6) and `paused_by`; Postgres tests for first-writer, audit row, and pause vs create ordering (SC-004, SC-005)
- [x] T011 [US2] Pause and unpause handlers; e2e on both families: create, approve and cancel refused with the reason, reads work, re-register keeps the pause, unpause restores (SC-003)

## Phase 4: User Story 3 - Listing (P2)

- [x] T012 [US3] Listing and detail queries and handlers; e2e for filters, pagination, cursor mismatch, 403 without `dashboard:read`

## Phase 5: Polish

- [x] T013 Sweep of operator challenges and sessions (feature 005 task)
- [x] T013a Operator config fields in `crates/server/tests/common/mod.rs` `StartOptions`
- [x] T014 `openapi-operator.json` generated and checked; README settings; `docs/contract-changes.md`; RFC 0003 §7 and §10.14; `GATE0.md`
- [x] T015 Full validation; no em-dashes; mark tasks done
