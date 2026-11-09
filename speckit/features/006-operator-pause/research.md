# Research: Operator login and account pause

## R1. Operator module in core, separate from signer auth

**Decision**: `crates/core/src/operator/` with `allowlist.rs`, `store.rs`,
`handlers.rs`, `message.rs`. Its routes are mounted under `/operator/` only
when `GUARDIAN_OPERATOR_ALLOWLIST_PATH` is set. Operators are not a family, so
the module does not use the `Network` trait.

**Rationale**: Operators are family-neutral (constitution II); keeping them
apart from signer sessions avoids any shared code path that could confuse the
two (spec SC-006).

## R2. Wire shapes

| Route | Body or query | Response |
|---|---|---|
| `POST /operator/auth/challenge` | `{public_key}` (64 lowercase hex, Ed25519) | `{public_key, nonce, issued_at, expires_at, message}` |
| `POST /operator/auth/verify` | `{public_key, nonce, signature}` (signature 128 hex) | `{public_key, label, permissions, expires_at}` + cookie |
| `POST /operator/auth/logout` | `{}` | `{success: true}`, cookie cleared |
| `GET /operator/session` | none | `{public_key, label, permissions, expires_at}` |
| `GET /operator/accounts` | `family`, `network`, `paused`, `limit` (1 to 500, default 50), `cursor` | `{accounts: [...], next_cursor}` |
| `GET /operator/accounts/{account_id}` | none | account fields plus `stored_proposals` |
| `POST /operator/accounts/{account_id}/pause` | `{reason}` (1 to 512 chars) | the account, `changed` |
| `POST /operator/accounts/{account_id}/unpause` | `{reason?}` (at most 512) | the account, `changed` |

Errors use the common `{code, message, meta}` body: `invalid_input`,
`authentication_failed` (401), a new `operator_forbidden` (403, `meta.permission`),
`account_not_found`, `rate_limit_exceeded`.

The challenge is POST (not Guardian's GET with a query) so the public key never
lands in access logs and the route can share the body checks.

## R3. Challenge message

```text
Guardian Coordinator Operator Login v1
Purpose: operator session
Coordinator: <deployment id>
Key: <public key hex>
Nonce: <64 hex>
Issued At: <unix seconds>
Expires At: <unix seconds>
```

Signed as raw bytes with Ed25519 (`verify_strict`). The first line differs from
the Stellar `Guardian Stellar Session v1` tag and from the EVM typed data, so a
signer proof cannot verify as an operator proof (tests both ways). Lifetime 300
seconds, single use.

## R4. Allowlist

JSON file:

```json
{"operators": [{"public_key": "<hex>", "label": "alice", "permissions": ["dashboard:read", "accounts:pause"]}]}
```

`Allowlist::load(path)` parses strictly (`deny_unknown_fields`, known
permissions only, unique keys). It is read on every challenge and every
authenticated operator call (the file is small; reads are on the operator path
only). A read or parse failure refuses the call with `authentication_failed`
and logs an error once per minute; at startup it fails the server.

## R5. Storage

Migration `2026-11-10-000001_operator`:

- `operator_challenges (nonce BYTEA PK, public_key TEXT, client_key TEXT,
  issued_at, expires_at, consumed_at)` with an index on
  `(client_key, expires_at) WHERE consumed_at IS NULL`;
- `operator_sessions (session_id BIGINT IDENTITY PK, token_hash BYTEA UNIQUE,
  public_key TEXT, issued_at, expires_at, revoked_at)`;
- `operator_actions (action_id BIGINT IDENTITY PK, at TIMESTAMPTZ, public_key
  TEXT, action TEXT, account_id TEXT NULL, reason TEXT NULL, changed BOOLEAN,
  detail JSONB)`;
- `accounts.paused_by TEXT NULL`.

Challenge issue takes a transaction-level advisory lock (as signer challenges
do) and checks the per-key (8), per-address (64) and total (10,000) bounds. The
sweep of feature 005 also deletes expired operator challenges and expired or
revoked operator sessions.

## R6. Pause under the account-row lock

`ProposalStore::set_pause(account_id, pause: Option<(reason, operator)>,
audit)` runs in one transaction: `SELECT ... FOR UPDATE` on the account row
(the same lock `lock_active_account` takes for create, approve and cancel),
update only when the state changes (first writer wins), insert the
`operator_actions` row, commit. A create waiting on the lock sees the pause
after commit; a create holding it commits first.

## R7. Session check and revocation on removal

Each authenticated call loads the session by token hash (not revoked, not
expired), then the allowlist entry for its key. A missing entry revokes the
session (sets `revoked_at`) in the same call and returns 401, so re-adding the
key does not revive it. Permissions come from the current entry.

## R8. Browser protections

- `/operator/*` is mounted outside the CORS layer.
- Every operator request with an `Origin` header must match an entry of
  `GUARDIAN_OPERATOR_ORIGINS` (comma separated, exact match); otherwise 403
  `operator_forbidden` with `meta.reason = "origin"`.
- POST bodies go through `ApiJson`, which requires `application/json`.
- Cookie `__Host-guardian_coordinator_operator_session` (or the non-`__Host-`
  name without `Secure`), `HttpOnly`, `SameSite=Strict`, `Path=/`, lifetime
  `GUARDIAN_OPERATOR_SESSION_TTL_SECS` (default and maximum 28,800).

## R9. Listing

Ordered by `(created_at, account_id)`. The cursor is base64url of
`{"c": <created_at micros>, "a": <account_id>, "f": <sha256 of the filters, hex prefix>}`;
a cursor whose filter hash differs from the request's filters is 400
`invalid_input`. No signing is needed: the cursor only positions a read of data
the operator may already see.

## R10. Audit

`operator_actions` rows for login (success), logout, refused calls (allowlist
miss, permission, origin), pause and unpause. Refusals before a key is known
(bad signature) are logged, not stored, to keep unauthenticated writes bounded.

## R11. Testing

- Unit: message format, allowlist parsing (unknown permission, duplicate key,
  bare strings refused), cursor round trip and mismatch.
- Postgres: challenge bounds, single use, pause first-writer, pause vs create
  ordering (two connections, one holding the row lock), audit rows.
- e2e (`crates/server/tests/operator.rs`): login, unlisted key, wrong signature,
  reused challenge, signer proof refused and the reverse, key removal revokes,
  permissions 403, pause blocks create/approve/cancel on both families and reads
  still work, unpause, listing filters and pagination, Origin refusal.

## R12. Decisions from the plan review

These override the sections above where they differ.

- **Mounting.** `http::finish(public, operator: Option<Router>, config)` applies
  CORS to `public` only, then merges, then adds the fallback, body limit and
  `BodyLimitConfig` extension to both. The operator router gets
  `client_key_layer` and the feature 005 `address_limit_layer`, and verify gets
  a limit keyed by (address, `"operator"`, operator key).
- **Challenge bounds.** No per-key refusal: a public key is not secret, so a
  per-key cap would let anyone lock an operator out. At the per-key bound (8)
  the oldest open challenge for that key is replaced, as Guardian does; the
  per-address (64) and total (10,000) bounds refuse. A new advisory lock key
  (`coordinator.operator.challenge`) is used and added to the distinct-keys
  test.
- **Errors.** An operator-only error type implements `WireError` with its own
  code list (`operator_forbidden` plus the common codes it uses); only the
  operator OpenAPI document lists it, so the signer documents and the TS
  registry tests are unchanged.
- **Revocation.** A call whose key is no longer listed revokes every session of
  that key (`UPDATE ... WHERE public_key = $1`) and writes one audit row; other
  allowlist misses (challenge or verify by an unlisted key) are logged, not
  stored. `operator_actions` keeps every row; retention is an operator
  database task, documented.
- **Origins.** `GUARDIAN_OPERATOR_ORIGINS` refuses `null` and `*` at startup and
  normalizes entries (scheme, host, port, no trailing slash). A request without
  `Origin` passes. Without CORS and with `SameSite=Strict`, an operator web UI
  works only from the coordinator's own origin; the README says so.
- **Schema checks.** `scripts/check-schema.sh` applies every migration in order
  (it applied only the initial one, so feature 005's index was unchecked too);
  `tests/sql/schema_checks.sql` gains checks for the new tables. A new index
  `accounts (created_at, account_id)` serves listing.
- **Account ids.** The path id is matched exactly against the stored canonical
  id (`stellar:<network>:<C…>`, `evm:<chain>:<lowercase address>`), at most 128
  characters (`invalid_input` above). An id in another form is 404; documented.
- **Dependencies.** `ed25519-dalek` and `base64` are added to core from the
  workspace; cookies reuse `auth/cookie.rs` and `GUARDIAN_INSECURE_COOKIES`.
- **Lock.** `set_pause` takes `FOR UPDATE` on the account row, which conflicts
  with create's `FOR UPDATE` and with approve's and cancel's `FOR SHARE`, so a
  committed pause orders all three. Pause and unpause set `updated_at` only when
  the state changes. A pause of an unknown account writes no audit row.
- **Atomicity.** Consuming the challenge and creating the session are one
  transaction.
- **Allowlist reads.** Read with `tokio::fs`; a parse failure is retried twice
  50 ms apart before failing closed (torn writes during replacement); the README
  recommends replacing the file by atomic rename.
- **Counts.** `stored_proposals` counts stored rows, including expired ones not
  yet swept; documented.
