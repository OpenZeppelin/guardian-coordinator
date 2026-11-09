# Feature Specification: Stellar WebAuthn (passkey) signers

**Feature Branch**: `001-stellar-webauthn-signers`
**Created**: 2026-11-09
**Status**: Draft (revised after independent review, 2026-11-09)
**Input**: User description: "WebAuthn (passkey) signers for the Guardian Coordinator Stellar family: login proofs, session joins, proposal creation and approvals for WebAuthn external signers against the allowlisted WebAuthn verifier, per the Accounts UI Stellar requirements spec and its test vectors."

**Source requirements**: Accounts UI `GUARDIAN_STELLAR_REQUIREMENTS_SPEC.md` (private
repository, commit `9f0d4561`, 2026-10-20): NET-11, NET-12, SESS-5, SESS-6,
SESS-7, SESS-16, AUTH-1, AUTH-4, AUTH-6, AUTH-7, AUTH-8, AUTH-10, AUTH-11,
AUTHZ-3, AUTHZ-9, PROP-12, PROP-13, PROP-16, PROP-19, SIG-1, SIG-2, SIG-4,
SIG-10, SIG-11, LIM-3, §7.9, §7.13, §9.1, and acceptance scenarios AS-3, AS-5,
AS-7 and AS-14. Where this specification and that one differ, that one wins
unless RFC 0003 records an amendment.

## Context

The coordinator's Stellar family accepts only Ed25519 signers today. Smart
accounts built with the Accounts UI are usually controlled by passkeys, which
appear on chain as `External` signers checked by the allowlisted WebAuthn
verifier contract. Until the coordinator accepts them, a passkey holder cannot
sign in, cannot create or approve a proposal, and a rule that mixes an Ed25519
key and a passkey cannot be coordinated end to end. The spec's vectors for
these checks (50 offline cases, the passkey session join, and two recordings
of on-chain verifier behavior) are listed as not run in the vector tests.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - A passkey holder signs in (Priority: P1)

A person whose passkey is a signer of a Stellar smart account asks the
coordinator for a sign-in challenge, approves it with their passkey, and gets a
session for that network, exactly as an Ed25519 signer does today.

**Why this priority**: Every other passkey action needs a session.

**Independent Test**: With a software passkey for a signer of a local-network
account, request a challenge, produce the assertion, verify it, and list
proposals with the returned session.

**Acceptance Scenarios**:

1. **Given** a signer id whose key data is a valid passkey public key and whose
   verifier runs allowlisted WebAuthn code, **When** the client sends an
   assertion whose challenge is the issued message's first line followed by
   the message hash, **Then** verify returns 200 and the session lists the
   signer with kind `webauthn` (AS-3.1).
2. **Given** the same signer, **When** the assertion has user verification
   clear, a high-S signature, or a challenge of any other value (the hash of
   the message alone, a proposal's auth digest, or a tag from another message
   version), **Then** verify fails with `authentication_failed` (AS-3.2,
   AUTH-4, AUTH-11).
3. **Given** a valid assertion, **When** the signer's verifier instance does not
   exist, **Then** verify fails with `stellar_signer_unsupported`
   (`verifier_not_deployed`); **when** the instance is not Wasm or its hash is
   not on the WebAuthn allowlist, it fails with `stellar_signer_unsupported`
   (`verifier_not_allowlisted`); **when** the read fails it fails with
   `rpc_unavailable`, or `rpc_validation_failed` for a malformed answer. In
   every case no signer is added (AUTH-7).
4. **Given** a sign-in request whose proof kind does not match the signer id
   (an Ed25519 proof for a passkey id, or a passkey proof for an Ed25519 id),
   **When** it is verified, **Then** it fails with `invalid_input` (AUTH-6).
5. **Given** an `external:` id whose key data is 64 bytes, 257 bytes, has a
   compressed-point prefix, is off the curve, or has an x coordinate at or above
   the field prime, **When** a challenge is requested, **Then** it fails with
   `stellar_signer_unsupported` (`key_data_invalid`) before any chain read; an
   id with uppercase hex or another malformed form fails with `invalid_input`
   (SESS-5 step 2, NET-11).

---

### User Story 2 - A passkey approves a proposal (Priority: P1)

A passkey signer of a proposal's rule approves it with an assertion over the
proposal's auth digest. The coordinator verifies and stores it, and the
executable bundle returns it in the form the account's AuthPayload needs.

**Why this priority**: This is the passkey co-signer case of AS-7, the main
reason Accounts UI needs the coordinator.

**Independent Test**: On the local network, an Ed25519 signer creates a
proposal on an account whose rule 0 has an Ed25519 signer, a passkey signer and
a threshold policy of 2; the passkey signer approves; the bundle holds both
signatures; the test client writes the AuthPayload in host order and submits
the entry successfully.

**Acceptance Scenarios**:

1. **Given** a proposal whose rule snapshot lists the acting passkey signer,
   **When** it approves with a valid assertion over the auth digest, **Then**
   the approval is stored and the bundle returns it with the signer's
   `signer_xdr` and the assertion as its `auth_payload_value` (AS-7.2).
2. **Given** the same proposal, **When** the approval's value is larger than the
   configured limit or is not a well-formed WebAuthn value, **Then** it fails
   with `invalid_stellar_proposal` (`webauthn_sig_data_invalid`) (SIG-2, LIM-3).
3. **Given** a well-formed value that fails any verification step (wrong
   challenge, user presence or verification clear, backup-state flags
   inconsistent, signature not low-S or not valid for the key, client data over
   1,024 bytes or not a strict JSON object), **When** it is submitted, **Then**
   it fails with `invalid_proposal_signature` (SIG-2).
4. **Given** an approval whose `signature.kind` differs from the acting signer's
   kind in the rule snapshot, **When** it is submitted, **Then** it fails with
   `invalid_stellar_proposal` (`signature_kind_mismatch`) (SIG-2).
5. **Given** the proposal holds both signatures, **When** the test client
   submits the entry with them written into the AuthPayload, **Then** the
   transaction succeeds and the next get fails with `proposal_not_found`
   (AS-7.3).
6. **Given** a failed approval of any kind above, **When** the proposal is read,
   **Then** its signature list is unchanged.

---

### User Story 3 - A passkey proposes (Priority: P2)

A passkey signer creates a proposal with its own assertion over the auth digest
as the first signature.

**Why this priority**: Needed for passkey-only accounts; in mixed rules the
Ed25519 signer can propose.

**Independent Test**: A passkey signer of rule 0 creates a proposal; the stored
proposal shows the passkey signer as proposer with its signature.

**Acceptance Scenarios**:

1. **Given** a registered account whose rule lists the passkey signer, **When**
   it creates a proposal with a valid assertion over the stated auth digest,
   **Then** the proposal is stored with that signer as proposer and its
   signature as the only one.
2. **Given** a rule that does not list the acting signer's id, **When** it
   creates, **Then** create fails with `signer_not_authorized` before the rule's
   signers are classified; **given** a rule that lists the id with another kind
   (for example under an unallowlisted verifier), **then** create fails with
   `signer_not_authorized` after classification (PROP-12).
3. **Given** a member passkey signer, **When** the signature input fails SIG-2 or
   SIG-4, **Then** create fails with the same codes as an approval
   (`signature_kind_mismatch`, `webauthn_sig_data_invalid`,
   `invalid_proposal_signature`) and no proposal is stored.
4. **Given** an active proposal with the same id already exists, **When** a
   member passkey signer creates it again, **Then** create returns the existing
   proposal unchanged and the new signature is not stored (PROP-16).
5. **Given** a rule whose other signer is a passkey under an unallowlisted
   verifier, **When** a supported signer creates a proposal, **Then** create
   succeeds and the snapshot shows that signer as `unsupported` (PROP-13,
   AS-14).

---

### User Story 4 - A passkey joins an existing session (Priority: P2)

A browser already signed in with one signer of a network adds a passkey signer
to the same session, so the user can act as either.

**Independent Test**: Sign in with an Ed25519 signer, then verify a passkey
assertion presenting that session's cookie.

**Why this priority**: Joins already work for Ed25519; passkeys must behave the
same.

**Acceptance Scenarios**:

1. **Given** a session holding an Ed25519 signer, **When** a passkey signer
   verifies a valid assertion presenting that session, **Then** the session
   holds both signers, keeps its expiry, and gets a new token.
2. **Given** a session at the signer limit, **When** a passkey signer not in it
   joins, **Then** the join fails with `stellar_session_signer_limit` and the
   challenge stays usable.

---

### User Story 5 - Proofs and approvals cannot be swapped (Priority: P1)

A sign-in proof must never work as an approval, and an approval must never work
as a sign-in proof, so a page that obtains one cannot use it as the other.

**Why this priority**: This is the property that makes it safe to use one
passkey for both (AUTH-10). It is a release blocker.

**Independent Test**: Run the spec's domain-separation scenario, and on the
local network present a sign-in proof to the deployed WebAuthn verifier.

**Acceptance Scenarios**:

1. **Given** a passkey signer V with a pending sign-in challenge, **When** an
   Ed25519 signer creates a proposal whose stated digest is the hash of V's
   sign-in message, V approves it, and that approval's assertion is sent as V's
   sign-in proof, **Then** create and approve succeed, the proposal stays stored
   as given, and verify fails with `authentication_failed` (AS-5.4).
2. **Given** a valid passkey sign-in proof, **When** the deployed WebAuthn
   verifier is asked to verify it as an authorization, once with the payload
   set to the hash of the message and once with the 59 challenge bytes,
   **Then** it refuses both with `Error(Contract, #3114)` (AUTH-10).

### Edge Cases

- Key data longer than 65 bytes: only the first 65 bytes are the public key;
  the rest is the credential id and is never interpreted.
- 32-byte key data under a WebAuthn verifier, or 65 bytes or more under an
  Ed25519 verifier: the signer is `unsupported` (NET-12).
- A WebAuthn value with trailing bytes, an extra map entry, keys out of order,
  a missing or absent map, or a 63-byte signature: structure invalid.
- Client data with a duplicated `type` or `challenge` member, an escaped or
  backslash-containing string, a non-string type, an array instead of an
  object, or invalid UTF-8: verification fails.
- Challenge in standard base64, with padding, or otherwise differently encoded:
  verification fails; the challenge is compared as a string, never decoded.
- Origin, RP ID hash, signature counter, extensions and attestation are not
  checked, the same as the on-chain verifier.
- Authenticator data of 36 bytes: verification fails (at least 37).
- `r` or `s` zero, or `r` equal to the group order: verification fails.
- The same passkey under two verifiers: two signer ids and two signers.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: The coordinator MUST accept an `external:` signer id at challenge
  and verify only when its key data is exactly 32 bytes, or 65 to 256 bytes with
  a valid uncompressed P-256 key in the first 65 bytes; other key data MUST fail
  with `stellar_signer_unsupported` (`key_data_invalid`), and an id without the
  form of a signer id with `invalid_input`, before any chain read (SESS-5,
  NET-11). As the acting signer of register, create, approve or cancel, such an
  id MUST fail with `authentication_failed` (AUTHZ-9).
- **FR-002**: The coordinator MUST classify an `External` signer as `webauthn`
  only when its key data passes FR-001 at 65 to 256 bytes and its verifier
  instance runs Wasm whose hash is on the network's WebAuthn allowlist;
  otherwise it is `unsupported` (NET-12).
- **FR-003**: The coordinator MUST accept a sign-in proof of kind `webauthn` for
  a WebAuthn signer id, and MUST refuse a proof kind that does not match the
  signer id with `invalid_input` (AUTH-6).
- **FR-004**: The coordinator MUST verify a WebAuthn sign-in proof with every
  check of SIG-4, with the expected challenge equal to the first line of the
  issued message (its version tag) followed by the SHA-256 of the message (59
  bytes, 79 characters), and MUST NOT accept any other challenge, including one
  carrying another version's tag (AUTH-4, AUTH-11).
- **FR-005**: For sign-in, the coordinator MUST verify the proof before any
  chain read, then require the verifier instance to exist and run allowlisted
  WebAuthn code, with the failures of User Story 1 scenario 3 (AUTH-7, AUTH-8).
- **FR-006**: For create, the coordinator MUST check the first signature in the
  order of PROP-12 and PROP-19: the acting signer's id among the rule's signers
  (no chain read, `signer_not_authorized`); then read and classify the rule;
  then the snapshot kind equal to the acting signer's kind
  (`signer_not_authorized`); then SIG-2 and SIG-4 against the stated auth
  digest. An existing proposal with the same id MUST be returned unchanged
  without storing the new signature (PROP-16).
- **FR-007**: For approve, the coordinator MUST take the acting signer's kind
  from the stored rule snapshot, MUST NOT read the verifier, and MUST verify the
  signature by SIG-2 and SIG-4 against the stored auth digest (SIG-11).
- **FR-008**: The coordinator MUST NOT check origin, cross-origin, top origin,
  RP ID hash, signature counter, extensions or attestation (SIG-4).
- **FR-009**: The coordinator MUST refuse a decoded WebAuthn value larger than
  the configured limit, defaulting to 4,096 bytes, with `invalid_input` for a
  sign-in proof and `invalid_stellar_proposal` (`webauthn_sig_data_invalid`) for
  a signature (LIM-3).
- **FR-010**: The coordinator MUST map structure failures to `invalid_input`
  (sign-in) or `invalid_stellar_proposal` (`webauthn_sig_data_invalid`)
  (signature), and verification failures (SIG-4 steps 2 to 11) to
  `authentication_failed` (sign-in) or `invalid_proposal_signature`
  (signature) (AUTH-4, SIG-2).
- **FR-011**: A refused sign-in MUST leave the challenge unconsumed and the
  session's signers and token unchanged; a refused create MUST store no
  proposal; a refused approve MUST leave the proposal's signatures unchanged.
- **FR-012**: The coordinator MUST store an accepted WebAuthn signature
  byte-for-byte and return it as the signer's AuthPayload value in the
  executable bundle (SIG-1).
- **FR-013**: Session joins, membership, cancel and the signer limit MUST treat
  WebAuthn signers exactly as Ed25519 signers; a signer's kind comes only from
  its verified proof and the chain (SESS-7, SESS-16, AUTHZ-3).
- **FR-014**: The coordinator's acceptance rules MUST be at least as strict as
  the pinned on-chain WebAuthn verifier (SIG-10), and no sign-in proof it
  accepts may be accepted by that verifier as an authorization (AUTH-10). Both
  MUST be shown against the generator's recorded crosscheck: for every recorded
  result (all 58 are Ed25519 or WebAuthn), the coordinator's verdict equals the
  recorded coordinator verdict, every approval it accepts is recorded as
  chain-accepted, and every sign-in proof it accepts is recorded as
  chain-refused.
- **FR-015**: The coordinator MUST NOT log WebAuthn proof or signature values,
  client data or authenticator data.
- **FR-016**: Every offline WebAuthn vector case MUST run in the tests and the
  `signin/webauthn-` and `signatures/webauthn-` prefixes MUST leave the vector
  tests' not-run list. The session-join case MUST run its proof check offline
  and its join against Postgres. The recorded on-chain refusal MUST leave the
  not-run list and be matched by a local-network test that makes the same two
  probes (User Story 5 scenario 2).
- **FR-017**: The generated OpenAPI documents and `docs/contract-changes.md`
  MUST describe the WebAuthn proof and signature inputs and their error reasons.
  No TypeScript package changes, since no Stellar TypeScript client exists yet;
  that feature MUST run the same vectors.

### Key Entities

- **WebAuthn signer**: an on-chain `External` signer whose verifier runs
  allowlisted WebAuthn code; identified by verifier address and key data
  (public key plus optional credential id).
- **WebAuthn value**: the assertion a passkey produces, carried as the
  account's AuthPayload value: authenticator data, client data and a 64-byte
  low-S signature.
- **Challenge**: the bytes a passkey signs over: the auth digest for an
  approval, or the issued message's version tag plus the message hash for a
  sign-in.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: On the local network, for a passkey session, challenge, verify,
  list, get, approve and executable all return 200, and no request carries a
  field an Ed25519 signer's request does not, other than `webauthn` as the
  proof or signature kind.
- **SC-002**: A proposal on a rule with one Ed25519 and one passkey signer and a
  threshold policy of 2 is collected through the coordinator and executes on
  the local network on the first submission.
- **SC-003**: The 50 offline WebAuthn cases and the session-join case run and
  pass; the on-chain refusal recording is replaced by the local-network probes,
  which pass; the crosscheck recording runs and leaves the not-run list. The
  not-run list then holds no `signin/webauthn-` or
  `signatures/webauthn-` entry; the remaining WebAuthn-related entries
  (`live/real-entry-*` entry decoding, client work) keep their reasons.
- **SC-004**: Every negative vector's error is raised before any storage write:
  shown by one Postgres-backed test per refusal class (a refused sign-in proof
  leaves the challenge unconsumed and the session's signers and token unchanged;
  a refused first signature stores no proposal; a refused approval leaves the
  signature list unchanged), together with the offline vector tests that map
  each negative vector to one of those classes. Vector assertions are bound to
  fixed, already-expired challenges, so they cannot be replayed through the
  live verify path one by one.
- **SC-005**: The crosscheck test of FR-014 reports zero cases where the
  coordinator accepts what the recorded chain refuses for an approval, and zero
  where it accepts a sign-in proof that the recorded chain accepts.
- **SC-006**: Before a release candidate, User Story 1 scenario 1 and User
  Story 2 scenarios 1 and 5 pass on Stellar testnet against the registry
  WebAuthn verifier, as the spec's scenarios require on both profiles (§9.1).
  This gate does not block merging the feature.

## Assumptions

- The pinned WebAuthn verifier wasm (`crates/stellar/tests/contracts/webauthn-verifier.wasm`,
  hash `e63a030d…6d72b76`) is the code the spec describes, and the local
  network already deploys it.
- The local network gets a second account fixture: rule 0 with an Ed25519
  signer, a passkey signer under the WebAuthn verifier, and a threshold policy
  of 2. The test, not the coordinator, builds the AuthPayload in host order and
  submits the transaction (constitution I).
- Tests produce passkey assertions with a software P-256 key and hand-built
  authenticator data and client data; no browser is needed. A browser smoke
  test belongs to the Stellar TypeScript client feature.
- The Stellar TypeScript client, including assertion helpers and DER-to-low-S
  conversion, is a separate feature; this feature is server side only.
- Delegated (G-address) signers stay out of scope and on the not-run list.
- No new error codes: every code and reason used here is already in the spec's
  registry and the coordinator's Stellar code list.
