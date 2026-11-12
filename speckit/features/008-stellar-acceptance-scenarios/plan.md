# Implementation Plan: Stellar acceptance scenarios on the local profile

**Branch**: `008-stellar-acceptance-scenarios` | **Date**: 2026-11-12 | **Spec**: [spec.md](spec.md)
**Input**: Feature specification from `speckit/features/008-stellar-acceptance-scenarios/spec.md`

## Summary

- **Scenario map**: `crates/server/tests/acceptance_map.rs` lists the 59 steps
  of AS-1 to AS-24 with the test that covers each, in the style of the vector
  bookkeeping in `crates/stellar/tests/vectors.rs` (`include_str!` of the test
  file plus the function signature). It runs in `cargo test --workspace`.
- **Missing scenarios**: `crates/server/tests/stellar_acceptance.rs`, run by
  `scripts/test-e2e.sh`.
- **Chain harness**: `crates/server/tests/common/stellar_submit.rs` learns to
  fund a new source account through Friendbot, deploy a smart account, call any
  contract function and sign the account's entry outside the coordinator.
- **Server**: two conformance fixes the scenarios exposed (research R4, R5).
- **Round trips**: `crates/server/tests/stellar_round_trips.rs` counts RPC
  calls through the existing `RpcProxy`.

## Technical Context

**Language/Version**: Rust 1.98.1
**Primary Dependencies**: existing (`stellar-xdr`, `reqwest`, `ed25519-dalek`, `p256`)
**Storage**: Postgres, no migration
**Testing**: e2e against Postgres, the local Stellar network and Anvil
**Project Type**: web service
**Constraints**: tests that change chain state must not share accounts or
source accounts; the fixture script is not edited while it runs
**Scale/Scope**: about 1,300 lines of tests and harness, about 60 of server code

## Constitution Check

| Principle | Status |
|---|---|
| I. Product Boundary | Pass: only the test harness submits transactions. |
| II. Network Isolation | Pass: the mismatch error is produced by the family through a new `Network::session_network_mismatch` hook; core holds no Stellar code. |
| III. Explicit Lifecycles | Pass: no lifecycle change; AS-12, AS-13 and AS-22 add evidence. |
| IV. Stable Boundary Errors | Pass: `stellar_session_network_mismatch` was already in the registry and OpenAPI; it is now returned. |
| V. Contract Propagation | Pass: `docs/contract-changes.md`, README and RFC 0003 §10.16 updated. |
| VI. Evidence | Pass: this feature is the evidence. |

## Research

- **R1. Accounts are deployed by the test.** AS-10, AS-12 and AS-13 move funds
  or change rules, and AS-18 and AS-24 need a second rule, which only the
  account itself can add (`add_context_rule` under its own authorization). The
  Stellar CLI cannot sign a smart account's entry, so the fixture script cannot
  prepare these accounts. The harness deploys with `CreateContractV2` from a
  source account it funds through Friendbot, and signs admin calls with the
  rule's Ed25519 keys. Each test owns its source account, so tests run in
  parallel without sequence-number races and can be repeated on one fixture.
  The same code will run on testnet (Friendbot, uploaded wasm).
- **R2. Nested-transfer contract.** The Accounts UI artifact is copied byte for
  byte and deployed once by `scripts/stellar-local.sh`; it holds no state.
- **R3. Two networks on one chain.** AS-15.1 needs two configured networks. The
  config allows two names with one passphrase (it warns), so the test
  configures `stellar-local` and `stellar-other` on the same RPC.
- **R4. Defect: session of another network.** A token of network A presented in
  network B's cookie answered `authentication_failed`; SESS-8, AUTHZ-2 and
  AUTHZ-8 step 4 require `stellar_session_network_mismatch` (403). The variant
  existed and was never returned. Fix: the session is looked up by family and
  token, the acting signer is checked (step 3), then the session's network is
  compared with the account's (step 4). EVM has no such code and keeps
  `authentication_failed`.
- **R5. Defect: empty family in status.** `/status` listed `domains.stellar`
  and `domains.evm` with an empty `networks` list when none was configured.
  STATUS-2 forbids it. A family is listed only when it has a network; the
  Stellar client already treats `domains.stellar` as optional.
- **R6. AS-12.3 failure mode.** A transfer above the balance cannot be
  simulated. The test prepares two transfers of 60 XLM from an account holding
  100, takes the second one's resources while both still simulate, executes
  the first outside the coordinator and then submits the second, which traps.
- **R7. AS-13 evidence for error 3016.** The enforcing simulation of the entry
  that carries the removed signer's signature returns the contract error; the
  test asserts `#3016` there, and `Trapped` for the submission (with the
  footprint of a valid simulation).
- **R8. Round-trip counts.** The proxy does not count `getNetwork`, as CHAIN-11
  says. Probes are slowed to one per 50 minutes so that only request reads are
  counted. The test pins exact method lists; create by a delegated proposer
  makes one `getLedgerEntries` more than Table 6-2, the deviation recorded in
  feature 002.
- **R9. Defect in the test helper: 256 digests.** `random_digest` built every
  byte from the clock's sub-second value, which gives 256 distinct digests on
  a microsecond clock. The restart test of feature 007 and the new tests create
  enough proposals in one database for two tests to share a digest, and so a
  proposal (seen as two `proposal_already_signed` answers in
  `concurrent_approvals_keep_every_signature_and_survive_restart`). The helper
  now hashes the full time, the process id and a counter.
