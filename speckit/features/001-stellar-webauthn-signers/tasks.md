---
description: "Task list for Stellar WebAuthn (passkey) signers"
---

# Tasks: Stellar WebAuthn (passkey) signers

**Input**: `speckit/features/001-stellar-webauthn-signers/` (spec.md, plan.md, research.md R1 to R14, data-model.md, contracts/stellar-webauthn.md, quickstart.md)

**Tests**: required. The spec makes the vectors, the crosscheck and the local-network runs the acceptance evidence (FR-014, FR-016, constitution VI). Each story phase writes its tests first and sees them fail.

**Paths**: repository root is `/Users/zeljkomarkovic/Documents/Projects/guardian-coordinator`. Requirement ids in parentheses refer to the Accounts UI Stellar spec (private; local copy for this work at `/private/tmp/claude-501/-Users-zeljkomarkovic-Documents-Projects-guardian/80f06bf0-f95c-4ca1-b8bf-6e1805958b09/scratchpad/stellar/spec.md`).

## Format: `[ID] [P?] [Story] Description`

- **[P]**: can run in parallel (different files, no dependency on an unfinished task)
- **[Story]**: US1 to US5 from spec.md

---

## Phase 1: Setup

**Purpose**: a clean baseline and the local fixture every story uses.

- [x] T001 Commit the current working tree (issue #1 fixes, `.github/workflows/ci.yml`, this feature's documents, `.claude/spec-kit-context.md`) after the user's review, so each later task is a reviewable diff (plan step 0)
- [x] T002 Extend `scripts/stellar-local.sh` with:
  - the published vector test key `p256_a` with a 16-byte credential id (16 × `0xcc`) as passkey P;
  - a second account deployed with rule 0 signers A (Ed25519 seed `0x44`, Ed25519 verifier) and P (WebAuthn verifier), plus `threshold-policy.wasm` installed with threshold 2. The policy value is passed in ScVal JSON form (`{"map":[{"key":{"symbol":"threshold"},"val":{"u32":2}}]}`); a third signer under the Ed25519 verifier with a 65-byte key is impossible, because the account canonicalizes keys through the verifier at construction and the Ed25519 verifier traps;
  - native asset contract deployment (`stellar contract asset deploy --asset native`, tolerating "already deployed") and funding of the passkey account through it;
  - friendbot funding of a fixed published test source seed;
  - export of `STELLAR_LOCAL_PASSKEY_ACCOUNT`, `STELLAR_LOCAL_THRESHOLD_POLICY`, `STELLAR_LOCAL_PASSKEY_KEY_DATA`, `STELLAR_LOCAL_NATIVE_ASSET`, `STELLAR_LOCAL_SOURCE_SECRET` to `target/stellar-local.env` (R10)
- [x] T003 Add `passkey_fixture_has_two_signers_and_threshold_two` to `crates/stellar/tests/local_network.rs`. It reads rule 0 of `STELLAR_LOCAL_PASSKEY_ACCOUNT` (signers A and P, policy count 1) and simulates `get_threshold` on `STELLAR_LOCAL_THRESHOLD_POLICY` for the account's rule 0, expecting 2. Run `scripts/test-stellar-local.sh`; if the policy CLI JSON is wrong, fix it in T002 (R10 check)

---

## Phase 2: Foundational (blocks every story)

**Purpose**: the pure WebAuthn verification and the limit setting that every story calls.

- [x] T004 Write the unit tests first, in `crates/stellar/src/webauthn.rs` `#[cfg(test)]`, one per SIG-4 step:
  - map structure: absent map, wrong key order, extra key, 63-byte signature, trailing bytes;
  - `client_data` of 1,025 bytes; a backslash; invalid UTF-8; an array at the top level; duplicate `type` or `challenge`; a non-string type; `type` not `webauthn.get`;
  - challenge padded, in standard base64, or of the wrong length;
  - authenticator data of 36 bytes; UP clear; UV clear; BS without BE;
  - r = 0, s = 0, r = n, high-S;
  - the wrong key; a valid assertion.

  Each asserts `WebauthnFailure::Structure` or `::Verification`. Build inputs with a local helper that signs with a fixed p256 key and calls `normalize_s()` (R14)
- [x] T005 Implement `crates/stellar/src/webauthn.rs`:
  - `pub struct WebauthnValue { authenticator_data, client_data, signature: [u8; 64] }`, with a `Debug` that prints lengths only (R7);
  - `pub enum WebauthnFailure { Structure, Verification }`;
  - `WebauthnValue::decode(bytes, max_bytes)`: the limit check, then strict `decode_xdr::<ScVal>` and the three-entry map in order (R2);
  - `WebauthnValue::verify(&self, challenge: &[u8], key: &[u8])`, in order: client data at most 1,024 bytes, UTF-8, no `0x5C`; serde_json counting visitor over top-level members with `IgnoredAny` for other values; exactly one `type` and one `challenge`, both strings; `webauthn.get`; challenge string equal to base64url-nopad of `challenge`; authenticator data at least 37 bytes and the flags; r and s ranges with low-S; uncompressed P-256 key from `key[..65]`; `verify_prehash` over `SHA-256(authenticator_data ‖ SHA-256(client_data))` with `PrehashVerifier` imported (R1, R3).

  Add `pub mod webauthn;` to `crates/stellar/src/lib.rs`. Make T004 pass
- [x] T006 [P] Add an optional per-network `webauthn_sig_data_max_bytes` (default 4096) to `crates/stellar/src/config.rs` (`RawNetwork`, then `StellarNetwork.config`), with a config parse test for the default and an override (R2, FR-009)
- [x] T007 Add `pub fn session_webauthn_challenge(message: &[u8]) -> Vec<u8>` in `crates/stellar/src/auth.rs`, replacing `webauthn_session_challenge`. It takes the message's bytes up to the first line feed as the tag, then appends `SHA-256(message)`. Update the caller in `crates/stellar/tests/vectors.rs` `session_messages`; the existing `webauthn_challenge_bytes` assertion must still pass (R4, AUTH-11)

**Checkpoint**: `cargo test -p coordinator-stellar` is green; no route behaves differently yet.

---

## Phase 3: User Story 1, a passkey holder signs in (P1, MVP)

**Goal**: a WebAuthn signer gets a session through challenge and verify.

**Independent test**: with the software passkey for signer P of the fixture account, challenge, verify and list return 200, and the session lists P as `webauthn`.

### Tests

- [x] T008 [US1] In `crates/stellar/tests/vectors.rs`, remove the `signin/webauthn-` entry from `NOT_RUN`. Extend the login proof test (rename `ed25519_login_proofs` to `login_proofs`) to pass `SignerKind::Webauthn` to `check_verifier` when the proof kind is `webauthn`. Change its count assertion to 35 (22 plus 13). Run it and see it fail
- [x] T009 [P] [US1] Create `crates/server/tests/common/passkey.rs`: `Passkey::from_seed(seed)` holding a p256 `SigningKey` and a credential id, with:
  - `key_data()`;
  - `signer_id(verifier)`;
  - `assert(challenge: &[u8], flags: u8)`, which builds authenticator data (32 zero bytes of RP ID hash, then flags, then a 4-byte counter) and client data `{"type":"webauthn.get","challenge":<b64url>,"origin":"https://coordinator.test"}`, signs `SHA-256(ad ‖ SHA-256(cd))` with `normalize_s()`, and returns the XDR `WebAuthnSigData` as standard base64;
  - a variant that leaves the signature high-S for negative tests.

  Add the `p256`, `stellar-xdr`, `sha2` and `base64` workspace dev-dependencies to `crates/server/Cargo.toml` (R11, R14)
- [x] T010 [US1] Create `crates/server/tests/stellar_webauthn.rs` with `passkey_signs_in_and_lists` (AS-3.1), `passkey_sign_in_refusals` (UV clear, high-S, challenge of `SHA-256(message)` alone, an auth digest challenge: all `authentication_failed`), `passkey_proof_kind_must_match_the_id` (ed25519 proof for P and webauthn proof for A: `invalid_input`), and `passkey_key_data_checks_at_challenge` (64 bytes, 257 bytes, compressed prefix, off-curve: `stellar_signer_unsupported` `key_data_invalid`; uppercase hex: `invalid_input`). Add helpers to `crates/server/tests/common/stellar.rs` as needed, and add the env variables of T002 to `crates/server/tests/common/mod.rs`

### Implementation

- [x] T011 [US1] In `crates/stellar/src/auth.rs`:
  - add `DecodedProof::Webauthn(WebauthnValue)` with a redacting `Debug`;
  - in `decode_proof`, decode the WebAuthn value with the network's `webauthn_sig_data_max_bytes`, mapping `Structure` to `invalid_input` and taking the limit as a new parameter;
  - in `verify_proof`, add the arm `(External { key_data, .. }, Webauthn(value))`: `value.verify(&session_webauthn_challenge(&challenge.message()), key_data)`, mapping `Verification` to `authentication_failed`;
  - replace the "not implemented in Gate 0" arm with explicit `Delegated` and `Unsupported` arms.

  Update `crates/stellar/src/family.rs` `decode_login_proof` to pass the network's limit, and `check_login_signer` to map `DecodedProof::Webauthn` to `SignerKind::Webauthn`
- [x] T012 [US1] Make T008 and T010 pass (`cargo test -p coordinator-stellar --test vectors`, `scripts/test-e2e.sh`)

**Checkpoint**: passkey sign-in works locally; 13 more vector cases run.

---

## Phase 4: User Story 2, a passkey approves a proposal (P1)

**Goal**: a passkey approval is verified, stored and returned in the bundle, and the collected proposal executes on chain.

**Independent test**: on the fixture account, A creates, P approves, the bundle holds both signatures, and the harness submits successfully.

### Tests

- [x] T013 [US2] In `crates/stellar/tests/vectors.rs`, remove the `signatures/webauthn-` entry from `NOT_RUN`, and extend `ed25519_approvals` (rename it `approvals`) to call `verify_approval` with `SignerKind::Webauthn` and the default limit for WebAuthn cases. Count: 51 (14 Ed25519 and 37 WebAuthn). Run it and see it fail
- [x] T014 [US2] Add `passkey_approves_and_bundle_carries_the_assertion` (AS-7.1 and 7.2: `auth_payload_value` equals the assertion bytes, `signer_xdr` present) and `passkey_approval_refusals` to `crates/server/tests/stellar_webauthn.rs`. The refusal test covers:
  - a value over the limit and a truncated map: `invalid_stellar_proposal` `webauthn_sig_data_invalid`;
  - a session-tag challenge and UP clear: `invalid_proposal_signature`;
  - `signature.kind` `ed25519` from P: `signature_kind_mismatch`;
  - after each refusal, the signature list is unchanged (FR-011 refusal class).

### Implementation

- [x] T015 [US2] In `crates/stellar/src/signature.rs` `verify_approval`, add a `max_webauthn_bytes` parameter and a `SignerKind::Webauthn` arm: decode the value (`Structure` maps to `InvalidProposal { WebauthnSigDataInvalid }`), then `verify(auth_digest, key_data)` (`Verification` maps to `CommonError::InvalidProposalSignature`), returning `VerifiedApproval { value: bytes, auth_payload_value: bytes }`. Replace the "not implemented in Gate 0" arm with explicit `Delegated` and `Unsupported` arms. Pass the network's limit from `crates/stellar/src/flows.rs` (`approval()` and `verify_approval` in the `Proposals` impl)
- [x] T016 [US2] Make T013 and T014 pass
- [x] T017 [US2] Create `crates/server/tests/common/stellar_submit.rs` (R11):
  - build `InvokeHostFunction` for the native asset `transfer(from = passkey account, to = source account, 1 XLM)`;
  - `simulateTransaction` with `"authMode"`/`useUpgradedAuth`, or rewrap the returned `SorobanCredentials::Address` as `AddressV2`, and set the signature expiration ledger to `L + 1000`;
  - compute the V2 signature payload and the auth digest (spec §7.4 and §7.5);
  - build the AuthPayload `SCV_MAP {context_rule_ids, signers}` with the signer map in host order (§7.6) from the bundle's `signer_xdr` and `auth_payload_value`;
  - re-simulate with the signed entry for resources, sign the envelope with `STELLAR_LOCAL_SOURCE_SECRET`, `sendTransaction`, and poll `getTransaction` until `SUCCESS` or a 60-second timeout.

  Add unit tests in the same file that check the digest against `auth_digests/v2-single-transfer` and the map order against `auth_payloads/host-order-sorted` and `auth_payloads/host-order-external-first`, read from the vector file
- [x] T018 [US2] Add `passkey_and_ed25519_collect_and_execute` to `crates/server/tests/stellar_webauthn.rs` (AS-7, SC-002):
  - the harness builds the entry and its digest;
  - A creates with an Ed25519 signature and P approves with the passkey;
  - executable returns both signatures;
  - a submission with A's signature alone fails on chain, and the proposal is still listed;
  - the submission with both succeeds, and the next get returns `proposal_not_found`

**Checkpoint**: 37 more vector cases run; a mixed-signer proposal executes on the local network.

---

## Phase 5: User Story 5, proofs and approvals cannot be swapped (P1)

**Goal**: evidence for AUTH-10 and SIG-10.

**Independent test**: the crosscheck replay, the local verifier probes and the AS-5.4 scenario all pass.

- [x] T019 [P] [US5] Add `onchain_crosscheck` to `crates/stellar/tests/vectors.rs` (R8). For each of the 58 results of `live/onchain-verifier-crosscheck`:
  - find the named vector;
  - compute `payload ‖ key_data ‖ sig_data`, where the payload is the vector's `proposal.auth_digest` for an approval and `SHA-256(message)` of the stored challenge for an authentication, and assert that its SHA-256 equals `arguments_sha256`;
  - run the coordinator's check (`verify_approval` or the login proof path) and assert the verdict equals `guardian`;
  - assert that `accepted` implies chain `accepted` for approvals and chain `refused` for authentication.

  Remove the case from `NOT_RUN`, add it to a skip set in `live_recorded_state` (its count stays 22), and assert 58 results checked
- [x] T020 [P] [US5] Add `deployed_verifier_refuses_sign_in_proofs` to `crates/stellar/tests/local_network.rs` (R8). Simulate `verify(Bytes, Bytes, Bytes)` on `STELLAR_LOCAL_WEBAUTHN_VERIFIER` with each of the three recorded calls of `live/local-webauthn-proof-refused-on-chain`, read from the vector file:
  - `proof-with-message-hash`: `Simulation::Failed` containing `Error(Contract, #3114)`;
  - `proof-with-challenge-bytes`: the same;
  - `untagged-assertion-with-message-hash`: `Returned` `Bool(true)`.

  In `crates/stellar/tests/vectors.rs`, add `RUN_ON_LOCAL_NETWORK: &[(&str, Option<&str>)]` naming the case, include it in `handled`, skip it in `live_recorded_state`, and remove it from `NOT_RUN`
- [x] T021 [US5] Add `approval_assertion_is_not_a_sign_in_proof` to `crates/server/tests/stellar_webauthn.rs` (AS-5.4):
  - P requests a challenge;
  - A creates a proposal whose `auth_digest` is `SHA-256` of P's sign-in message;
  - P approves with an assertion over that digest;
  - that assertion is sent as P's proof;
  - expect create and approve to return 200, the proposal to be unchanged, and verify to return `authentication_failed`

**Checkpoint**: `NOT_RUN` no longer lists the crosscheck or the probe recording.

---

## Phase 6: User Story 3, a passkey proposes (P2)

**Goal**: a passkey can be the proposer; create's ordering and the PROP-13 and PROP-16 rules hold.

**Independent test**: P creates on the fixture account and the stored proposer is P with its signature.

- [x] T022 [US3] Add to `crates/server/tests/stellar_webauthn.rs`:
  - `passkey_proposes`;
  - `passkey_create_refusals`: an invalid assertion returns `invalid_proposal_signature` and stores no proposal (FR-011 class); a value over the limit returns `webauthn_sig_data_invalid`;
  - `passkey_create_of_existing_proposal_returns_it_unchanged` (PROP-16): the signatures do not grow;
  - `snapshot_shows_the_unsupported_signer` (PROP-13, AS-14): with the coordinator restarted on a config whose WebAuthn allowlist lacks the verifier hash (as in T023), A creates, the snapshot lists P as `unsupported`, and create succeeds
- [x] T023 [US3] Add `create_refuses_a_signer_whose_kind_changed` to `crates/server/tests/stellar_webauthn.rs` (R13). P signs in; the test restarts the coordinator with a Stellar config whose WebAuthn allowlist lacks the verifier hash, reusing the restart helper of `concurrent_approvals_keep_every_signature_and_survive_restart` in `crates/server/tests/common/mod.rs`; P creates. Expect `signer_not_authorized`. Also add `create_refuses_a_signer_not_in_the_rule` (`signer_not_authorized`, before classification)
- [x] T024 [US3] Make T022 and T023 pass. No production change is expected, because create's first signature already calls `verify_approval` after the PROP-12 checks (`crates/stellar/src/flows.rs` `admit`). If anything fails, fix it there

---

## Phase 7: User Story 4, a passkey joins an existing session (P2)

**Goal**: joins treat passkey signers like Ed25519 signers.

**Independent test**: A signs in, then P verifies presenting A's cookie; the session holds both signers.

- [x] T025 [US4] Add to `crates/server/tests/stellar_webauthn.rs`:
  - `passkey_joins_an_ed25519_session`: both signers listed, the token rotates, the expiry is unchanged;
  - `refused_passkey_join_changes_nothing`: a high-S proof with A's cookie returns `authentication_failed`; A's token still authenticates; a retry with a valid assertion over the same challenge succeeds (FR-011 sign-in class).

  `crates/core/tests/postgres_session_vectors.rs` already runs `signin/session-join-second-signer` and needs no change. Remove the `signin/session-join-second-signer` entry from `NOT_RUN` in `crates/stellar/tests/vectors.rs` once T011 makes its offline proof check pass, and raise the login proof count from 35 to 36

---

## Phase 8: Polish and cross-cutting

- [x] T026 [P] Regenerate `docs/openapi/openapi-stellar.json` (`cargo run -p coordinator-server --bin gen-openapi`) after adding `webauthn` to the documented proof and signature kinds in the Stellar schemas (`crates/stellar/src/family.rs` `ProofInput` doc). Update `docs/contract-changes.md`:
  - remove the "Only Ed25519 signers in Gate 0" row;
  - add WebAuthn acceptance per `contracts/stellar-webauthn.md`;
  - add the `webauthn_sig_data_max_bytes` setting;
  - (the serde_json nesting deviation of an early R3 draft does not exist; see R3)
- [x] T027 [P] Create `scripts/stellar-testnet-fixture.sh` and `.github/workflows/testnet-webauthn.yml` (R12):
  - the fixture deploys on testnet an account with an Ed25519 and a passkey signer under the registry verifiers (`CBLXVSRC…PHAR`, `CAHSNF…NKBZ`) and the registry threshold policy, and writes `target/stellar-testnet.env` plus a coordinator Stellar config;
  - the workflow is `workflow_dispatch` only, with secret `STELLAR_TESTNET_SOURCE_SECRET`, and runs `passkey_signs_in_and_lists`, `passkey_approves_and_bundle_carries_the_assertion` and `passkey_and_ed25519_collect_and_execute` against testnet (SC-006);
  - use the same pinned actions as `.github/workflows/ci.yml`
- [x] T028 [P] Check that no `tracing` call or `Debug` output in `crates/stellar/src` prints a proof, signature, client data or authenticator data (FR-015), and add a unit test that formats `DecodedProof::Webauthn` and `WebauthnValue` with `{:?}` and asserts that no input bytes appear
- [x] T029 Update `docs/rfcs/0003-guardian-coordinator.md` (section 10, the conformance gap list and Appendix D revision 5 row) and `GATE0.md` ("What the prototype does not have": WebAuthn removed). Update the `README.md` validation section if the scripts' descriptions changed
- [x] T030 Run the full validation: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `gen-openapi -- --check`, `scripts/test-postgres.sh`, `scripts/test-stellar-local.sh`, `scripts/test-e2e.sh`, `scripts/test-evm-client.sh` and `models/session-auth/check.sh`. Confirm that `NOT_RUN` holds no `signin/webauthn-`, `signatures/webauthn-`, `signin/session-join-second-signer`, `live/onchain-verifier-crosscheck` or `live/local-webauthn-proof-refused-on-chain` entry (SC-003)

---

## Dependencies

- Setup: T001, then T002, then T003.
- Foundational: T004, then T005. T006 and T007 can run in parallel with T004 and T005.
- US1 (T008 to T012) needs T005 to T007 and T002.
- US2 (T013 to T018) needs T005 and T006. T017 needs T009 (the passkey helper) and T002. T018 needs T011 and T015.
- US5: T019 needs T011 and T015. T020 needs T002. T021 needs US1 and US2.
- US3 (T022 to T024) needs US1 and US2.
- US4 (T025) needs US1.
- Polish needs every story; T026, T027 and T028 can run in parallel.

Story completion order: US1, then US2, then US5, then US3 and US4 (in either order).

## Parallel examples

- After T005: T006 (config) and T007 (challenge builder) in parallel.
- In US1: T009 (passkey helper) in parallel with T008 (vector test).
- After US1 and US2: T019 (crosscheck, vectors.rs) and T020 (probes, local_network.rs) in parallel, then T021.
- Polish: T026, T027 and T028 in parallel.

## Implementation strategy

- **MVP**: Phases 1 to 3 (passkey sign-in). This is already useful to Accounts UI, because passkey holders can see their proposals.
- **Then US2**: the main value, mixed-signer approval and execution.
- **Then US5**: the release-blocking evidence.
- **US3 and US4** follow; each phase ends green and is a reviewable commit.
- **SC-006**, the testnet run, happens before the release candidate, not before merge.
