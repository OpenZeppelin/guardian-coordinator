# Feature Specification: Stellar TypeScript client

**Feature Branch**: `003-stellar-ts-client`
**Created**: 2026-11-09
**Status**: Draft (clarifications resolved 2026-11-09)
**Input**: User description: "Stellar TypeScript client for the Guardian Coordinator: sign in with Ed25519, passkeys and wallets, register, create, list, get, approve and cancel proposals, fetch the executable bundle, with the client-side checks of the Accounts UI Stellar spec, cross-tab session ordering and recovery, a shared client core extracted from the EVM client, and the client-side test vectors."

**Source requirements**: Accounts UI `GUARDIAN_STELLAR_REQUIREMENTS_SPEC.md` (private
repository, commit `9f0d4561`): CLIENT-1 to CLIENT-14, AUTH-2 to AUTH-5,
NET-10, NET-11, NET-13, STATUS-4, SESS-5, SESS-6, SESS-11, §7.9, §7.13, §7.14,
Table 4-3, and RFC 0003 §4.3 (session recovery and cross-tab ordering). The
app duties (APP-1 to APP-20) stay with Accounts UI unless a clarification below
moves one into this package.

## Clarifications

### Session 2026-11-09

- Q: When verify returns `session_changed`, does the package recover by itself?
  → A: No. It follows CLIENT-10: `login` throws `GuardianStellarHttpError` with
  code `session_changed`, and the app recovers with `logout(network)` (which
  always clears the cookie, RFC 0003 §4.3) followed by `login`. No new API. The
  coordinator's EVM client recovers automatically; aligning it is recorded as a
  follow-up, outside this feature.
- Q: Does the package include the submission helpers (auth digest, AuthPayload
  in host order, delegated entry building)? → A: No. The package is exactly
  CLIENT-2. Those stay with the app, and their 33 vector
  cases stay on the coordinator's not-run list as app work.
- Q: Does the package ship real browser signers? → A: No, only the
  `StellarSessionSigner` interface. But the package is tested in a real browser:
  cross-tab session ordering, and a passkey login and approval through a virtual
  authenticator, using the package's own helpers.

## Context

The coordinator's Stellar family serves all three signer kinds. Accounts UI
needs a TypeScript package to call it: CLIENT-2 fixes its API
(`GuardianStellarClient` and helpers), and CLIENT-1 fixes its shape (ESM, no
Stellar SDK objects in the API, browsers and Node 20+). The coordinator already
ships an EVM client (`packages/evm-client`) whose cookie jar, error types and
request handling the Stellar client should share rather than copy. The
client-side vector cases (44) are listed as not run, and RFC 0003 requires
browser tests of cross-tab session ordering before multi-signer sessions ship.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - The app signs a user in (Priority: P1)

The app calls `login` with an Ed25519, passkey or wallet signer. The package
fetches the challenge, checks it, builds the exact message, asks the signer to
sign only that message, verifies with the coordinator, and returns the session.

**Why this priority**: Nothing else works without a session, and the checks
before signing (CLIENT-6) are the security-critical part of the package.

**Independent Test**: Against a coordinator on the local network, log in with
each signer kind and get a session listing that signer.

**Acceptance Scenarios**:

1. **Given** a signer of any kind, **When** the app calls `login`, **Then** the
   session names the signer with its kind, and the signer was asked to sign only
   the message built from the challenge.
2. **Given** a challenge whose deployment id is malformed (NET-13) or differs
   from the expected one, whose network or signer differs from the request,
   whose nonce is not 64 lowercase hex, whose times are invalid, whose network id
   is not SHA-256 of its passphrase, or whose passphrase differs from the
   expected one, **When** `login` runs, **Then** it throws `challenge_mismatch`
   and never calls the signer (CLIENT-6; 10 of the `signin/client-` vectors).
   **Given** the valid challenge (`signin/client-valid`), **Then** the signer is
   called once with the message whose SHA-256 the vector records.
3. **Given** a second signer of the same network, **When** the app logs it in,
   **Then** the session holds both signers.
4. **Given** the coordinator answers verify with `session_changed`, **When**
   `login` runs, **Then** it throws `GuardianStellarHttpError` with code
   `session_changed`, without retrying or signing again (CLIENT-10); **when** the
   app then calls `logout(network)` and `login`, **then** it gets a session.
   That session holds only the signer just logged in; the app logs in any other
   signer again. A bounded retry of verify before this reset (the RFC's first
   remedy) is the app's choice, not the package's.
5. **Given** a verify response that names a different signer or kind, or whose
   `signers` leaves out the signer, **When** `login` reads it, **Then** it throws
   `invalid_response` (CLIENT-6).
6. **Given** the client was constructed with `expectedDeploymentId: null`,
   **When** `login` runs, **Then** it skips only the equality check and still
   requires the challenge's `deploymentId` to match the NET-13 form; **given**
   the option is left out, **then** the constructor throws `invalid_argument`
   (the option is required, null turns the check off explicitly).

---

### User Story 2 - The app coordinates a proposal (Priority: P1)

The app registers an account, creates a proposal, lists and gets proposals,
approves with any signer kind, cancels, and fetches the executable bundle.

**Why this priority**: These are the operations Accounts UI exists to call.

**Independent Test**: On the local network, an Ed25519 signer creates, a
passkey and a wallet approve, and the bundle carries all three signatures in
the shape the app submits.

**Acceptance Scenarios**:

1. **Given** a session, **When** the app calls `status`, `challenge`,
   `accountId`, `logout`, `configure`, `createProposal`,
   `listProposals`, `getProposal`, `approveProposal`, `getExecutableProposal`
   and `cancelProposal`, **Then** each returns the validated, camelCase result
   of CLIENT-3, with `authPayloadValue` as bytes and XDR as base64 strings.
2. **Given** an invalid argument (malformed account id or signer id, wrong hex
   or base64, out-of-range integer, wrong signature length), **When** the app
   calls the operation, **Then** it throws `invalid_argument` and sends nothing
   (CLIENT-4).
3. **Given** a response missing a field or with a wrong type, **When** the
   package reads it, **Then** it throws `invalid_response` (CLIENT-5).
4. **Given** a non-2xx response, **When** the package reads it, **Then** it
   throws `GuardianStellarHttpError` with `code` normalized, `rawCode` verbatim,
   `message`, `meta` and `body` (CLIENT-8).

---

### User Story 3 - Browser tabs share sessions safely (Priority: P1)

Several tabs of the app share one cookie per network. Their verify and logout
requests run one at a time per family and network (RFC 0003 §4.3), so a late
response from one tab never replaces or clears the cookie another tab just set.
The lock covers only the verify or logout request, never the challenge fetch
or the signer prompt, so a passkey or wallet prompt waiting on the user does
not block other tabs.

**Why this priority**: RFC 0003 §4.3 requires this before multi-signer sessions
ship; it is the client half of the session-race design.

**Independent Test**: In a real browser, two tabs log in different signers of
one network at the same time, and both signers end up in one session; a logout
in one tab while another logs in leaves a consistent cookie.

**Acceptance Scenarios**:

1. **Given** two tabs, **When** they log in two signers concurrently, **Then**
   the requests run one after the other and the final session holds both.
2. **Given** a tab logs out while another logs in, **When** both finish,
   **Then** either the logged-in signer's authenticated calls succeed in both
   tabs, or every authenticated call returns 401 in both tabs; never a mix
   (the cookie is HttpOnly, so this is checked through calls, not by reading it).
3. **Given** a runtime without cross-tab locks (Node, or a browser without the
   Web Locks API), **When** the package runs, **Then** it serializes verify and
   logout within the process; ordering then holds only within one tab, and the
   README says so.

---

### User Story 4 - Byte-exact helpers (Priority: P1)

The package exports the helpers of CLIENT-2 (`stellarAccountId`,
`stellarSignerId`, `computeStellarProposalId`, `buildStellarSessionMessage`,
`sep53MessageHash`, `webauthnSessionChallenge`, `encodeWebAuthnSigData`,
`compactP256Signature`), each producing exactly the bytes of the spec.

**Why this priority**: The coordinator checks these bytes; a one-byte drift
breaks every login or approval of that kind.

**Independent Test**: Every helper runs against the shared vector file where
the file has inputs for it, and against fixed cases otherwise.

**Acceptance Scenarios**:

1. **Given** the vector file, **When** the package tests run, **Then** every
   helper matches every vector case it covers, and `GUARDIAN_STELLAR_ERROR_CODES`
   equals the coordinator's Stellar error registry (the codes the coordinator
   can return for the Stellar family, including `session_changed`), checked
   against the coordinator's Stellar OpenAPI document (CLIENT-13).
2. **Given** a DER signature with a high S, **When** `compactP256Signature`
   converts it, **Then** it returns `r ‖ (n − s)`. The vector file has no DER
   inputs, so this helper is tested with fixed DER cases (low S, high S,
   short r or s, malformed DER) and with the DER signatures a real browser
   produces in User Story 5.
3. Helpers with vector inputs are checked case by case; the plan lists, for
   each CLIENT-2 helper, its vector fields or its fixed cases.

---

### User Story 5 - A passkey in a real browser (Priority: P2)

A page in a real browser logs in and approves with a passkey, using the browser
WebAuthn API and the package's helpers, against the coordinator.

**Why this priority**: Every passkey test so far uses a software key and
hand-built authenticator data; this checks the real browser path (client data
JSON as the browser writes it, DER signatures) end to end.

**Independent Test**: A browser test with a virtual authenticator registers a
credential, logs in with it, and approves a proposal.

**Acceptance Scenarios**:

1. **Given** a virtual authenticator whose credential is a passkey signer of the
   local passkey account, **When** the page logs in with a signer built from
   `webauthnSessionChallenge`, `navigator.credentials.get`, `compactP256Signature`
   and `encodeWebAuthnSigData`, **Then** the coordinator returns a session with
   kind `webauthn`.
2. **When** the page approves a proposal with an assertion over the auth digest,
   **Then** the coordinator stores it.

### Edge Cases

- A cookie cleared by a response (`Max-Age=0`) is dropped from the Node cookie
  jar (CLIENT-9).
- A request past `timeoutMs` throws `timeout`; the package does not retry
  (CLIENT-10).
- The status response's members of `domains` other than `stellar` are ignored
  (CLIENT-5).
- `GUARDIAN_ACCOUNT_PAUSED` normalizes to `account_paused`; an unknown code gives
  `code` null and keeps `rawCode` (CLIENT-8).
- The package never sends RPC URLs, passphrases, signer lists or proposer
  fields (CLIENT-12).
- If verify answered `session_changed` because of a lookup race while the
  cookie was in fact current, `logout(network)` without a signer id revokes the
  whole session for all its signers; the README states this so the app can log
  the other signers in again.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: The package MUST meet CLIENT-1: a separately published ESM
  TypeScript package with type declarations, running in browsers and Node 20+,
  depending on neither `viem` nor the EVM client package, with a public API of
  strings, numbers, booleans, plain objects and `Uint8Array` only, and (as
  CLIENT-1 recommends) no runtime dependency on `@stellar/stellar-sdk` or
  `@stellar/stellar-base`.
- **FR-002**: The package MUST export the API and types of CLIENT-2 and CLIENT-3,
  with the names given there.
- **FR-003**: The package MUST validate requests (CLIENT-4) and responses
  (CLIENT-5) and MUST throw the errors of CLIENT-8.
- **FR-004**: `login` MUST follow CLIENT-6 step by step, never calling the signer
  when a challenge check fails and never passing it any bytes but the message it
  built.
- **FR-005**: The helpers MUST produce exactly the bytes of CLIENT-7 and
  CLIENT-11.
- **FR-006**: The package MUST send `credentials: 'include'` and keep a cookie
  jar per cookie name where no browser cookie store exists (CLIENT-9), and MUST
  time out without retrying (CLIENT-10).
- **FR-007**: The package MUST NOT send RPC URLs, passphrases, signer lists or
  proposer fields (CLIENT-12).
- **FR-008**: The package MUST serialize its verify and logout requests per
  family and network, under one lock name per family and network, across tabs
  where the runtime provides cross-tab locks (Web Locks), and within the process
  otherwise (RFC 0003 §4.3). The lock MUST NOT cover the challenge fetch or the
  signer call.
- **FR-009**: The package's tests MUST check each helper against the vector
  file where it has inputs and against fixed cases otherwise, and the error code
  list against the coordinator's Stellar registry (CLIENT-13); the 11
  `signin/client-` cases MUST leave the coordinator's not-run list.
- **FR-010**: The cookie jar, timeout handling, request code and base error
  behavior MUST be shared with the EVM client through one common module, not
  copied. Each package MUST export its own named error classes (the Stellar
  package `GuardianStellarHttpError` and `GuardianStellarClientError`, the EVM
  package keeps `CoordinatorHttpError` and `CoordinatorClientError`), so an
  error from one package is not `instanceof` the other's classes. The shared
  request code MUST NOT retry; the EVM client's own session_changed recovery
  stays in the EVM package. The EVM client MUST keep its behavior and pass its
  tests.
- **FR-011**: The README MUST show only exported calls and fields (CLIENT-14),
  including the recovery sequence for `session_changed` (`logout` then `login`).
- **FR-012**: The package MUST NOT include auth digest computation, AuthPayload
  assembly or delegated entry building, and MUST NOT ship signer
  implementations; signers come from the app through `StellarSessionSigner`.
- **FR-013**: The package MUST be tested in a real browser for cross-tab
  ordering (User Story 3) and a virtual-authenticator passkey (User Story 5).

### Key Entities

- **StellarSessionSigner**: the app's signer: network, signer id, kind, and a
  function that signs the exact session message.
- **StellarSignatureInput**: an approval as Ed25519 bytes, a WebAuthn
  `WebAuthnSigData`, or a delegated entry in base64.
- **Responses**: status, challenge, session, registration, proposal, bundle, as
  CLIENT-3 types.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: Against a coordinator on the local network, the package signs in
  with each of the three signer kinds and runs the full proposal flow, with an
  Ed25519 proposer and passkey and wallet approvers.
- **SC-002**: Every one of the 11 `signin/client-` cases runs in the package
  tests and passes (10 refusals without a signer call, 1 valid with the
  recorded message hash), and every CLIENT-2 helper is checked against its vector
  fields or, where the file has none, its fixed cases.
- **SC-003**: In a real browser, two tabs logging in concurrently end with one
  session holding both signers in at least 20 of 20 runs.
- **SC-004**: The EVM client's 12 tests (10 unit, 2 integration with a
  coordinator URL set) still pass after the shared module is extracted.
- **SC-005**: No request the package sends contains a field CLIENT-12 forbids,
  checked by intercepting every request in the tests.
- **SC-006**: A passkey created by a browser's virtual authenticator logs in and
  approves through the package against the local coordinator.
- **SC-007**: The coordinator's not-run list still names the 33 submission-helper
  cases (`auth_digests/`, `auth_payloads/`, `live/real-entry-`), each with a
  reason that names it as app work, and no longer names `signin/client-`; the
  not-run total drops from 49 to 38.

## Assumptions

- The package lives at `packages/stellar-client` as
  `@openzeppelin/guardian-coordinator-stellar-client` (private until the
  coordinator is published), next to `packages/evm-client`; class and helper
  names follow CLIENT-2 exactly so Accounts UI code can switch from Guardian's
  naming without changes.
- The shared module is a third private package or a shared source directory
  bundled into each client; both clients keep zero runtime dependencies on each
  other (CLIENT-1). The plan decides which.
- Browser tests run in Chromium, whose DevTools protocol provides the virtual
  authenticator; other browsers are not covered by this feature.
- App duties of APP-1 to APP-20 stay in Accounts UI, apart from what the
  clarifications move here.
