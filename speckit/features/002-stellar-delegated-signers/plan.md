# Implementation Plan: Stellar delegated (G-address) signers

**Branch**: `002-stellar-delegated-signers` | **Date**: 2026-11-09 | **Spec**: [spec.md](spec.md)
**Input**: Feature specification from `speckit/features/002-stellar-delegated-signers/spec.md`

## Summary

The Stellar family will accept classic-account (`G…`) signers:
- SEP-53 login with the classic account check;
- registration;
- delegated authorization entries as the proposer's first signature and as
  approvals, with full SIG-5 to SIG-7 checks;
- the `delegated_auth_entry_xdr` bundle field clients need to submit.

The checks live in one new pure module, and the async flows only read the
chain. Core and storage do not change. Evidence:
- the 58 delegated vector cases, run offline;
- Postgres-backed refusal-class tests;
- two on-chain executions on the local network (AS-8 and AS-9);
- the genuine AS-14 case.

## Technical Context

**Language/Version**: Rust 1.98.1; no TypeScript change
**Primary Dependencies**: existing crates only (`stellar-xdr`, `ed25519-dalek`, `sha2`)
**Storage**: Postgres, schema unchanged
**Testing**: `cargo test`, `scripts/test-postgres.sh`, `scripts/test-stellar-local.sh`, `scripts/test-e2e.sh`; all in CI
**Target Platform**: Linux server
**Project Type**: web service (Rust workspace)
**Performance Goals**: one extra `getLedgerEntries` call per delegated create or approve (a recorded CHAIN-11 SHOULD deviation at create, research R4)
**Constraints**: SIG-10 (never stricter than needed, never looser than the host); constitution I (the coordinator never builds or submits; the test harness does)
**Scale/Scope**: about 450 lines of production code, about 1,600 lines of tests, harness and fixture

No open clarifications; research.md resolves R1 to R13 (R13 lists the code the first draft missed).

## Constitution Check

| Principle | Gate | Status |
|---|---|---|
| I. Product boundary | The coordinator only verifies entries; the test harness builds and submits them | Pass (R9) |
| II. Network isolation | All delegated logic in `crates/stellar`; core untouched | Pass (R1, R3) |
| III. Atomic records | Every check runs before the existing atomic units; refusals write nothing | Pass (FR-007, R10) |
| IV. Auth and errors | A signer joins only through its own verified SEP-53 proof; existing registered codes only | Pass |
| V. Contract propagation | OpenAPI regenerated for the new bundle field; contract changes updated; no Stellar TS package yet | Pass |
| VI. Evidence | Vectors in CI, local-chain scenarios in CI, testnet before RC | Pass (R11, R12) |
| Invariant: logs | Length-only `Debug` for the new types | Pass (R7) |

Re-checked after design: no violations.

## Project Structure

```text
crates/stellar/src/
├── delegated.rs     # NEW: DelegatedEntry decode/check_shape/verify; classic_account_check; chain_check
├── auth.rs          # DecodedProof::Delegated; SEP-53 decode and verify arms
├── family.rs        # check_login_signer reads the classic account for delegated:G…
├── signature.rs     # verify_approval delegated arm (decode, shape, signature)
├── flows.rs         # chain read + chain_check after the signature at create and approve; bundle field; approval() context
├── chain.rs         # classic_account(data) thresholds helper (CHAIN-7, CHAIN-10)
├── config.rs        # delegated_entry_max_bytes (default 2048)
└── lib.rs

crates/stellar/tests/vectors.rs        # delegated arms; classic_accounts test; live case; NOT_RUN trimmed
crates/stellar/tests/local_network.rs  # fixture read-back for the new accounts
crates/server/tests/common/stellar_submit.rs  # delegated entry builder (checked vs §7.10), multi-entry submit, classic_op
crates/server/tests/common/mod.rs      # start_with(StartOptions { rpc_url, webauthn allowlist })
crates/server/Cargo.toml               # dev-deps diesel, diesel-async (pause test)
crates/server/tests/common/wallet.rs   # NEW: classic-account signer (SEP-53 proofs, delegated entries)
crates/server/tests/stellar_delegated.rs   # NEW: user stories 1 to 4, refusal classes, AS-8 and AS-9 execution
scripts/stellar-local.sh               # wallets G, G2 (multi-key), G3 (mutable); AS-8, mutable-wallet, pause, AS-9, AS-14 accounts
scripts/stellar-testnet-fixture.sh, scripts/test-testnet-webauthn.sh (renamed test-testnet-stellar.sh), .github/workflows/testnet-webauthn.yml (renamed testnet-stellar.yml)
docs/contract-changes.md, docs/openapi/openapi-stellar.json, docs/rfcs/0003-guardian-coordinator.md, GATE0.md
```

## Delivery order

Each step leaves the tree green. OpenAPI and the contract-changes rows are
regenerated in the same step as the wire change (constitution V); the
non-ignored OpenAPI drift test enforces it.

1. **Fixture**: add the three wallets and the five smart accounts to
   `stellar-local.sh` (R8), and read them back in `local_network.rs`.
2. **Pure module**: `delegated.rs` with unit tests for each SIG-5 step, both
   preimages against §7.10, `classic_account_check` and `chain_check`, including
   its internal order; `chain::classic_account`; the `delegated_entry_max_bytes`
   setting.
3. **Sign-in**:
   - the SEP-53 arms;
   - the classic-account read in `check_login_signer`;
   - the `signin/delegated-` and delegated session-join cases in `login_proofs`;
   - the `classic_accounts` test, with its `RUN_HERE` entry;
   - the `ProofInput` description;
   - OpenAPI and the contract-changes rows.
4. **Signatures**:
   - the `verify_approval` context struct and delegated arm;
   - `flows::approval` without its `External`-only return;
   - the chain read and `chain_check` after the signature, at create and
     approve;
   - the bundle field with `nullable = false`;
   - the delegated cases in `approvals` (count 86), and the golden-preimage
     test;
   - the live classic nonce case;
   - `NOT_RUN` cleared of delegated entries;
   - OpenAPI and the contract-changes rows, including the R4 deviation.
5. **End to end**:
   - `common/wallet.rs` and the `start_with` options;
   - `stellar_delegated.rs` for User Stories 1, 3 and 4, plus AS-2.6 (`G3`) and
     AS-15.3;
   - the refusal classes of R10, with the diesel dev-dependencies for the pause
     test.
6. **Execution**: the delegated entry builder, multi-entry submit and
   `classic_op` in the harness, then one test running AS-8 with its negative
   control, AS-9, and AS-8.4's "nonce already used" (SC-002, R9).
7. **Docs and gate**:
   - the testnet fixture additions;
   - the renamed testnet runner and workflow with the wallet secrets;
   - RFC 0003 §10.10 (including the R4 deviation), GATE0, the summary counts
     and the README.

**Estimate**: steps 1 to 4 take about 2.5 days; steps 5 and 6 take 3 to 3.5
days (pause infrastructure, the dead-RPC start, a full 16-signer session, the
mutable wallet and the combined execution test); step 7 takes about 1 day.
The total is 6.5 to 7 days.

## Risks

| Risk | Mitigation |
|---|---|
| CLI JSON for `Delegated` signers in the constructor differs from `{"Delegated":"G…"}` | step 1 reads the rules back before anything depends on them |
| `set-options` on quickstart needs the account's own signature path | the CLI signs with the `G2` identity it generated |
| The host expects the delegated nonce entry to be absent, and a reused nonce in tests collides across runs | the builder derives a fresh nonce per test from the clock and the test name |
| Parallel e2e tests race on the shared source account | every on-chain submission runs in one test (R9); the AS-2.6 test signs its classic operations with `G3` |
| Pausing an account breaks other tests | a dedicated pause account (R8) |
| Reruns of the fixture abort under `set -e` | `--overwrite` and `--network` on every key command |
