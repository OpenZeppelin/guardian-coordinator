# Implementation Plan: Rate limits and background sweeps

**Branch**: `005-limits-and-sweeps` | **Date**: 2026-11-09 | **Spec**: [spec.md](spec.md)
**Input**: Feature specification from `speckit/features/005-limits-and-sweeps/spec.md`

## Summary

- **Rate limits**:
  - Guardian's per-address limiter is ported into core and applied to every
    family route.
  - The three LIM-17 limits (verify; register; create and approve) are checked
    in the generic handlers, before any chain read.
- **Background sweep**: core runs a sweep per (family, network) that deletes
  expired proposals in small batches.
  - The network supplies the cutoff through a new `expiry_cutoff` method.
  - An advisory lock makes sure only one instance sweeps a network at a time.
  - The same task removes expired challenges, and expired or revoked sessions.

## Technical Context

**Language/Version**: Rust 1.98.1
**Primary Dependencies**: existing (`axum` `MatchedPath`, `diesel-async`, `tokio`)
**Storage**: Postgres; one migration (index on revoked sessions)
**Testing**: unit, Postgres tests, e2e, local Stellar
**Target Platform**: Linux server
**Project Type**: web service
**Performance Goals**: limiter check O(1) in memory; sweep batches of 500 in short transactions
**Constraints**: no limit keyed by signer or account without the client address; no chain read before a limit check
**Scale/Scope**: about 900 lines of Rust (half ported) and 600 of tests

## Constitution Check

| Principle | Status |
|---|---|
| I. Product Boundary | Pass: the sweep reads only the latest ledger. |
| II. Network Isolation | Pass: the cutoff comes from each family; core only runs the sweep. |
| III. Explicit Lifecycles | Pass: deletions only for expired, configured-identity proposals; a failed read deletes nothing; whole proposals deleted. |
| IV. Stable Boundary Errors | Pass: existing `rate_limit_exceeded`. |
| V. Contract Propagation | Pass: 429s already in OpenAPI per operation; config documented; `docs/contract-changes.md` row for limits. |
| VI. Evidence | Pass: Postgres, e2e and local-network tests. |

## Project Structure

```text
crates/core/src/limits/{mod,address,keyed}.rs  ported limiter, keyed limits, config
crates/core/src/family.rs                      route_layer on family routers
crates/core/src/auth/handlers.rs               verify limit
crates/core/src/proposals/handlers.rs          register and write limits
crates/core/src/sweep.rs                       runner, advisory locks, batches
crates/core/src/proposals/store.rs, auth/store.rs  batch delete functions
crates/core/migrations/<new>                   sessions_revoked index
crates/network-api/src/network.rs              expiry_cutoff, SweepCutoff
crates/stellar/src/family.rs, crates/evm/src/family.rs  expiry_cutoff
crates/server/src/lib.rs                       config from env, spawn sweep
crates/server/tests/limits.rs, crates/core/tests/postgres_sweep.rs
PROVENANCE.md, README.md, docs/contract-changes.md, RFC 0003 §10.13, GATE0.md
```

## Ordering with feature 004

Both features change `Network` (004: `probe`, 005: `expiry_cutoff`) and
`build_app`. 004 is implemented first; 005 builds on it.

## Complexity Tracking

None.
