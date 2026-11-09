# Research: Stellar WebAuthn (passkey) signers

Every decision below resolves a design question the spec leaves open. Source
requirement ids refer to the Accounts UI Stellar spec (`9f0d4561`).

## R1. P-256 verification

**Decision**: use the existing `p256 = 0.13.2` dependency as is. Its default
features already include `ecdsa`, so the manifest and lockfile do not change.
Verify with `VerifyingKey::verify_prehash` (import the `PrehashVerifier` trait)
over `SHA-256(authenticator_data ‖ SHA-256(client_data))`. Before verifying,
check `1 ≤ r < n` and `1 ≤ s ≤ (n − 1) / 2` on the raw 32-byte big-endian
values, and refuse a high-S signature instead of normalizing it.

**Rationale**: SIG-4 steps 9 to 11 follow the host's `ecdsa_signature_from_bytes`
and `secp256r1_verify_signature`. p256 uses the default `VerifyPrimitive`, which
accepts high-S signatures, so the low-S rule must be our own explicit check.
`Signature::from_scalars` refuses zero and values of `n` or more. Placing the
range check before verification is safe, because every failure of steps 2 to 11
maps to the same code.

**Alternatives considered**: `ring` (a second crypto stack, and no prehash
API).

## R2. Decoding the WebAuthn value

**Decision**: decode the value with the existing strict `decode_xdr::<ScVal>`.
`from_xdr` reads to the end, so trailing bytes and non-zero padding are refused;
the depth limit is 500. Require `ScVal::Map(Some(map))` with exactly three
entries whose keys are `Symbol` `authenticator_data`, `client_data` and
`signature` in that order. `ScMap` keeps the encoded order, so the key-order
check is direct. Each value must be `ScVal::Bytes`, with `signature` exactly 64
bytes.

**Size limit (LIM-3)**: LIM-3 requires a configured size, so the limit is
configurable. Each network's config gets an optional `webauthn_sig_data_max_bytes`
setting, defaulting to 4,096. It is threaded into `decode_proof` and
`verify_approval` and checked on the decoded bytes before the XDR decode.
`docs/` documents the setting.

**Rationale**: SIG-4 step 1, ENC-4 and LIM-3. The vectors cover trailing bytes,
an absent map, a bare value, keys out of order, an extra key and a 63-byte
signature; all of these are structure failures.

## R3. Client data parsing

**Decision**: in order:
1. require at most 1,024 bytes;
2. require valid UTF-8 with no `0x5C` byte;
3. parse with `serde_json`, using a visitor that requires a top-level object,
   counts only the top-level `type` and `challenge` members, and reads every
   other value, nested ones included, as `IgnoredAny`;
4. require exactly one `type` and one `challenge`, both JSON strings;
5. require `type == "webauthn.get"`;
6. compare `challenge` as a string with `base64url_nopad(C)`.

**Rationale**: SIG-4 steps 2 to 6. Without backslashes, a JSON string cannot
contain escapes, so a member name compared byte for byte is its true name, and
the challenge string is exactly what the authenticator hashed.
`serde_json::Value` keeps the last of two duplicate members and would hide a
duplicate, which is why a counting visitor is used. The review checked this
against every vector: duplicate members, a backslash anywhere, escaped
challenges, an array at the top level, a non-string type, invalid UTF-8, extra
members and member order.

**Recorded deviation**: serde_json refuses nesting deeper than 128 levels.
Client data within 1,024 bytes could be valid JSON that deep, which SIG-4 step
3 would accept. This is stricter than the spec, so SIG-10 still holds, and
real assertions are flat. It is recorded in `docs/contract-changes.md` rather
than lifted with `unbounded_depth`, which would change serde_json for the whole
workspace.

**Alternatives considered**: comparing decoded challenge bytes. The spec
forbids it, because decoding would admit padding and the standard alphabet.

## R4. Expected challenges

**Decision**:
- **Approval:** `C` is the 32 stored auth digest bytes.
- **Sign-in:** `C` is the issued message's first line (bytes up to the first
  line feed) followed by `SHA-256(message)`.

The sign-in challenge comes from the message the coordinator rebuilds from
the stored challenge, so a proof over another version's tag fails.

**Rationale**: AUTH-4 and AUTH-11. The existing `webauthn_session_challenge`
concatenates the constant tag; deriving the tag from the issued message keeps
the two from drifting when a v2 message is introduced. The vector
`signin/webauthn-tag-other-version` covers the case.

## R5. Where the code lives

**Decision**: a new pure module `crates/stellar/src/webauthn.rs` holds
`WebauthnValue::decode` (structure) and `WebauthnValue::verify(challenge,
key)` (steps 2 to 11). The two callers add a WebAuthn arm and nothing else:
- `auth.rs`: `DecodedProof::Webauthn`, `decode_proof`, `verify_proof`;
- `signature.rs`: `verify_approval`.

`check_login_signer` maps the proof to `SignerKind::Webauthn`, so the existing
`check_verifier` enforces AUTH-7. Core code does not change.

**Rationale**: constitution II (family cryptography stays in the network
crate). The create order of PROP-12 and PROP-19 already holds in
`flows.rs::admit`: rule read, id check, classification, kind check, then the
signature. Only the signature arm is new.

## R6. Error mapping

**Decision**: one internal enum, `WebauthnFailure { Structure, Verification }`.
`Structure` maps to `invalid_input` for a proof and to `invalid_stellar_proposal`
(`webauthn_sig_data_invalid`) for a signature. `Verification` maps to
`authentication_failed` for a proof and to `invalid_proposal_signature` for a
signature.

**Rationale**: AUTH-4, SIG-2 and LIM-3 split codes on exactly this line. One
enum keeps the two call sites from drifting.

## R7. Logging

**Decision**: `WebauthnValue` and `DecodedProof` get a hand-written `Debug`
that prints only lengths. No `tracing` call takes a proof or a signature
value.

**Rationale**: constitution invariant "logs never contain ... signatures,
proofs" (FR-015).

## R8. Evidence for SIG-10 and AUTH-10 (FR-014, SC-005)

**Crosscheck replay**: a new vector test, `onchain_crosscheck`, reads
`live/onchain-verifier-crosscheck`. Its 58 results are 46 approvals and 12
sign-in proofs; all are Ed25519 or WebAuthn, and every named vector is in the
file. The sign-in proofs share one stored challenge. For each result the test:
1. recomputes `arguments_sha256 = SHA-256(payload ‖ key_data ‖ sig_data)`
   from the named vector (the payload is the auth digest for an approval, and
   `SHA-256(message)` for a proof) and asserts it equals the recorded value, so
   a regenerated vector file cannot silently diverge from the recording;
2. re-runs the vector through the coordinator's verification and asserts the
   verdict equals the recorded `guardian` verdict;
3. asserts that `accepted` implies chain `accepted` for approvals, and chain
   `refused` for proofs.

**On-chain probes**: `live/local-webauthn-proof-refused-on-chain` is replaced
by a test in `local_network.rs` that simulates the deployed verifier's
`verify(signature_payload, key_data, sig_data)` with the vector's exact
arguments. `verify` is stateless, so the arguments replay as recorded. There
are three probes:
- `proof-with-message-hash`: refused with `Error(Contract, #3114)`;
- `proof-with-challenge-bytes`: refused with `Error(Contract, #3114)`;
- `untagged-assertion-with-message-hash`: returns `true`. This positive control
  proves the harness calls the verifier correctly.

**Coverage bookkeeping**: `vectors.rs` gets a `RUN_ON_LOCAL_NETWORK` list,
analogous to `RUN_WITH_POSTGRES`, that names the probe case. `handled`
includes that list. `live_recorded_state` skips the ids that the crosscheck
test and the local-network list handle, so its count stays 22.

**Rationale**: the recording names a contract on the generator's own network,
but our local deployment of the same wasm hash gives the same results. These
are read-only simulations (constitution I).

## R9. Storage evidence for negative vectors (SC-004)

**Decision**: each refusal class gets one Postgres-backed test in
`crates/server/tests/stellar_webauthn.rs`, driven through HTTP on the local
network:
- a refused sign-in leaves the challenge open, and a retry with a valid
  assertion over the same challenge succeeds;
- a refused join leaves the session's signers and token unchanged;
- a refused first signature stores no proposal;
- a refused approval leaves the signature list unchanged.

The offline vector tests assert that each negative vector fails inside the
proof or signature check, which runs before storage.

**Rationale**: vector assertions are bound to fixed challenges with expiry
times in the past, so they cannot pass the live verify path. Spec SC-004 was
amended accordingly.

## R10. Local fixture with a passkey signer (SC-002, User Story 2)

**Decision**: `scripts/stellar-local.sh` deploys a second account whose rule 0
has three signers and a threshold policy of 2:
- signer A: the existing Ed25519 seed `0x44`, under the Ed25519 verifier;
- signer P: a software passkey with a fixed P-256 test key and a 16-byte
  credential id, under the WebAuthn verifier;
- signer U: a 65-byte P-256 key under the Ed25519 verifier, which classifies
  as `unsupported`. It serves User Story 3 scenario 5 and AS-14; two of three
  signers can still execute.

The script also:
- deploys the native asset contract if quickstart lacks it, and funds the
  passkey account through it;
- friendbot-funds a fixed, published test source seed for the harness;
- exports `STELLAR_LOCAL_PASSKEY_ACCOUNT`, the policy address and
  `STELLAR_LOCAL_SOURCE_SECRET`.

**Check**: step 1 confirms the policy install parameters by reading rule 0 back
(policy count 1) and by simulating `get_threshold` on the policy contract for
rule 0, which must return 2. `parse_context_rule` keeps only `policy_count`, so
the rule read alone cannot show the threshold.

## R11. On-chain execution harness (SC-002, User Story 2 scenario 5)

**Decision**: add a test-only helper, `crates/server/tests/common/stellar_submit.rs`,
using `stellar-xdr` and the Soroban RPC. In order, it:
1. builds a native-asset `transfer` from the passkey account;
2. simulates it with `useUpgradedAuth`, or rewraps the returned
   `SorobanCredentials::Address` as `AddressV2` (the struct is identical), and
   sets the signature expiration ledger to `L + 1000`. That value satisfies the
   coordinator's window (`L < E ≤ L + M`) and the host's TTL bound
   (`E ≤ A + maxEntryTTL − 1`);
3. computes the signature payload and the auth digest (spec §7.4 and §7.5),
   checked against the `auth_digests/` vectors;
4. creates the proposal through the coordinator, approves with the passkey,
   and reads the bundle;
5. writes the AuthPayload `{context_rule_ids, signers}` with the map in host
   order (spec §7.6), checked against `auth_payloads/host-order-*`;
6. re-simulates in enforcing mode for resources, signs the envelope with
   `STELLAR_LOCAL_SOURCE_SECRET`, sends, and polls `getTransaction`.

**Dev dependencies**: `crates/server/Cargo.toml` gains `p256`, `stellar-xdr`,
`sha2` and `base64`. All are workspace crates, so no new packages are added.

**Rationale**: no submission harness exists today, and Gate 0 tests use random
digests that no entry backs. The harness is test code; the coordinator itself
never builds or submits (constitution I). The client-side vectors stay in
`NOT_RUN` as client work until the Stellar TS client runs them.

**Alternatives considered**: the Stellar CLI. It cannot inject a custom
AuthPayload signature map.

## R12. Testnet gate (SC-006)

**Decision**:
- `scripts/stellar-testnet-fixture.sh` deploys, on testnet, an account whose
  rule 0 has an Ed25519 signer and a passkey signer under the registry
  verifiers, plus the registry threshold policy. It writes the coordinator's
  testnet config.
- The manual workflow `.github/workflows/testnet-webauthn.yml` runs the fixture
  and the SC-006 scenarios with the public RPC. A repository secret holds a
  funded testnet source seed.
- The job is written in this feature, run before the release candidate, and
  kept out of PR CI.

## R13. Kind mismatch at create (User Story 3 scenario 2, second half)

**Decision**: with one allowlist and unchanged chain state, the session kind and
the snapshot kind are always equal, because both come from `classify` with the
same allowlists, and the signer id includes the verifier. The test therefore:
1. signs the passkey in;
2. restarts the coordinator with a WebAuthn allowlist that lacks the verifier's
   hash;
3. creates, and expects `signer_not_authorized`.

The restart pattern exists in
`concurrent_approvals_keep_every_signature_and_survive_restart`.

## R14. Software passkey

**Decision**: `common/passkey.rs` signs with p256 and calls
`Signature::normalize_s()` before encoding.

**Rationale**: p256 signs with the default `SignPrimitive`, which does not
normalize `s`. Without normalization, about half of all assertions would be
high-S, our own SIG-4 step 9 would refuse them, and the e2e tests would be
flaky.
