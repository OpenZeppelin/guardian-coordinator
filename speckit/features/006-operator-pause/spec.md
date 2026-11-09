# Feature Specification: Operator login and account pause

**Feature Branch**: `006-operator-pause`
**Created**: 2026-11-09
**Status**: Draft
**Input**: User description: "Operator login with Ed25519 keys, permissions, account listing and per-account pause and unpause."

**Source requirements**: RFC 0003 §7 (operator surface: dashboard login flow
with Ed25519 keys, permission vocabulary, pause only, key ceremony), §5 (pause
locking: pause is ordered against create, approve and cancel), Q2 (pause only);
Accounts UI `GUARDIAN_STELLAR_REQUIREMENTS_SPEC.md` (commit `9f0d4561`) AUTHZ-7,
REG-7, STATUS-3 and the `GUARDIAN_ACCOUNT_PAUSED` error row; Guardian's account
pausing design (issue #181) and dashboard login (`docs/dashboard.md`).

## Context

The coordinator already stores pause fields on each account (`paused_at`,
`paused_reason`, no record of who paused) and refuses create, approve and cancel
on a paused account with `409 GUARDIAN_ACCOUNT_PAUSED` (AUTHZ-7), under the
account-row lock. Nothing writes those fields: there is
no operator login and no pause endpoint. During an incident (a compromised
signer, a misbehaving client) an operator has no way to stop new proposals and
approvals for an account short of editing the database.

Guardian has an operator login (challenge, signed verify, session cookie,
allowlist with permissions) built on Miden Falcon keys. RFC 0003 §7 decided the
coordinator reuses that flow with Ed25519 operator keys, keeps the permission
names that apply (`dashboard:read`, `accounts:pause`), and supports pause only:
there is no release, because a coordinated smart account has no on-chain pointer
to the coordinator.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - An operator logs in with an Ed25519 key (Priority: P1)

An operator whose public key is in the coordinator's allowlist requests a
challenge, signs it with the key, and gets an operator session. A key not in the
allowlist gets nothing.

**Why this priority**: Every operator action needs an authenticated operator.

**Independent Test**: With a test allowlist, log in with an allowed key and read
`/operator/session`; try a key not on the list and a wrong signature, both
refused.

**Acceptance Scenarios**:

1. **Given** a key in the allowlist, **When** the operator requests a challenge
   for it, signs the challenge message, and sends the signature, **Then** the
   coordinator sets an operator session cookie and `/operator/session` returns
   the key and its permissions.
2. **Given** a key not in the allowlist, **When** it requests a challenge,
   **Then** the response is the same as for an allowed key (no allowlist
   disclosure), and verify fails with `authentication_failed`.
3. **Given** a wrong signature, an expired challenge or a reused challenge,
   **Then** verify fails with `authentication_failed` and no session is created.
4. **Given** an operator session, **When** the key is removed from the
   allowlist, **Then** the next authenticated operator call fails with 401 and
   revokes that session, so re-adding the key later does not revive it.
5. **Given** logout, **Then** the session is revoked and the cookie cleared.
6. **Given** a signer session of a family, **Then** it grants no operator access,
   and an operator session grants no signer access.

---

### User Story 2 - An operator pauses and unpauses an account (Priority: P1)

An operator with `accounts:pause` pauses an account with a reason. From then on,
create, approve and cancel on that account fail with `GUARDIAN_ACCOUNT_PAUSED`;
reads still work. Unpausing restores normal behavior.

**Why this priority**: This is the incident tool the feature exists for.

**Independent Test**: On the local Stellar network, pause a registered account;
create and approve fail with 409 and the reason; list and get still work; unpause;
create succeeds.

**Acceptance Scenarios**:

1. **Given** `accounts:pause`, **When** the operator pauses an account with a
   reason (1 to 512 characters), **Then** the account records `paused_at`, the
   reason and the operator key, and later create, approve and cancel fail with
   `409 GUARDIAN_ACCOUNT_PAUSED` carrying `paused_at` and `paused_reason`.
2. **Given** a paused account, **When** it is paused again, **Then** the call
   succeeds and keeps the original `paused_at` and reason (first writer wins).
3. **Given** a paused account, **When** the operator unpauses it (optional
   reason), **Then** mutations work again; unpausing an active account succeeds
   and changes nothing.
4. **Given** a pause committed while a create is in flight, **Then** the create
   either completes before the pause or fails with the pause error, never both
   (RFC 0003 §5 locking).
5. **Given** a paused account, **When** a signer registers it again, **Then** the
   pause stays (REG-7).
6. **Given** an operator without `accounts:pause`, **When** it calls pause or
   unpause, **Then** it gets `403`; a missing pause reason gets `400
   invalid_input`; an unknown account gets `404 account_not_found`.
7. **Given** every pause and unpause, **Then** an audit record keeps the operator
   key, the action, the account, the reason and the time, including no-op
   unpauses and repeated pauses. The record commits in the same transaction as
   the pause change.
8. **Given** a pause reason, **Then** signers see it in the pause error
   (`paused_reason`), so it must not contain incident details; the API
   documentation says so.

---

### User Story 3 - An operator lists accounts and their state (Priority: P2)

An operator with `dashboard:read` lists registered accounts across families,
filters by family, network and paused state, and opens one account to see its
registration, pause state and number of stored proposals.

**Why this priority**: An operator must find the account to pause and confirm
the result; a full dashboard is out of scope.

**Independent Test**: Register accounts on both families, list them with
filters and pagination, and read one.

**Acceptance Scenarios**:

1. **Given** `dashboard:read`, **When** the operator lists accounts, **Then** it
   gets them ordered by (`created_at`, `account_id`), with an opaque cursor for
   the next page (default 50, at most 500 per page), each with family, network,
   address, `created_at`, `updated_at`, `registered_by` and pause fields
   (including `paused_by`). A cursor used with filters other than those it was
   issued for is `400 invalid_input`.
2. **Given** filters for family, network or paused, **Then** only matching
   accounts are returned.
3. **Given** one account, **When** the operator reads it, **Then** it gets the
   same fields plus the number of stored proposals, without any chain read.
4. **Given** an operator without `dashboard:read`, **Then** it gets `403`.

### Edge Cases

- The allowlist is a JSON file named by `GUARDIAN_OPERATOR_ALLOWLIST_PATH`,
  listing public keys with their permissions. As in Guardian, it is reread on
  every challenge and every authenticated operator call, so a removal takes
  effect on the next call. A file that cannot be read or parsed at runtime,
  including one with an unknown permission name, refuses every operator call
  (fail closed) and logs an error; at startup it stops the server. Without the
  variable, the operator routes are not mounted.
- Challenges are issued for any well-formed key (no allowlist disclosure) and
  bounded per key (8), per client address (as signer challenges are) and in
  total, so random keys from one address cannot fill the store. Challenge
  requests are rate limited like other routes.
- The challenge message starts with its own tag, `Guardian Coordinator Operator
  Login v1`, and names the purpose, so no signer challenge can be used as an
  operator proof or the reverse.
- `/operator/*` gets no CORS headers, POST bodies must be JSON, and a request
  that carries an `Origin` header is refused unless that origin is listed in
  `GUARDIAN_OPERATOR_ORIGINS` (empty by default), so a browser page of another
  origin, including the Accounts UI, cannot drive operator calls.
- Pause, unpause and account detail take the family-qualified `account_id` in
  the path; an unknown id is `404 account_not_found`.
- The unpause reason is optional, at most 512 characters, and kept only in the
  audit record.
- `registered_by` shows the most recent registrant (REG-7 overwrites it).
- `stats:refresh` from RFC 0003 §7 is omitted on purpose: the coordinator has no
  cached statistics to refresh.
- Operator session lifetime is 8 hours at most, configurable shorter.
- The operator session cookie is separate from signer cookies and from
  Guardian's dashboard cookie: `__Host-guardian_coordinator_operator_session`,
  or `guardian_coordinator_operator_session` when `Secure` is disabled for local
  HTTP.
- Operator responses never include signatures, payloads, entries, session
  tokens or RPC URLs.
- `/status` exposes nothing about operators (STATUS-3).

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: The coordinator MUST provide operator challenge, verify, logout
  and session routes under `/operator/`, authenticating Ed25519 keys in an
  operator allowlist with a signed, single-use, 300-second challenge bound to
  the deployment id.
- **FR-002**: Every authenticated operator call MUST check the session and the
  key's current allowlist entry and permissions.
- **FR-003**: Pause and unpause MUST require `accounts:pause`; listing and
  reading accounts MUST require `dashboard:read`.
- **FR-004**: Pause MUST set `paused_at` and `paused_reason` only when the
  account is active (first writer wins), under the same account-row lock as
  create, approve and cancel; unpause MUST clear them.
- **FR-005**: The existing pause gate (AUTHZ-7) MUST remain the only place that
  refuses mutations of a paused account.
- **FR-006**: Every pause and unpause call MUST write an audit record (operator
  key, action, account, reason, time, whether it changed state) in the same
  transaction; logins, logouts and permission or allowlist denials MUST also be
  recorded. Audit records live in an `operator_actions` table.
- **FR-010**: Pausing MUST record the operator key in a new `paused_by` field,
  cleared on unpause.
- **FR-007**: Account listing MUST be cursor paginated with filters for family,
  network and paused state, and MUST read storage only.
- **FR-008**: The operator API MUST be described in a generated OpenAPI document
  (`docs/openapi/openapi-operator.json`) and in the README and RFC.
- **FR-009**: Operator data MUST NOT appear in `/status` or in any signer-facing
  response.

### Key Entities

- **Operator allowlist entry**: Ed25519 public key (hex), optional label,
  permissions (`dashboard:read`, `accounts:pause`).
- **Operator challenge**: nonce, key, issued and expiry times; single use.
- **Operator session**: token hash, key, expiry, revoked time.
- **Operator action**: audit record of pause or unpause.
- **Account** (existing): pause fields now set by operators.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: An allowed key logs in and an unlisted key, a wrong signature and a
  reused challenge are all refused, in automated tests.
- **SC-002**: Removing a key from the allowlist file ends its access on its next
  call, without a restart, and re-adding it does not revive the old session.
- **SC-006**: A signer's signed challenge is refused by operator verify and an
  operator's by signer verify, and a request with an unlisted `Origin` is
  refused, in automated tests.
- **SC-003**: A paused account refuses create, approve and cancel with the pause
  error and still serves reads, on both families, and works again after unpause.
- **SC-004**: Concurrent pause and create never produce a proposal created after
  the pause was committed, in a Postgres test.
- **SC-005**: Every pause and unpause leaves one audit record.

## Assumptions

- The challenge message is a fixed text format with the deployment id, key,
  nonce and times, signed as raw bytes with Ed25519 (no Falcon, no Miden).
- The allowlist comes from a file only; Guardian's AWS Secrets Manager source is
  part of the deployment work, not this feature.
- No operator TypeScript client or dashboard UI in this feature; adapting
  Guardian's operator client and smoke example (RFC 0003 §9) is a follow-up.
- Deregistration and release are out of scope (RFC 0003 §7).
- Pause does not revoke existing signatures or stop on-chain submission of a
  bundle a client already has (RFC 0003 Q2).
