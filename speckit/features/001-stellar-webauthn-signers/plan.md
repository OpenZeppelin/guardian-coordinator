# Implementation Plan: Stellar WebAuthn (passkey) signers

**Branch**: `001-stellar-webauthn-signers` | **Date**: 2026-11-09 | **Spec**: [spec.md](spec.md)
**Input**: Feature specification from `speckit/features/001-stellar-webauthn-signers/spec.md`

## Summary

The Stellar family will accept passkey (WebAuthn) signers for sign-in, session
joins, create and approve. All passkey cryptography lives in one pure module in
the Stellar crate: strict XDR decoding of the assertion, strict client-data
parsing, challenge comparison as a string, flag checks, low-S and range checks,
and P-256 verification over the WebAuthn prehash. The existing proof and
approval paths dispatch to it. Core, storage and the wire shapes do not change.

Evidence comes from four layers:
- the 50 offline vectors;
- the generator's recorded on-chain crosscheck, replayed offline;
- local-network probes showing that the deployed verifier refuses sign-in
  proofs;
- a local end-to-end run in which an Ed25519 key and a passkey collect a
  proposal and the network executes it.

## Technical Context

**Language/Version**: Rust 1.98.1 (workspace toolchain); no TypeScript change
**Primary Dependencies**: existing crates only: `p256 0.13.2` (its default `ecdsa` feature is already on), `stellar-xdr 28`, `sha2`, `base64`, `serde_json`; `crates/server` gains workspace dev-dependencies for the harness (R11)
**Storage**: Postgres, existing schema unchanged
**Testing**: `cargo test` (vectors, unit), `scripts/test-postgres.sh`, `scripts/test-stellar-local.sh`, `scripts/test-e2e.sh`; all run in CI
**Target Platform**: Linux server (the `guardian-coordinator` binary)
**Project Type**: web service (Rust workspace: network-api, core, stellar, evm, server)
**Performance Goals**: verification is one P-256 verify plus two SHA-256 hashes per request; no measurable change to request latency
**Constraints**: SIG-10 (never accept what the pinned verifier refuses for a state-independent reason); AUTH-10 (no proof is accepted as an authorization); no logging of proof or signature values
**Scale/Scope**: about 450 lines of production code (including the LIM-3 setting), about 1,500 lines of tests and harness, two scripts and one workflow

No open clarifications: research.md resolves every design question (R1 to R12).

## Constitution Check

| Principle | Gate | Status |
|---|---|---|
| I. Product boundary | The coordinator does not build, sign or submit transactions. The submission harness (`crates/server/tests/common/stellar_submit.rs`) is test code that plays the client's role, outside every production crate; the invariant "no code path builds, signs or submits a transaction" applies to the service, and this test harness is the documented exception. The probes are read-only simulations | Pass (R8, R11) |
| II. Network isolation | All WebAuthn code is in `crates/stellar`; core is untouched | Pass (R5) |
| III. Atomic records | Every check runs before the existing atomic units; refusals write nothing | Pass (FR-011, R9) |
| IV. Auth and errors | A signer joins only through its own verified proof; every error uses an existing registered code | Pass (contracts/) |
| V. Contract propagation | OpenAPI regenerated, `docs/contract-changes.md` updated; no Stellar TS package exists yet, recorded in FR-017 | Pass |
| VI. Evidence | Stories are independently testable; vectors run in CI; the local-chain scenarios run in CI; the testnet run is a release-candidate gate | Pass (SC-006, R12) |
| Invariant: logs | Redacting `Debug` impls; no tracing of values | Pass (R7) |

Re-checked after Phase 1 design: unchanged, no violations, nothing for Complexity Tracking.

## Project Structure

### Documentation (this feature)

```text
speckit/features/001-stellar-webauthn-signers/
├── spec.md
├── plan.md              # this file
├── research.md          # R1 to R12
├── data-model.md
├── quickstart.md
├── contracts/stellar-webauthn.md
├── checklists/requirements.md
└── tasks.md             # next: /speckit.tasks
```

### Source code

```text
crates/stellar/src/
├── config.rs            # optional per-network webauthn_sig_data_max_bytes (default 4096)
├── webauthn.rs          # NEW: WebauthnValue::decode, ::verify, WebauthnFailure, challenge builders
├── auth.rs              # DecodedProof::Webauthn; decode_proof and verify_proof arms; tag from the issued message
├── signature.rs         # verify_approval WebAuthn arm
├── family.rs            # check_login_signer maps the proof to SignerKind::Webauthn
└── lib.rs               # pub mod webauthn

crates/stellar/tests/
├── vectors.rs           # WebAuthn arms in login proofs and approvals; onchain_crosscheck; RUN_ON_LOCAL_NETWORK; NOT_RUN trimmed
└── local_network.rs     # passkey fixture read-back (rule 0, get_threshold); the three recorded verifier probes

crates/server/tests/
├── common/passkey.rs        # NEW: software P-256 passkey that builds assertions (low-S normalized)
├── common/stellar_submit.rs # NEW: simulate, digest, AuthPayload in host order, sign, send, poll
└── stellar_webauthn.rs      # NEW: User Stories 1 to 5 end to end, the refusal classes and execution

scripts/stellar-local.sh     # passkey account (A, P, threshold 2), native SAC funding, source key
scripts/stellar-testnet-fixture.sh       # NEW: testnet account with registry verifiers and policy (SC-006)
.github/workflows/testnet-webauthn.yml   # NEW: manual testnet gate (SC-006)
crates/server/Cargo.toml     # dev-dependencies p256, stellar-xdr, sha2, base64 (workspace)
docs/contract-changes.md, docs/openapi/openapi-stellar.json
```

**Structure decision**: one new production module, `webauthn.rs`. Everything
else is a match arm in an existing function, or test code.

## Delivery order

Step 0 (before step 1): commit the current working tree (the issue #1 fixes,
CI and this feature's documents), so each step below is a reviewable diff.
Each step leaves the tree green.

1. **Fixture**: extend `stellar-local.sh` with:
   - the passkey account (signers A and P, threshold policy 2);
   - native asset contract funding;
   - the source seed.

   Confirm the policy with a rule 0 read-back and a `get_threshold`
   simulation in `local_network.rs` (R10).
2. **Pure verification**: `webauthn.rs`, with unit tests for each SIG-4 step;
   the `webauthn_sig_data_max_bytes` config setting (R2).
3. **Approvals**: the `verify_approval` arm. The `signatures/webauthn-` vectors
   (37) run and their prefix leaves `NOT_RUN`. This also covers create's first
   signature, which calls the same function.
4. **Sign-in**: the `decode_proof` and `verify_proof` arms, and the proof-kind
   mapping in `check_login_signer`. The `signin/webauthn-` vectors (13) and the
   offline proof check of `session-join-second-signer` run. The login proof
   test's count goes from 22 to 35, and to 36 when the session-join case leaves
   `NOT_RUN` (task T025). The Postgres join test already runs that
   case and does not change.
5. **Crosscheck**: `onchain_crosscheck` (58 results, hash-bound, R8). In the
   same change, `live_recorded_state` skips the case (its count stays 22) and
   the case leaves `NOT_RUN`.
6. **On-chain probes**: the three recorded probes in `local_network.rs`. In
   the same change, `RUN_ON_LOCAL_NETWORK` names the case, `handled` includes
   it, `live_recorded_state` skips it, and it leaves `NOT_RUN`.
7. **End to end**:
   - `common/passkey.rs`;
   - `stellar_webauthn.rs` for User Stories 1, 3 (including the restart case of
     R13 and the `unsupported` snapshot case by the same restart), 4 and 5;
   - the four refusal classes (R9).
8. **Execution**: `common/stellar_submit.rs` (R11) and the AS-7 run (User
   Story 2, SC-002).
9. **Docs and gate**:
   - OpenAPI regeneration;
   - contract changes, including the serde_json depth deviation (R3);
   - the `webauthn_sig_data_max_bytes` setting;
   - the testnet fixture script and the manual workflow (R12);
   - RFC 0003 §10 and the GATE0 not-built list.

**Estimate**:
- Steps 1 to 6 (server logic and offline evidence): about 2.5 days.
- Steps 7 and 8 (end to end and the submission harness): 4 to 6 days.
- Step 9, including the testnet fixture: about 1 day.

The total is 7.5 to 9.5 days. Step 8 carries the most unknowns (R11).

## Risks

| Risk | Mitigation |
|---|---|
| Threshold policy install parameters differ from the assumed CLI JSON | step 1 reads rule 0 back and simulates `get_threshold` before anything depends on it |
| Software passkey emits high-S signatures (p256 does not normalize) | `normalize_s()` in the helper (R14) |
| Simulation returns V1 credentials | `useUpgradedAuth`, or rewrap as `AddressV2` (R11) |
| Coverage test breaks when live cases move out of `NOT_RUN` | `RUN_ON_LOCAL_NETWORK` and the skip in `live_recorded_state` land in the same step (steps 5 and 6) |
| Host-order AuthPayload or digest computed wrongly in the harness | the harness is checked against the `auth_digests/` and `auth_payloads/host-order-*` vectors before it submits |
| Our strictness drifts from the verifier on future wasm | the crosscheck replay and the on-chain probes rerun on every wasm pin change |
| `serde_json` accepts input the app's parser refuses | the backslash ban plus the counting visitor; vectors cover duplicates, escapes, arrays and non-strings |
