---
description: "Task list for Stellar delegated (G-address) signers"
---

# Tasks: Stellar delegated (G-address) signers

**Input**: `speckit/features/002-stellar-delegated-signers/` (spec.md FR-001 to FR-012, SC-001 to SC-006; plan.md; research.md R1 to R13; data-model.md; contracts/stellar-delegated.md; quickstart.md)

**Tests**: required. The spec makes the vectors, the refusal-class tests and the local-network executions the acceptance evidence (FR-011, SC-002 to SC-005, constitution VI). Each phase writes its tests first and sees them fail.

**Paths**: repository root is `/Users/zeljkomarkovic/Documents/Projects/guardian-coordinator`. Source spec (private): `/private/tmp/claude-501/-Users-zeljkomarkovic-Documents-Projects-guardian/80f06bf0-f95c-4ca1-b8bf-6e1805958b09/scratchpad/stellar/spec.md`.

**Rule for every task that changes the wire**: regenerate `docs/openapi/openapi-stellar.json` (`cargo run -p coordinator-server --bin gen-openapi`) and update `docs/contract-changes.md` in the same task (constitution V); the non-ignored OpenAPI drift test fails otherwise.

## Format: `[ID] [P?] [Story] Description`

---

## Phase 1: Setup

- [x] T001 Extend `scripts/stellar-local.sh` (R8):
  - three wallets, each created with `stellar keys generate coordinator-wallet{,-multikey,-mutable} --network coordinator-local --fund --overwrite`; run `stellar tx new set-options --source coordinator-wallet-multikey --med-threshold 2 --network coordinator-local` on the multi-key one;
  - smart accounts, using `{"Delegated":"G…"}` in the constructor signers:
    - AS-8: `External(ed25519, A)` and `Delegated(G)`, policies `{}`;
    - mutable-wallet: `External(A)` and `Delegated(G3)`, `{}`;
    - pause: same rule as AS-8, `{}`;
    - AS-9: `Delegated(G)` with the threshold policy at 1;
    - AS-14: `External(A)` and `Delegated(passkey account)`, `{}`;
  - native asset funding of the AS-8, AS-9 and mutable-wallet accounts;
  - exports of `STELLAR_LOCAL_WALLET_{ADDRESS,SECRET}`, `STELLAR_LOCAL_MULTIKEY_WALLET_{ADDRESS,SECRET}`, `STELLAR_LOCAL_MUTABLE_WALLET_{ADDRESS,SECRET}` and `STELLAR_LOCAL_{DELEGATED,MUTABLE,PAUSE,WALLET_ONLY,AS14}_ACCOUNT`. Secrets are filtered from the printed output (`grep -v SECRET`)
- [x] T002 Add `delegated_fixture_reads_back` to `crates/stellar/tests/local_network.rs`. It reads rule 0 of each new account (expected signer ids, including `delegated:G…` and `delegated:C…`; policy counts) and simulates `get_threshold` on the AS-9 account (1). Run `scripts/test-stellar-local.sh` and fix T001 until it passes

---

## Phase 2: Foundational

- [x] T003 Write the unit tests first, in `crates/stellar/src/delegated.rs` `#[cfg(test)]`. Build the entries with stellar-xdr from the §7.10 worked example (seed `0x11`, nonce 42, `E_d = 5300000`, digest `fc68e9f1…`, account of 32 × `0x01`) and assert:
  - the V1 and V2 signed hashes (`730347f9…`, `147318ee…`) and their entry base64;
  - every SIG-5 step's failure maps to the right error: over the limit, trailing bytes and undecodable are `delegated_entry_invalid`; source-account and with-delegates credentials are `stellar_credentials_unsupported`; a wrong address, two elements, wrong map order, a wrong public key, a 63-byte signature, another contract, another function, two arguments or a sub-invocation are `delegated_entry_invalid`;
  - `classic_account_check` for thresholds `01000000` (ok), master 0, master below medium, and a missing account;
  - `chain_check` order: account, then multi-key, then nonce (`stellar_nonce_consumed` with `meta.address` the `G…` address and `meta.nonce` the delegated nonce), then expiration below `E` and above `L + M`; `E_d = E` and `E_d = L + M` are ok
- [x] T004 Implement `crates/stellar/src/delegated.rs` (R1, R2):
  - `DelegatedEntry` (with length-only `Debug`);
  - `decode(bytes, max_bytes)` (limit, strict `decode_xdr::<SorobanAuthorizationEntry>`, credentials type);
  - `check_shape(signer_key, account, digest)`;
  - `verify(network_id, signer_key)`: V1 `HashIdPreimage::SorobanAuthorization` or V2 `::SorobanAuthorizationWithAddress`, then `verify_ed25519_strict` over SHA-256 of its XDR;
  - `nonce()`, `expiration()`;
  - `classic_account_check(thresholds: Option<[u8; 4]>, signer_id)`;
  - `chain_check(thresholds, nonce_exists, e_d, e, latest, max_lifetime, signer_id, g_address)`.

  Add `pub mod delegated;` to `crates/stellar/src/lib.rs`. Make T003 pass
- [x] T005 [P] Add `pub fn classic_account(data: &LedgerEntryData) -> Result<[u8; 4], StellarError>` to `crates/stellar/src/chain.rs`. It returns `AccountEntry.thresholds`, and a non-Account entry is `rpc_validation_failed` (CHAIN-10). Add a unit test
- [x] T006 [P] Add an optional per-network `delegated_entry_max_bytes` (default 2048, positive) to `crates/stellar/src/config.rs`, with tests mirroring `webauthn_sig_data_limit_defaults_and_overrides` (R6)

**Checkpoint**: `cargo test -p coordinator-stellar` is green; no route behaves differently yet.

---

## Phase 3: User Story 1, a wallet holder signs in and registers (P1, MVP)

**Independent test**: wallet `G` challenges, signs SEP-53, verifies, registers the AS-8 account and lists its proposals.

- [x] T007 [US1] In `crates/stellar/tests/vectors.rs`:
  - remove `signin/delegated-`, `signin/session-join-delegated-signer` and `signin/session-join-at-limit-account-missing` from `NOT_RUN`;
  - make `login_proofs` run delegated cases (`check_verifier` is not used for `delegated:`; use `classic_account_check` with `input.chain.account`, where `exists: false` gives `None`);
  - raise its count to 49 (36 + 11 + 2), and keep `signin/session-join-at-limit-account-missing` handled as a chain refusal before the limit (assert the proof is valid and `classic_account_check(None)` gives the expected error);
  - remove `classic_accounts/` from `NOT_RUN`, add `("classic_accounts", None)` to `RUN_HERE`, and add a `classic_accounts` test that decodes `account_entry_xdr` (null means missing) with `chain::classic_account` and compares `classic_account_check` with the expected result.

  Run it and see it fail
- [x] T008 [P] [US1] Create `crates/server/tests/common/wallet.rs`: `Wallet::from_secret(env name)` with `signer_id()` (`delegated:G…`) and `sep53_proof(message) -> String` (base64 of the Ed25519 signature over `sep53_hash(message)`). Register it in `crates/server/tests/common/mod.rs`
- [x] T009 [US1] Implement sign-in:
  - in `crates/stellar/src/auth.rs`: `DecodedProof::Delegated([u8; 64])` (redacted `Debug`, `kind()` returns `Delegated`); in `decode_proof`, a delegated kind requires 64 bytes, else `invalid_input`; in `verify_proof`, `(Delegated(Account(key)), Delegated(sig))` verifies with `verify_ed25519_strict(key, &sep53_hash(&message), sig)`, else `authentication_failed`; explicit arms for the other pairs;
  - in `crates/stellar/src/family.rs` `check_login_signer`: for `Delegated(Account(key))`, read `ledger::classic_account(key)` in one call, decode it with `chain::classic_account`, apply `delegated::classic_account_check`, and return `delegated`;
  - update the `ProofInput` schema description in `family.rs` to list `delegated` and its errors;
  - regenerate OpenAPI and update `docs/contract-changes.md` (delegated login row; remove "Delegated … not implemented yet").

  Make T007 pass
- [x] T010 [US1] Create `crates/server/tests/stellar_delegated.rs` with:
  - `wallet_signs_in_registers_and_lists` (AS-4.1, US1.8: registration returns `signer_rule_ids`);
  - `multikey_wallet_is_refused` (AS-4.2, `meta.signer_id`; no cookie);
  - `missing_classic_account_is_refused` (a fresh unfunded key);
  - `sep53_refusals` (raw message, unprefixed hash, other key, 65 bytes, all before any chain read; then a valid proof on the same challenge succeeds);
  - `delegated_contract_id_is_refused_at_challenge_and_verify`;
  - `proof_kind_must_match_the_id`.

  Run `scripts/test-e2e.sh delegated`
- [x] T011 [US1] Add `start_with(StartOptions { stellar_rpc_url, webauthn_allowlist })` to `crates/server/tests/common/mod.rs`, keeping `start()` and `start_with_webauthn_allowlist` as wrappers. In `crates/server/tests/stellar_delegated.rs`, add:
  - `rpc_failure_at_sign_in_leaves_the_challenge_open`: a dead RPC URL gives `rpc_unavailable`, then the same challenge verifies on a healthy instance on the same database;
  - `full_session_join_by_missing_account_reports_the_account`: fill a session to 16 signers with Ed25519 seeds `0x60..`, then join with an unfunded `G`; expect `classic_account_not_found`, and the signers unchanged.

---

## Phase 4: User Story 2, a wallet co-signs a proposal (P1)

**Independent test**: an Ed25519 signer proposes on the AS-8 account, `G` approves, the bundle carries the entry, and the transaction executes with both entries.

- [x] T012 [US2] In `crates/stellar/tests/vectors.rs`:
  - remove `signatures/delegated-` and `live/nonce-consumed-classic-account` from `NOT_RUN`;
  - make `approvals` run delegated cases with `check` absent, building the context from `input.proposal` and running `chain_check` with `input.chain`; count 86;
  - add `delegated_preimage_golden_vector` for `check: delegated_preimage`;
  - handle `live/nonce-consumed-classic-account` in `live_recorded_state` (the nonce key under the `G` address equals `nonce_ledger_key_xdr`, and the entry is present).

  Run it and see it fail
- [x] T013 [US2] Implement signatures:
  - in `crates/stellar/src/signature.rs`: replace `verify_approval`'s positional key with an `ApprovalContext { signer_id, account_address, network_id, auth_digest, max_webauthn_bytes, max_delegated_bytes }`, and add the delegated arm (kind check first, then decode, `check_shape` and `verify`; failure → `invalid_proposal_signature`), returning `value = entry bytes`, `auth_payload_value = []` and the parsed nonce and `E_d` for the chain step;
  - in `crates/stellar/src/flows.rs`: drop `approval()`'s `External`-only return; after the signature, for a delegated signer, read `[ledger::classic_account(key), ledger::entry_nonce(G address, nonce)]` in one call and apply `chain_check` with that call's `latestLedger`, at create (stated `E`) and approve (stored `E`);
  - `BundleSignature.delegated_auth_entry_xdr: Option<String>` (`skip_serializing_if`, `#[schema(nullable = false)]`), and `auth_payload_value` `""` for delegated;
  - update `crates/stellar/tests/vectors.rs` callers;
  - regenerate OpenAPI and update `docs/contract-changes.md` (delegated signature row, the bundle field, `delegated_entry_max_bytes`, and the R4 SHOULD deviation).

  Make T012 pass
- [x] T014 [P] [US2] Extend `crates/server/tests/common/stellar_submit.rs` (R9):
  - `delegated_entry(wallet key, account, digest, nonce, e_d, Version::{V1, V2}) -> SorobanAuthorizationEntry`, with unit tests (in `crates/server/tests/stellar_delegated.rs` `mod harness`) against the §7.10 V1 and V2 worked examples;
  - `resources` and `submit` take `Vec<SorobanAuthorizationEntry>`; update the feature 001 caller;
  - `classic_op(secret, OperationBody)` submits a classic transaction signed by that key and returns `Applied`
- [x] T015 [US2] Add to `crates/server/tests/stellar_delegated.rs`:
  - `delegated_approval_and_bundle` (AS-8.2: proposal `value` is the entry; bundle `auth_payload_value` `""` and `delegated_auth_entry_xdr`);
  - `delegated_approval_refusals`:
    - `E_d = E − 1`, a sub-invocation and another digest give their reasons;
    - another network's id gives `invalid_proposal_signature` (AS-15.3);
    - source-account credentials give `stellar_credentials_unsupported`;
    - a SEP-53 signature placed in an entry gives `invalid_proposal_signature` (AUTH-10);
    - after each, the signature list is unchanged;
  - `already_signed_comes_first` (AS-2.7);
  - `mutable_wallet_changes_after_sign_in` (AS-2.6): `G3` signs in; `classic_op` set-options `--med-threshold 2` gives `classic_account_multikey` on approve; then `AccountMerge` into the source gives `classic_account_not_found`.

  The mutable wallet runs in this one test only
- [x] T016 [US2] Add `delegated_proposals_execute_on_chain` to `crates/server/tests/stellar_delegated.rs`, the only submitting test of this binary (R9):
  - **AS-8**: prepare a transfer from the AS-8 account; A creates; `G` approves with a V1 entry, `E_d = E`; submit with the account entry only and expect `Failed(Some(Trapped))`; submit with both entries and expect `Success`; the proposal is gone;
  - **AS-8.4**: create a new proposal and approve with the same delegated nonce; expect `stellar_nonce_consumed` with `G`'s address;
  - **AS-9**: `G` creates on the wallet-only account with a V2 entry; submit both entries; expect `Success`.

---

## Phase 5: User Story 3, a wallet proposes (P2)

- [x] T017 [US3] Add `delegated_create_refusals` to `crates/server/tests/stellar_delegated.rs`: an invalid entry from `G` stores no proposal (list check), and on an existing proposal an invalid entry returns its error, not the existing proposal (PROP-19 steps 10 and 12). AS-9's success case is covered by T016
- [x] T018 [US3] Add `pause_gate_comes_after_the_entry`: add `diesel` and `diesel-async` workspace dev-dependencies to `crates/server/Cargo.toml`; set `paused_at` on the pause account with SQL through `COORDINATOR_TEST_DATABASE_URL`; check that an invalid entry returns its error, that a valid entry returns `GUARDIAN_ACCOUNT_PAUSED`, and that the signature list is unchanged

---

## Phase 6: User Story 4, an unsupported delegated signer stays visible (P2)

- [x] T019 [P] [US4] Add `delegated_contract_signer_is_unsupported` to `crates/server/tests/stellar_delegated.rs` (AS-14.2): A creates on the AS-14 account; the snapshot lists `delegated:<passkey account>` as `unsupported`. Keep feature 001's allowlist tests unchanged

---

## Phase 7: Polish

- [x] T020 [P] Testnet (R11):
  - extend `scripts/stellar-testnet-fixture.sh` with wallets `G` and `G2` (made multi-key with set-options), created and friendbot-funded on every run, and the AS-8, AS-9 and AS-14 accounts (the mutable-wallet and pause scenarios stay local only);
  - rename `scripts/test-testnet-webauthn.sh` to `scripts/test-testnet-stellar.sh` and `.github/workflows/testnet-webauthn.yml` to `testnet-stellar.yml`; the runner exports the wallet secrets from the CLI's identity store (`stellar keys secret`), so no new repository secret is needed;
  - run the SC-006 scenarios;
  - update the `README.md` line and run actionlint

- [x] T021 [P] Check that no `tracing` call or `Debug` prints a delegated entry, a proof or a signature, and add a unit test that formats `DecodedProof::Delegated` and `DelegatedEntry` (FR-010)
- [x] T022 Update the docs:
  - `docs/rfcs/0003-guardian-coordinator.md`: new §10.10 with the evidence, the R4 deviation, the not-built list and an Appendix D row;
  - `GATE0.md` (not-built list);
  - `docs/rfcs/0003-summary.md` (vector counts, recomputed from `NOT_RUN`)
- [x] T023 Run the full validation:
  - fmt, clippy, `gen-openapi --check`, `cargo test --workspace`;
  - `check-schema` on a free port, `test-postgres`, `test-stellar-local`, `test-e2e`, `test-evm-client`;
  - TLA+ `check.sh`, and actionlint;
  - confirm that `NOT_RUN` has no `delegated` or `classic_accounts` entry (SC-003)

---

## Dependencies

- T001, then T002.
- T003, then T004. T005 and T006 can run in parallel with T003 and T004.
- US1 (T007 to T011) needs T004 to T006 and T001.
- US2: T012 and T013 need T004; T014 needs T004; T015 needs T009, T013 and T014; T016 needs T013 and T014.
- US3 (T017 and T018) needs T013.
- US4 (T019) needs T001 only.
- Polish needs everything.

Order: US1, then US2, then US3; US4 can come at any time.

## Parallel examples

- T005 and T006, next to T003 and T004.
- T008 (wallet helper) next to T007.
- T014 (harness) next to T012 and T013.
- T019 any time after T001.
- T020 and T021 in polish.

## Implementation strategy

- **MVP**: Phases 1 to 3 (wallet sign-in and registration).
- **Then**: US2 (co-sign and execution), then US3; US4 is a small independent fixture test.
- Each phase ends green and is a reviewable commit.
