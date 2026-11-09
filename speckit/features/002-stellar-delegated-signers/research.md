# Research: Stellar delegated (G-address) signers

Decisions that resolve what the spec leaves to design. Requirement ids refer to
the Accounts UI Stellar spec (`9f0d4561`).

## R1. Where the code lives

**Decision**: a new pure module `crates/stellar/src/delegated.rs` holds:
- `DelegatedEntry::decode(bytes, max_bytes)`: the LIM-4 limit, then a strict
  XDR decode (`delegated_entry_invalid`), then SIG-5 step 1
  (`stellar_credentials_unsupported`);
- `DelegatedEntry::check_shape(signer_key, account, digest)`: SIG-5 steps 2 to 5
  (`delegated_entry_invalid`);
- `DelegatedEntry::verify(network_id, signer_key)`: SIG-6 over the V1 or V2
  preimage;
- `classic_account_check(thresholds, signer_id)`: AUTH-7 and SIG-7 steps 1 and 2;
- `chain_check(account, nonce_exists, e_d, e, latest, max_lifetime, …)`: SIG-7
  steps 1 to 4, in order.

The async code only reads the chain and calls these.

The callers change as follows:
- `auth.rs` gains `DecodedProof::Delegated([u8; 64])`, plus the SEP-53 arm in
  `decode_proof` and `verify_proof`, using the existing `sep53_hash` and
  `verify_ed25519_strict`.
- `family.rs` `check_login_signer` reads the classic account for a
  `delegated:G…` id.
- `signature.rs` `verify_approval` gains a delegated arm (decode, shape,
  signature).
- `flows.rs` runs the chain read and `chain_check` for create and approve.

**Rationale**: constitution II, and every vector runs offline. The vectors give
chain state abstractly (`account.exists`, `thresholds`,
`delegated_nonce_entry_exists`, `latest_ledger`, `max_proposal_lifetime_ledgers`),
which is exactly the input of `chain_check`.

## R2. Preimages

**Decision**: build `HashIdPreimage::SorobanAuthorization` (V1) or
`::SorobanAuthorizationWithAddress` (V2) from the entry's own nonce,
`signatureExpirationLedger` and root invocation, and from the credentials
address (V2 only), with the network's configured network id. The signed hash is
SHA-256 of its XDR, verified with `verify_ed25519_strict` (SIG-6). The §7.10
worked examples and the app's golden vector
(`signatures/delegated-preimage-app-golden-vector`) pin both forms.

## R3. Check order per operation

- **Sign-in**: decode (64 bytes, `invalid_input`); SEP-53 verify
  (`authentication_failed`); then, in `check_login_signer`, which the verify
  handler already calls before `commit_login`, read the classic account. This
  read happens after the proof and before the session lookup, the limit and the
  challenge consumption, outside the login transaction (FR-003). The vector
  `signin/session-join-at-limit-account-missing` already depends on this order
  in `crates/core/src/auth/handlers.rs` and needs no core change.
- **Approve** (core handler): membership, then already signed, then
  `verify_approval` (family: kind, decode, shape, signature, then the chain
  read and `chain_check`), then the append, whose transaction checks pause.
  This is SIG-11's order with no core change.
- **Create** (`flows.rs` `admit`): rule read, id check, classification, kind
  check, then the signature (decode, shape, signature, then the chain check),
  then the store applies pause and PROP-16. This is PROP-19's order.
- **Kind check first**: `verify_approval` checks `signature.kind` against the
  snapshot kind before any decode, as it does today (SIG-2).

## R4. Chain reads (FR-006)

**Decision**: one separate `getLedgerEntries` call for the classic account key
and the delegated nonce key, made after the signature check (FR-004 step 6), at
both create and approve. `L` is that call's `latestLedger`. Both keys are in that
one call, as SIG-7 requires.

**Why not batch at create**: Table 6-2 and CHAIN-11 (SHOULD) budget the
delegated keys into the call that reads the rule's verifier instances (PROP-19
step 8). But the nonce key comes from the entry, so batching would mean decoding
the entry before the kind check (step 9) and the `signature.kind` check (step
10), holding back its decode errors, and ordering an RPC failure of that call
behind later structure and signature errors. The plan review showed how
error-prone that is. A separate call keeps every error in source order at the
cost of one extra call at create, which is a recorded SHOULD deviation in
`docs/contract-changes.md` and RFC 0003. At approve, a separate call is what
CHAIN-4 allows anyway: the core reads the lifecycle before the family sees the
entry.

## R5. Bundle and proposal values (FR-008)

**Decision**: `BundleSignature` gains
`delegated_auth_entry_xdr: Option<String>`, with `skip_serializing_if =
"Option::is_none"` and `#[schema(nullable = false)]`, so the field is absent
(never null) for other kinds, as in EXEC-3's example. For a delegated signature,
`auth_payload_value` becomes `""` (today `flows.rs` `bundle` returns the stored
value for every kind) and `delegated_auth_entry_xdr` carries the stored entry.
`ProposalSignature.value` stays the stored bytes, so it is the entry (PROP-20).
OpenAPI is regenerated in the same step as the change (constitution V).

## R6. Limits and config

**Decision**: each network's config gets an optional `delegated_entry_max_bytes`
(default 2,048), mirroring `webauthn_sig_data_max_bytes` and threaded the same
way (LIM-4).

## R7. Logging

`DecodedProof::Delegated` and `DelegatedEntry` get length-only `Debug`.
`VerifiedApproval`, `AcceptedSignature` and `StoredSignature` are already
redacted (feature 001).

## R8. Local fixture (SC-002, SC-005)

`scripts/stellar-local.sh` adds:
- **Wallets**: three classic accounts, created with `stellar keys generate
  <name> --network coordinator-local --fund --overwrite`, so reruns work under
  `set -e`. Their secrets are exported and never printed.
  - `G` is the shared wallet.
  - `G2` is made multi-key with `stellar tx new set-options --med-threshold 2`,
    for AS-4.2.
  - `G3` is a mutable wallet, changed by the AS-2.6 test only.
- **AS-8 account**: signers `External(ed25519 verifier, A)` and `Delegated(G)`,
  no policies, so every signer must sign. The CLI JSON is `{"Delegated":"G…"}`
  (the constructor's `Signer::Delegated(Address)`).
- **Mutable-wallet account**: signers `External(A)` and `Delegated(G3)`, no
  policies, for AS-2.6.
- **Pause account**: a copy of the AS-8 rule, used only by the pause-gate test,
  so pausing it affects no other test.
- **AS-9 account**: signer `Delegated(G)` with the threshold policy at 1.
- **AS-14 account**: signers `External(A)` and `Delegated(C2)`, with `C2` the
  passkey account, no policies. Only `External` keys are canonicalized at
  construction.

Each smart account that executes is funded through the native asset contract.
Step 1 confirms the fixture by reading the rules back.

## R9. Execution harness (SC-002)

**Decision**: extend `crates/server/tests/common/stellar_submit.rs`:
- **Delegated entries**: `delegated_entry(key, account, digest, nonce, e_d,
  version)` builds and signs a V1 or V2 entry. It is checked against the §7.10
  worked examples (V1 and V2 signed hashes and entries) before any use.
- **Several entries**: `resources` and `submit` take a list of auth entries.
- **Classic operations**: `classic_op` submits a `SetOptions` or `AccountMerge`
  signed by a wallet key, for AS-2.6.
- **The `G` slot**: once R5 lands, the bundle gives `Delegated(G)` an empty
  `auth_payload_value`, and the AuthPayload maps it to empty bytes.

**One submitting test**: every on-chain submission shares one source account,
and the e2e tests run in parallel. So AS-8 (with its negative control, a
submission without the delegated entry, which traps), AS-9, and the "nonce
already used" scenario of AS-8.4 run sequentially in one test. That last
scenario reuses the delegated nonce that the AS-8 execution consumed. The
AS-2.6 test changes `G3` with classic operations from its own key, so it doesn't
use the source account.

## R10. Storage evidence (SC-004)

Each refusal class gets one Postgres-backed e2e test:
- **Refused proof**: a bad SEP-53 proof, then a valid retry on the same
  challenge.
- **Chain refusal at sign-in**: the multi-key `G2`.
- **RPC failure at sign-in**: a new `start_with(StartOptions { rpc_url, … })`
  variant of `common::start` points the network at a dead URL. The test gets
  `rpc_unavailable`, then verifies the same challenge against a healthy instance
  on the same database, which proves the challenge stayed unconsumed.
- **Session limit with a missing account**: the session is filled to the limit
  with Ed25519 keys from distinct seeds, then a nonexistent `G` joins. It must
  report `classic_account_not_found`, and the session's signers must be
  unchanged. This is the Postgres evidence for
  `signin/session-join-at-limit-account-missing`, which stays in
  `postgres_session_vectors.rs`'s `PROOF_REFUSED` list.
- **Entry structure, signature, and delegated nonce or expiration failures**:
  after each, the signature list is unchanged.
- **Pause gate**: `crates/server` gains `diesel` and `diesel-async`
  dev-dependencies (workspace crates), and the test sets `paused_at` on the
  dedicated pause account with SQL. It then checks that an invalid entry returns
  the entry's error, not `account_paused`, that a valid entry returns
  `account_paused`, and that nothing is stored.

## R11. Testnet (SC-006)

`scripts/stellar-testnet-fixture.sh` adds:
- wallets `G` and `G2` (multi-key through set-options), created with `stellar
  keys generate --fund` on every run, so testnet friendbot pays for them and no
  repository secret is needed;
- the AS-8, AS-9 and AS-14 accounts.

The mutable-wallet and pause scenarios run on the local network only, because
they change shared accounts and SC-006 doesn't require them.

The runner reads the wallet secrets back with `stellar keys secret` and exports
them. The CLI keeps those throwaway keys in its identity store on disk, which is
harmless on a CI runner. The script and workflow are renamed to
`test-testnet-stellar.sh` and `testnet-stellar.yml`, and they run every SC-006
scenario. As in feature 001, nothing here has run yet.

## R12. Vector bookkeeping

- **`classic_accounts`**: add `("classic_accounts", None)` to `RUN_HERE` in the
  same step as the new test that calls `classic_account_check` on the decoded
  entry, and remove the prefix from `NOT_RUN`.
- **Login proofs**: `login_proofs` takes the delegated cases, with the chain stub
  from `input.chain.account`, and the delegated session-join proof check.
- **Approvals**: `approvals` takes the 35 delegated cases whose `check` is
  absent; its count becomes 86. It filters out
  `signatures/delegated-preimage-app-golden-vector` (`check:
  delegated_preimage`, a different input shape), which gets its own test.
- **Live case**: `live_recorded_state` handles
  `live/nonce-consumed-classic-account` by checking the nonce key under a `G`
  address.
- **Session limit with a missing account**: checked offline as a chain refusal,
  and against Postgres by the R10 e2e test.
- `PINNED_CASES` is unchanged.

## R13. Code the plan touches that the first draft missed

- **Approval signatures**: `signature::verify_approval(snapshot_kind, key_data,
  digest, …)` grows a context struct: the signer id, account address, network
  id, `E`, and the WebAuthn and delegated limits.
- **`flows::approval`**: its early return for non-`External` signers goes.
- **`vectors.rs` `approvals()`**: it no longer assumes `External`.
- **Classic account decoding**: a new helper, `chain::classic_account(data)`,
  returns the thresholds. A non-Account entry under an account key is
  `rpc_validation_failed` (CHAIN-10).
- **Call count**: AS-9's create goes from zero `getLedgerEntries` calls for
  verifier instances to one delegated call (R4).
- **SC-001**: the published schemas are checked by the existing OpenAPI tests;
  SC-001 is reworded to match feature 001's.
