# Implementation Plan: Platform readiness

**Branch**: `007-platform-readiness` | **Date**: 2026-11-09 | **Spec**: [spec.md](spec.md)

## Summary

- **Postgres TLS:** port Guardian's `sslmode` ladder to both connection paths,
  using rustls with a chain-only verifier for `verify-ca` (R1).
- **Metrics:** Prometheus metrics on a separate listener with a bounded label
  set, instrumented at the HTTP, RPC, health, limiter, sweep, lifecycle, pool and
  operator layers (R2).
- **Shutdown and timeouts:** graceful SIGTERM and SIGINT handling, a request
  timeout and a statement timeout (R3).
- **Image:** a non-root image, plus a workflow that builds and smoke-tests it on
  pull requests and publishes it to GHCR from `main` (R4).
- **Restart test:** a SIGKILL restart test with SQL invariants (R5).

## Technical Context

**Language/Version**: Rust 1.98.1
**Primary Dependencies**: new: `rustls`, `rustls-pemfile`, `tokio-postgres`, `tokio-postgres-rustls`, `metrics`, `metrics-exporter-prometheus`, `tokio-util` (if not present)
**Storage**: Postgres (no schema change)
**Testing**: unit, TLS Postgres script, e2e (metrics, restart), image smoke
**Project Type**: web service
**Constraints**: no identifiers or URLs in metric labels or logs; metrics off by default
**Scale/Scope**: about 1,500 lines of Rust (half ported), a Dockerfile, two scripts, one workflow

## Constitution Check

| Principle | Status |
|---|---|
| I. Product Boundary | Pass |
| II. Network Isolation | Pass: per-network labels; no shared failure path |
| III. Atomic records | Pass: the restart test checks atomic units |
| IV. Stable errors | `request_timeout` registered in both families and both TS clients |
| V. Contract propagation | Pass: OpenAPI, README, RFC §8 amended |
| VI. Evidence | Pass |

## Project Structure

```text
crates/core/src/storage/{mod.rs,tls.rs}        TLS plan, pool connector, statement timeout
crates/core/src/metrics/{mod,config,names,recorder}.rs
crates/core/src/http.rs                         request timeout layer, metrics middleware
crates/stellar/src/rpc.rs, crates/evm/src/rpc.rs  RPC metrics
crates/core/src/{health.rs,limits,sweep.rs,proposals/store.rs,operator/store.rs}  metrics
crates/network-api/src/error.rs                 request_timeout
crates/server/src/{lib.rs,main.rs}              config, graceful shutdown
crates/server/tests/{metrics.rs,restart.rs}, crates/core/tests/postgres_tls.rs
scripts/{test-postgres-tls.sh,test-image.sh}, Dockerfile, .dockerignore
.github/workflows/{ci.yml,image.yml}
docs: README, docs/contract-changes.md, RFC 0003 §8 and §10.15, GATE0.md, PROVENANCE.md
```

## Complexity Tracking

None.
