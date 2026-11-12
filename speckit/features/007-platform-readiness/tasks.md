---
description: "Task list for platform readiness"
---

# Tasks: Platform readiness

**Input**: spec.md (FR-001 to FR-010, SC-001 to SC-004), plan.md, research.md R1 to R6. Tests first in each phase.

## Phase 1: User Story 1 - Postgres TLS (P1)

- [x] T001 [US1] Workspace deps; port `tls.rs` (R1) with unit tests for every accepted and refused URL and for secret-free errors; `PROVENANCE.md`
- [x] T002 [US1] Pool connector and libpq URL normalization in `storage/mod.rs`; both paths share one parsed plan
- [x] T003 [US1] `scripts/test-postgres-tls.sh` (generated CA, TLS Postgres) and `crates/core/tests/postgres_tls.rs` (all modes on both paths, host name mismatch, other CA); CI postgres job (SC-001)

## Phase 2: User Story 2 - Metrics (P1)

- [x] T004 [US2] `metrics/config.rs`, `names.rs`, `recorder.rs`, listener with bearer token; config refusals (FR-010)
- [x] T005 [US2] HTTP middleware (route template, status class, error code, in flight)
- [x] T006 [P] [US2] RPC metrics in both clients (method, outcome enum, duration, fallbacks, identity mismatches)
- [x] T007 [P] [US2] Health, limiter, sweep, deletions by reason, pool gauges, operator actions
- [x] T008 [US2] e2e `crates/server/tests/metrics.rs` (SC-002, label pattern check); RFC 0003 §8 amended

## Phase 3: Shutdown and timeouts (FR-008, FR-009)

- [x] T009 `request_timeout` common code (registry, OpenAPI, both TS clients' lists and tests)
- [x] T010 Timeout layer and `statement_timeout`; graceful shutdown in `main.rs` with cancellable background tasks

## Phase 4: User Story 3 - Image (P1)

- [x] T011 [US3] `Dockerfile`, `.dockerignore`, `scripts/test-image.sh`
- [x] T012 [US3] `.github/workflows/image.yml` (PR build and smoke; publish on main and tags) (SC-003)

## Phase 5: User Story 4 - Restart (P2)

- [x] T013 [US4] `crates/server/tests/restart.rs` (10 SIGKILL cycles, 20 writers, SQL invariants, SIGTERM drain) (SC-004)

## Phase 6: Polish

- [x] T014 README settings, `docs/contract-changes.md`, RFC 0003 §10.15, `GATE0.md`
- [x] T015 Full validation; no em-dashes; mark tasks done
