# Feature Specification: Stellar delegated (G-address) signers

**Feature Branch**: `002-stellar-delegated-signers`
**Created**: 2026-11-09
**Status**: Draft (revised after independent review, 2026-11-09)
**Input**: User description: "Delegated (G-address) signers for the Guardian Coordinator Stellar family: SEP-53 login proofs for classic accounts, the classic account checks, delegated authorization entries as a proposer's first signature and as approvals, and the bundle fields a client needs to submit them."

**Source requirements**: Accounts UI `GUARDIAN_STELLAR_REQUIREMENTS_SPEC.md` (private
repository, commit `9f0d4561`, 2026-10-20): NET-11, NET-12, SESS-5, SESS-6,
SESS-16, AUTH-1, AUTH-5, AUTH-6, AUTH-7, AUTH-8, AUTH-10, AUTHZ-3, AUTHZ-7,
AUTHZ-9, REG-5, REG-6, PROP-12, PROP-13, PROP-16, PROP-19, PROP-20, SIG-1,
SIG-2, SIG-5, SIG-6, SIG-7, SIG-8, SIG-10, SIG-11, CHAIN-4, CHAIN-7, CHAIN-9,
CHAIN-10, CHAIN-11, EXEC-3, EXEC-4, LIM-4, ENC-4, Table 6-2, §7.4, §7.10,
§9.1, SC-1, and acceptance scenarios AS-4, AS-8, AS-9, AS-14 and AS-15.3.
Where this specification and that one differ, that one wins unless RFC 0003
records an amendment.

## Context

The Stellar family accepts Ed25519 and passkey signers. Classic Stellar
accounts (`G…` addresses held in a wallet such as Freighter or a Ledger) can be
`Delegated` signers of a smart account: the account authenticates them by
requiring a separate authorization entry from the `G…` address, rooted at the
account's `__check_auth` with the proposal's auth digest. Today the coordinator
refuses these signers, so a wallet holder cannot sign in, register, propose or
co-sign. The spec's vectors for this work (58 cases) are listed as not run.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - A wallet holder signs in and registers (Priority: P1)

A person whose classic account is a `Delegated` signer of a smart account signs
the sign-in message with their wallet (SEP-53), gets a session, and registers
the smart account.

**Why this priority**: Every other wallet action needs a session and a
registered account.

**Independent Test**: With a funded local classic account `G` that is a
delegated signer, request a challenge, sign it SEP-53 style, verify, register
the account, and list its proposals.

**Acceptance Scenarios**:

1. **Given** a funded classic account `G` with only its master key and
   thresholds `[1, 0, 0, 0]`, **When** it signs the message with SEP-53 and
   verifies, **Then** verify returns 200 with `signer_kind` `delegated` (AS-4.1).
2. **Given** `G` with master weight 1 and medium threshold 2, **When** it signs
   in, **Then** verify fails with `stellar_signer_unsupported`
   (`classic_account_multikey`, `meta.signer_id` the `delegated:G…` id) and no
   session is created or changed (AS-4.2).
3. **Given** a `G` address with no account on the network, **When** it signs in
   with a valid proof, **Then** verify fails with `stellar_signer_unsupported`
   (`classic_account_not_found`).
4. **Given** a full session (at the signer limit) and a `G` with no account,
   **When** `G` joins it with a valid proof, **Then** verify fails with
   `stellar_signer_unsupported` (`classic_account_not_found`), not with the
   signer-limit error: the classic account is read before the session limit is
   checked (SESS-6 steps 5 and 6, vector
   `signin/session-join-at-limit-account-missing`).
5. **Given** a proof that is a raw signature over the message, over an
   unprefixed hash, over the prefix without its line feed, from another key, or
   of another length, **When** it is verified, **Then** it fails with
   `authentication_failed`, or `invalid_input` for a value that is not 64
   bytes, before any chain read (AUTH-5, AUTH-8).
6. **Given** a `delegated:` id naming a contract (`C…`), a muxed account or
   another non-account address, **When** a challenge is requested or a proof
   is verified, **Then** it fails with `stellar_signer_unsupported`
   (`delegated_address_unsupported`) before any chain read (SESS-5, SESS-6
   step 1, AS-14.1).
7. **Given** a proof kind that does not match the id (`ed25519` or `webauthn`
   for a `delegated:` id, `delegated` for an `external:` id), **When** it is
   verified, **Then** it fails with `invalid_input` (AUTH-6).
8. **Given** a signed-in `G` that is a signer of a rule of a smart account,
   **When** it registers that account, **Then** registration returns 200 with
   `signer_rule_ids`, and registration reads no classic account (REG-5, REG-6).

---

### User Story 2 - A wallet co-signs a proposal (Priority: P1)

A delegated signer approves a proposal by submitting a delegated authorization
entry for the proposal's digest. The coordinator checks it fully, stores it,
and returns it in the bundle next to the account's entry.

**Why this priority**: The co-signer case of AS-8, the main reason wallets need
the coordinator.

**Independent Test**: On the local network, an Ed25519 signer proposes on an
account whose rule has no policies and lists the Ed25519 signer and
`Delegated(G)`; `G` approves; the client submits the account's entry together
with the delegated entry and the transaction executes.

**Acceptance Scenarios**:

1. **Given** the proposal, **When** `G` approves with a delegated entry rooted at
   `__check_auth(Bytes(auth digest))` with `E_d = E`, **Then** the proposal's
   `signatures[].value` for `G` is that entry, and the bundle holds both
   signatures, `G`'s with an empty `auth_payload_value` and the entry as its
   `delegated_auth_entry_xdr` (AS-8.2, PROP-20, EXEC-3).
2. **Given** both signatures, **When** the client submits the account's entry,
   with `Delegated(G)` mapped to empty bytes, together with the delegated entry,
   **Then** the transaction succeeds and the proposal is removed (AS-8.3); a
   submission without the delegated entry fails on chain.
3. **Given** the proposal, **When** `G` approves with `E_d = E − 1`, with a
   sub-invocation, with another proposal's digest, or with a nonce `G` has
   already used, **Then** approve fails with `invalid_stellar_proposal`
   (`delegated_expiration_out_of_range`), `invalid_stellar_proposal`
   (`delegated_entry_invalid`) twice, and `stellar_nonce_consumed` with
   `meta.address` the `G…` address and `meta.nonce` the delegated entry's nonce
   (AS-8.4, SIG-7 step 3).
4. **Given** a delegated entry signed over the preimage with another network's
   id, **When** it is submitted as an approval, **Then** approve fails with
   `invalid_proposal_signature` (AS-15.3).
5. **Given** a delegated entry with source-account or with-delegates
   credentials, **When** it is submitted, **Then** it fails with
   `stellar_credentials_unsupported` and the matching `meta.credentials_type`
   (SIG-5 step 1).
6. **Given** `G`'s account became multi-key, or was removed, after `G` signed
   in, **When** it approves, **Then** approve fails with
   `stellar_signer_unsupported` (`classic_account_multikey` or
   `classic_account_not_found`) (SIG-7).
7. **Given** `G` already signed the proposal, **When** it approves again, even
   with an invalid entry, **Then** approve fails with `proposal_already_signed`
   before the entry is parsed or the chain is read (SIG-11, SIG-8).
8. **Given** any refused approval above, **When** the proposal is read, **Then**
   its signature list is unchanged.

---

### User Story 3 - A wallet proposes (Priority: P2)

A delegated signer creates a proposal with its delegated entry as the first
signature.

**Why this priority**: Needed for wallet-only accounts (AS-9).

**Independent Test**: `G`, the only signer of a rule with a threshold of 1,
creates a proposal; the bundle holds its entry; the client submits and the
transaction executes.

**Acceptance Scenarios**:

1. **Given** `G` is the only signer of a rule with a threshold of 1, **When** `G`
   creates a proposal with its delegated entry, **Then** create returns 200 and
   the bundle holds that signature with its `delegated_auth_entry_xdr`
   (AS-9.1); the client submits the account's entry with the delegated entry
   and the transaction succeeds.
2. **Given** an invalid entry, **When** `G` creates, **Then** create fails with
   the same codes as an approval and stores no proposal.
3. **Given** an active proposal with the same id exists, **When** `G` creates
   again with an invalid entry, **Then** create fails with that entry's error and
   does not return the existing proposal: the signature checks run before the
   existing-proposal return (PROP-19 steps 10 and 12).

---

### User Story 4 - An unsupported delegated signer stays visible (Priority: P2)

A rule may list a `Delegated` signer that the coordinator cannot serve, such as
another smart account. Proposals on that rule still work for the supported
signers and show the other signer as `unsupported`.

**Why this priority**: AS-14 is required. It needs only a fixture, because the
classification already exists, so it is independent of User Stories 1 to 3.

**Independent Test**: A rule with an Ed25519 signer and `Delegated(C2)`, where
`C2` is another smart account; the Ed25519 signer creates a proposal.

**Acceptance Scenarios**:

1. **Given** that rule, **When** the Ed25519 signer creates, **Then** create
   returns 200 and the snapshot lists `delegated:<C2>` as `unsupported` (AS-14.2,
   PROP-13).

### Edge Cases

- A delegated entry with V1 credentials is verified over the V1 preimage, and
  one with V2 credentials over the V2 preimage; a V2 entry signed over the V1
  preimage, or the reverse, fails with `invalid_proposal_signature`.
- A negative nonce is valid; `E_d = L + M` and `E_d = E` are valid.
- A signature vector with two elements, an empty or absent vector, an absent or
  bare map, map keys out of order, a 63-byte signature, a public key that is not
  the signer's, trailing bytes, an undecodable entry, or an entry over the
  limit: `delegated_entry_invalid`.
- Credentials address a contract or another account: `delegated_entry_invalid`.
- Root invocation on another contract, another function, two arguments, or a
  short argument: `delegated_entry_invalid`.
- Domain separation (AUTH-10): a signature over a delegated entry's preimage
  hash sent as a SEP-53 proof fails with `authentication_failed`; a SEP-53
  signature placed in a delegated entry fails with `invalid_proposal_signature`.
- A classic account with master weight zero, or below the medium threshold, is
  `classic_account_multikey`; the low and high thresholds are ignored.
- Out of scope: the same Ed25519 key used both as an `External` signer and as a
  `G…` master key. AUTH-10 holds for each kind's own proof and signature
  formats; cross-kind reuse of one key is a wallet policy question.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: The coordinator MUST accept a `delegated:G…` signer id at
  challenge and verify, and MUST refuse `delegated:` with any other address type
  with `stellar_signer_unsupported` (`delegated_address_unsupported`) at both,
  before any chain read (SESS-5, SESS-6 step 1, NET-11).
- **FR-002**: The coordinator MUST accept a sign-in proof of kind `delegated` for
  a `delegated:G…` id: a 64-byte Ed25519 signature with the account's key,
  verified strictly over `SHA-256("Stellar Signed Message:\n" ‖ message)`. A
  mismatched proof kind fails with `invalid_input` (AUTH-5, AUTH-6).
- **FR-003**: For sign-in, the coordinator MUST verify the proof before any chain
  read, then read the classic account and require that it exists and that its
  master key alone can approve (master weight > 0 and at least the medium
  threshold), with the reasons of User Story 1 and `meta.signer_id`, and with
  `rpc_unavailable` or `rpc_validation_failed` on a failed read. This read MUST
  happen after the proof check (SESS-6 step 4) and before the session lookup,
  the signer-limit check and the challenge consumption (SESS-6 steps 6 and 7),
  outside the login storage transaction (AUTH-7, AUTH-8, CHAIN-7, CHAIN-10).
- **FR-004**: For a delegated signature, the coordinator MUST check, in this
  order:
  1. the kind equals the snapshot kind (`signature_kind_mismatch`);
  2. the decoded entry is at most the configured limit, default 2,048 bytes
     (LIM-4), and decodes strictly (ENC-4) (`delegated_entry_invalid`);
  3. SIG-5 step 1 (`stellar_credentials_unsupported`, `meta.credentials_type`);
  4. SIG-5 steps 2 to 5 (`delegated_entry_invalid`);
  5. the SIG-6 signature over the preimage of the entry's credentials type, with
     the network's configured network id (`invalid_proposal_signature`);
  6. the SIG-7 chain checks, with `L` the `latestLedger` of the call that
     returned the classic account entry: the account exists and its master key
     alone can approve (`stellar_signer_unsupported`, `meta.signer_id`), the
     delegated nonce is unused (`stellar_nonce_consumed`, `meta.address` the
     `G…` address, `meta.nonce` the delegated nonce), and `E ≤ E_d ≤ L + M`
     (`delegated_expiration_out_of_range`).
- **FR-005**: Create MUST run FR-004 as PROP-19 step 10: after the membership and
  kind checks of PROP-12, against the stated auth digest and `E`, and before the
  pause and release gate (AUTHZ-7) and the existing-proposal return (PROP-16).
  Approve MUST run it after membership (AUTHZ-3) and the already-signed check
  (SIG-8), against the stored digest and `E`, and before the pause and release
  gate and the atomic append (SIG-11).
- **FR-006**: The classic account and the delegated nonce MUST be read in one
  call whose `latestLedger` is `L`, after the signature check (FR-004 step 6), at
  create and approve. At create, Table 6-2 and CHAIN-11 (SHOULD) would batch them
  into the verifier-instance call; the coordinator makes a separate call instead,
  to keep the error order of FR-004 and FR-005 exact, and records this as a
  deviation (research R4).
- **FR-007**: A refused sign-in MUST leave the challenge unconsumed and the
  session unchanged; a refused create MUST store no proposal; a refused approve
  MUST leave the signature list unchanged.
- **FR-008**: The coordinator MUST store an accepted delegated entry
  byte-for-byte. The proposal's `signatures[].value` for a delegated signer is
  that entry (base64, PROP-20). In the bundle, a delegated signature has an empty
  `auth_payload_value` and the entry as `delegated_auth_entry_xdr`; other kinds
  carry no `delegated_auth_entry_xdr` (EXEC-3).
- **FR-009**: Registration with a delegated acting signer MUST read only the
  account instance and the rules, never a classic account, and MUST require the
  snapshot kind `delegated` to equal the session kind (REG-5, REG-6). Session
  joins, membership, cancel and the signer limit MUST treat delegated signers
  like the other kinds (SESS-16, AUTHZ-3).
- **FR-010**: The coordinator MUST NOT log delegated entries, proofs or
  signatures.
- **FR-011**: Every delegated vector case MUST run and leave the not-run list:
  `signin/delegated-`, `signatures/delegated-`, `classic_accounts/`, the two
  delegated session-join cases and `live/nonce-consumed-classic-account`. The
  session-join cases MUST run their offline checks and their joins against
  Postgres.
- **FR-012**: The generated API documents and `docs/contract-changes.md` MUST
  describe the delegated proof and signature inputs, the new bundle field, the
  limit setting and their error reasons.

### Key Entities

- **Delegated signer**: a `Signer::Delegated` whose address is a classic `G…`
  account; identified by `delegated:G…`.
- **Delegated entry**: a `SorobanAuthorizationEntry` from the `G…` address, V1
  or V2 credentials, one `{public_key, signature}` element, rooted at the smart
  account's `__check_auth(auth digest)` with no sub-invocations.
- **Classic account thresholds**: master weight and medium threshold read from
  the account entry.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: On the local network, a wallet signer signs in, registers, lists,
  approves and gets the bundle, and no request carries a field another signer's
  request does not, other than `delegated` as the proof or signature kind.
- **SC-002**: On the local network, a proposal co-signed by an Ed25519 signer and
  a delegated signer (AS-8) and a proposal by a lone delegated signer (AS-9) each
  execute on the first submission of the account's entry plus the delegated
  entry; a submission without the delegated entry fails on chain.
- **SC-003**: The 58 delegated-related vector cases run and pass, and the
  not-run list holds no delegated entry. What remains is client work, generator
  evidence, and the NET-14 archival-settings read that the coordinator does not
  make.
- **SC-004**: Postgres-backed tests show that nothing is written for each refusal
  class: a refused proof; a chain refusal at sign-in (`classic_account_*`); an
  RPC failure at sign-in; the session limit; an entry structure failure; a
  signature failure; a delegated nonce or expiration failure; the pause gate.
- **SC-005**: The genuine AS-14 case runs on the local network with a
  `Delegated(C2)` signer. Feature 001's allowlist tests stay: they cover the
  other NET-12 branch, an `External` signer whose verifier is on no allowlist.
- **SC-006**: Before a release candidate, every scenario of User Stories 1 to 4
  that maps to AS-4, AS-8, AS-9, AS-14 or AS-15.3 passes on Stellar testnet, as
  SC-1 and §9.1 require; the manual testnet workflow runs them.

## Assumptions

- The local network fixture adds: a funded classic account `G` (single master
  key) as a `Delegated` signer next to the Ed25519 signer in a rule without
  policies (AS-8); a second account whose only signer is `G` with a threshold of
  1 (AS-9); a smart account with an Ed25519 signer and `Delegated(C2)` (AS-14);
  and a second classic account made multi-key with set-options (AS-4.2).
- The test client builds delegated entries itself, signs them with the classic
  account's key over the preimage of the chosen credentials type, and submits
  them next to the account's entry; the coordinator never does (constitution I,
  EXEC-4).
- The Stellar TypeScript client, including wallet integration, is a separate
  feature.
- No new error codes are needed: every code, reason and `credentials_type`
  value is already in the spec's registry and in the coordinator's Stellar code
  list.
