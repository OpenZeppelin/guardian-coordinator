# Implementation Plan: RPC endpoint identity and health

**Branch**: `004-rpc-endpoint-health` | **Date**: 2026-11-09 | **Spec**: [spec.md](spec.md)
**Input**: Feature specification from `speckit/features/004-rpc-endpoint-health/spec.md`

## Summary

Three changes, all in the RPC layer:

- **Identity rechecks**: each URL's identity is rechecked hourly. A URL that
  starts serving another network is dropped, and recovers once it serves the
  right one again. A slow identity check never blocks requests.
- **Per-URL health**: health is computed per URL, which adds the `degraded`
  state and URL counts to `/status`.
- **NET-14**: the Stellar `maxEntryTTL` is checked at startup, and re-read
  hourly.

The rules live once, in a shared endpoint type in `network-api`, used by both
RPC clients (research R1).

## Technical Context

**Language/Version**: Rust 1.98.1; TypeScript 5.7 for the Stellar client's status type
**Primary Dependencies**: existing (`tokio`, `futures`, `reqwest`, `stellar-xdr`, `tracing`)
**Storage**: none (in-memory endpoint state)
**Testing**: unit tests in `network-api` and the families, `vectors.rs`, e2e with an RPC proxy (`scripts/test-e2e.sh`), client unit tests
**Target Platform**: Linux server
**Project Type**: web service
**Performance Goals**: no added request-path latency; one `getNetwork` per URL per hour; one read per URL per probe interval
**Constraints**: no URL in logs or responses (NET-5); `/status` stays RPC-free (STATUS-3)
**Scale/Scope**: about 600 lines of Rust and 400 of tests

## Constitution Check

| Principle | Status |
|---|---|
| I. Product Boundary | Pass: reads only (`getNetwork`, `getLatestLedger`, `getLedgerEntries`, `eth_chainId`, `eth_blockNumber`). |
| II. Network Isolation | Pass: the endpoint state machine is family-neutral; methods stay in each family; one network's probe cannot delay another's (concurrent, bounded). |
| III. Explicit Lifecycles | Pass: no storage change; a failed read deletes nothing. |
| IV. Stable Boundary Errors | Pass: no new error codes. |
| V. Contract Propagation | Pass: status change in `docs/contract-changes.md`, the Stellar client type, README config table. |
| VI. Evidence | Pass: proxy-driven e2e for both families, vector for the decoder. |

## Project Structure

```text
crates/network-api/src/endpoints.rs        EndpointIdentity, Usable, Transition (+ unit tests)
crates/network-api/src/network.rs          probe -> ProbeReport
crates/stellar/src/rpc.rs                  endpoints, inline first check, probe_urls, no lock across await
crates/stellar/src/ledger.rs               max_entry_ttl decoder
crates/stellar/src/family.rs               probe report, check_entry_ttl, hourly re-read
crates/evm/src/rpc.rs, family.rs           endpoints, probe_urls, probe report
crates/core/src/health.rs                  Degraded, counts, concurrent bounded rounds, identity_recheck
crates/server/src/lib.rs                   env setting, NET-14 at startup
crates/server/tests/common/rpc_proxy.rs    test proxy
crates/server/tests/rpc_endpoints.rs       e2e for both families
crates/stellar/tests/vectors.rs            archival case runs
packages/stellar-client/src/{types,parse}.ts  health in GuardianStatus
docs: README (config), docs/contract-changes.md, RFC 0003 §4.2 and §10.12, GATE0.md, summary
```

## Risks

- Probing every URL each interval multiplies probe reads by the URL count (for
  example 3 URLs, 4 reads a minute each). This is small compared with request
  traffic; the interval is configurable.
- Changing `Network::probe`'s signature touches both families and the health
  registry in one step; done first, with existing health tests kept.

## Complexity Tracking

None.
