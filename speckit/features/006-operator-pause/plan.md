# Implementation Plan: Operator login and account pause

**Branch**: `006-operator-pause` | **Date**: 2026-11-09 | **Spec**: [spec.md](spec.md)

## Summary

This feature adds a family-neutral operator module in core:
- Ed25519 challenge login checked against a file allowlist that is reread on
  every call;
- an operator session cookie;
- account listing and detail;
- pause and unpause under the account-row lock that create, approve and cancel
  already take, with an `operator_actions` audit table.

It needs one migration: three tables and a `paused_by` column. The existing pause
gate stays the only place that refuses mutations (research R1 to R11).

## Technical Context

**Language/Version**: Rust 1.98.1
**Primary Dependencies**: existing (`axum`, `diesel-async`, `ed25519-dalek` via the network API or core, `sha2`, `base64`)
**Storage**: Postgres, one migration
**Testing**: unit, Postgres, e2e
**Project Type**: web service
**Constraints**: no operator data in `/status` or signer responses; fail closed on allowlist errors; no CORS on `/operator/*`
**Scale/Scope**: about 1,200 lines of Rust and 800 of tests

## Constitution Check

| Principle | Status |
|---|---|
| I. Product Boundary | Pass: no chain reads or writes. |
| II. Network Isolation | Pass: family-neutral module, no family branching. |
| III. Explicit Lifecycles | Pass: pause is one atomic unit with its audit row, ordered by the account-row lock. |
| IV. Explicit Authentication | Pass: own message tag, single-use challenges, per-call allowlist check; new error code registered. |
| V. Contract Propagation | Pass: `docs/openapi/openapi-operator.json` generated and checked; README, RFC, contract changes. |
| VI. Evidence | Pass: Postgres and e2e tests for both families. |

## Project Structure

```text
crates/core/src/operator/{mod,allowlist,message,store,handlers,cursor}.rs
crates/core/migrations/2026-11-10-000001_operator/{up,down}.sql
crates/core/src/storage/schema.rs           new tables, accounts.paused_by
crates/core/src/proposals/store.rs          set_pause, account listing and detail
crates/core/src/sweep.rs                    operator challenges and sessions
crates/core/src/openapi.rs                  operator document
crates/network-api/src/error.rs             operator_forbidden
crates/server/src/lib.rs                    config, mount outside CORS
crates/server/tests/operator.rs, crates/core/tests/postgres_operator.rs
docs: README, docs/contract-changes.md, RFC 0003 §7 and §10.14, GATE0.md
```

## Complexity Tracking

None.
