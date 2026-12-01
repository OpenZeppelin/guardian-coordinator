# Client contract changes found in Gate 0

What a client of the coordinator sees differently from (a) the Accounts UI's
Stellar requirements spec and (b) Guardian's current EVM API, as built in the
Gate 0 prototype. The generated OpenAPI documents are in `docs/openapi/`
(`cargo run -p coordinator-server --bin gen-openapi`; a test fails when they are
stale). Each item names whether it needs agreement before production;
`docs/AGREEMENTS.md` collects those items and the other open agreements.

## Both families

| Change | Source | Needs agreement |
|---|---|---|
| `409 session_changed` (retryable) when verify presents a session cookie that is unknown, expired, revoked or replaced, including a change between lookup and commit. No `Set-Cookie` is sent, so a losing request cannot replace the winning cookie. A refused join leaves its challenge usable for a retry with the current cookie | RFC 0003 4.3; amends Stellar SESS-6, SESS-16 | yes, Q1 |
| Logout always returns 200 and clears the cookie. It revokes the session, or removes the named signer, only when the cookie is still current; with no cookie or a stale one it changes no session. A client whose verify keeps returning `session_changed` logs out and logs in again | RFC 0003 4.3; SESS-11 extended to stale cookies | yes, Q1 |
| `404 not_found` (JSON) for a path that is no operation, including every path of a family the deployment does not serve | not defined by the Stellar spec | yes |
| `409 account_settings_conflict` when an account is registered again with different settings (for EVM, another validator); the stored settings, `created_at` and pause are kept | RFC 0003 5.2 | yes |
| `409 pending_proposals_limit` on create when the account holds `GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT` proposals (default 100, 1 to 10000); returning an existing proposal does not count against it. The count includes every stored proposal not yet expired, so before refusing, the create removes the account's proposals the chain shows as executed or expired (as a list would) and tries once more; proposals hidden after a network reset (Q15) still count | Stellar PROP-17, RFC 0003 4.4 | no |
| List pagination: `GET /<family>/proposals` takes optional `limit` (1 to 500, default 100) and `cursor`, and the response adds `next_cursor` (null on the last page). Pages count stored rows, and expired rows not yet removed are stored, so even an account within the default cap can need a second page, and a page can be short or empty while `next_cursor` continues: a client must read until `next_cursor` is null, which a PROP-22 client reading one response does not. The cursor is sealed with a key the deployment keeps in its database: opaque (no ids or times of rows the caller may not see) and bound to its account; another account's cursor, an edited or a malformed one is `400 invalid_input`. Following the pages still shows a non-member how many rows the account stores. Both TypeScript clients follow `next_cursor` (up to 1000 pages), and accept a server without it | RFC 0003 4.6, Q3 | yes, Q3 |
| Register is also limited per client address, whatever the session or account (`GUARDIAN_RATE_REGISTER_PER_ADDRESS_PER_MIN`, default 30): each registration reads the chain, and sessions are free to create | LIM-17, RFC 0003 10.5 | no |
| A create, approve, cancel or registration whose session is revoked, rotated or loses the acting signer while the request runs gets `401 authentication_failed` | RFC 0003 4.3 | no |
| Every rejected request body is `400 invalid_input`, including a missing or wrong `Content-Type` (the framework's 415); an oversized body is `413 request_too_large` with `meta.limit_bytes`; a wrong method is `405 invalid_input` | Stellar ERR-1 | no |
| Each family's status `health` entries add `rpc_urls_usable` (null when the observation is stale) and `rpc_urls_total`, and `status` can be `degraded` (some RPC URLs usable, some not) besides `healthy`, `unavailable` and `unknown` | RFC 0003 4.2, feature 004 | no |
| `GET /status` has no `environment` or `sessions.max_ttl_seconds`; it has `domains.stellar` and `domains.evm`, each with `deployment_id`, `session_ttl_seconds`, `networks[{name, ...}]` and `health`; a family with no configured network is not listed (Stellar STATUS-2) | RFC 0003 4.2; breaking for Guardian clients | yes |
| Proposals and bundles of every family share a skeleton: `proposal_id`, `account_id`, `network`, `account_address`, `payload`, `proposer`, `signatures[{signer_id, kind, value, signed_at}]`, `created_at`; family fields come on top. `value` keeps the family's encoding: base64 for Stellar (its spec), `0x` hex for EVM | alignment after the EVM port | no |
| `409 session_signer_limit` when a verify would exceed the signers a session may hold; Stellar keeps the spec's `stellar_session_signer_limit` until the spec adopts the common code | common code | yes, Q16 |
| One cookie per (family, network): `__Host-guardian_<family>_session_<network>` with `Secure`, or `guardian_<family>_session_<network>` when the operator disables `Secure` for local HTTP | Stellar SESS-10 | no |
| `504 request_timeout` (retryable) when a request runs longer than the operator's request timeout (default 30 seconds); the outcome is unknown, so a client retries an idempotent request or reads the state first | RFC 0003 10.15 | no |
| `500 internal_error` (not retryable) when the server fails while handling a request; the outcome is unknown, so a client reads the state before repeating a write | constitution IV: every non-2xx response has the common body | no |
| An EVM signature sent with `v` of 0 or 1 is accepted and stored, returned and bundled with `v` of 27 or 28 | validators that call `ecrecover` expect 27 or 28 | no |
| Every operation's OpenAPI entry lists 200, 400, 405, 500 and the other statuses it can return; error codes are listed in the document description | Stellar SCOPE-7, EVM-5 | no |
| A get, executable read, approve or cancel of a proposal whose signer snapshot does not hold the caller is `404 proposal_not_found`, the same answer as for an id that does not exist (the spec's `403 signer_not_authorized`), so proposal ids cannot be probed by non-members. Cancel by a member who is not the proposer stays `403 authorization_failed`. Membership is checked before any chain read | external review; Stellar PROP read and approve errors | yes |
| `409 proposal_payload_conflict` (new code) when a create names an existing proposal id with a different `payload`: the id commits to what is signed, not to what a client shows, so a caller is never handed another payload as its own. A create with the same payload still returns the stored proposal, without adding the caller's signature (approve adds it). Clients must check a proposal's payload against what they sign (`auth_entry_xdr` against `auth_digest` for Stellar, the user operation against `user_op_hash` for EVM) before signing | external review | yes |

## Stellar, against the requirements spec

| Change | Source | Needs agreement |
|---|---|---|
| An RPC URL that answers an HTTP 4xx or a malformed 200 also moves the read to the next URL (NET-7 allows only transport failures, timeouts, 429, 5xx and JSON-RPC errors), so one URL with an expired API key does not take the network down; a well-formed answer never falls back. A URL whose calls to one RPC method failed 3 times in a row is tried last for that method for 30 seconds, the last URL is retried once after a 429, 5xx or connection error, a request's reads stay on one URL, and no attempt starts within 250 ms of the request timeout (`rpc_unavailable` instead of `504`). A result of the wrong shape moves the read to the next URL too, and `rpc_unavailable` replaces `rpc_validation_failed` when every URL returned one | NET-7 | yes |
| Ed25519 and WebAuthn (passkey) signers are accepted for login, session joins, create and approve (feature 001). A WebAuthn proof or signature is `{"kind": "webauthn", "value": <standard base64 of the XDR WebAuthnSigData>}`; the assertion's challenge is base64url (no padding) of the issued message's first line followed by SHA-256 of the message (79 characters) for login, and of the 32-byte auth digest (43 characters) for a signature. Errors per AUTH-4 and SIG-2: structure or over-limit values are `invalid_input` (login) or `invalid_stellar_proposal` `webauthn_sig_data_invalid` (signature); failed checks are `authentication_failed` (login) or `invalid_proposal_signature` (signature) | spec AUTH-4, SIG-2, SIG-4, LIM-3 | no |
| Delegated (G-address) signers sign in with SEP-53 (feature 002): `{"kind": "delegated", "value": <standard base64 of the 64-byte Ed25519 signature over SHA-256("Stellar Signed Message:\n" ‖ message)>}`. After the proof, the classic account is read: a missing account is `stellar_signer_unsupported` (`classic_account_not_found`), one whose master key alone cannot approve is `classic_account_multikey`; both carry `meta.signer_id` | spec AUTH-5, AUTH-7 | no |
| Delegated signatures (feature 002): `{"kind": "delegated", "value": <standard base64 of the XDR SorobanAuthorizationEntry of the classic account>}`, V1 or V2 credentials, rooted at the smart account's `__check_auth(auth digest)`. Checks in order: kind, size (`delegated_entry_max_bytes`, default 2048) and strict decode (`delegated_entry_invalid`), credentials type (`stellar_credentials_unsupported`), shape (`delegated_entry_invalid`), signature (`invalid_proposal_signature`), then one chain read: classic account (`stellar_signer_unsupported`), delegated nonce (`stellar_nonce_consumed`, `meta.address` the `G…` address), `E ≤ E_d ≤ L + M` (`delegated_expiration_out_of_range`) | spec SIG-2, SIG-5 to SIG-7, LIM-4 | no |
| Each Stellar network's config accepts an optional `delegated_entry_max_bytes` (default 2048), the LIM-4 limit on a decoded delegated entry | LIM-4 | no |
| The bundle's `signatures[]` gains `delegated_auth_entry_xdr` for delegated signatures (absent for other kinds); their `auth_payload_value` is `""`. The proposal's `signatures[].value` for a delegated signer is the entry | spec EXEC-3, PROP-20 | no |
| At create, the delegated classic account and nonce are read in a separate call after the signature check, not batched into the verifier-instance call that Table 6-2 and CHAIN-11 (SHOULD) suggest; this keeps the error order of PROP-19 exact at the cost of one call | design choice (feature 002, research R4) | yes, recorded deviation |
| Each Stellar network's config accepts an optional `webauthn_sig_data_max_bytes` (default 4096), the LIM-3 limit on a decoded WebAuthn value | LIM-3 | no |
| Registration reads the account's rules from its contract storage (every rule id below the contract's `NextId`, up to 1000, in batched `getLedgerEntries` calls), not by calling `get_context_rule` for ids 0 to 31. Rule ids only grow in the OpenZeppelin account, so a signer whose rules all have ids of 32 or more registers (`rule_set` stays `complete` when every rule was read). This needs the storage layout of the account code, so each network's config lists `account_wasm_hashes`, and an account with other code is `stellar_account_code_unsupported` with `meta.reason = "not_supported"`, a reason REG-3 does not list. An account whose rule ids reach past 1000, where the signer is not on any rule read, is `stellar_account_code_unsupported` with `meta.reason = "too_many_rules"` (the signer's rules may lie beyond the ids read), not `signer_not_authorized` | REG-3, REG-5 (rule probing) | yes |
| The login message names the deployment, the network and the signer, but no web origin. A phishing page can obtain a real challenge, have an Ed25519 or wallet signer sign it, and use the session to read that signer's accounts' proposals, cancel the proposals it created, register accounts the signer belongs to (no settings on Stellar), and log the session out or drop its signers; it cannot create or approve (those need signatures over the proposal's digest). Passkeys are not affected (WebAuthn binds the relying party). Accepted for now, not changed | SESS (message format), recorded risk | yes, recorded risk |
| Every family route except `/status` and `/ready` is rate limited per client address (`429 rate_limit_exceeded` with `meta.retry_after_secs` and `Retry-After`); verify, register and proposal writes have the narrower LIM-17 limits; the register limit per account is keyed by (account, client address), not the account alone, so another client cannot use up a victim account's registrations | LIM-17, SEC-15 | no |
| Expired proposals are deleted by an hourly background sweep even when nobody loads them; expired challenges and expired or revoked sessions too | LIFE-6 | no |
| A proposal whose creation ledger is more than 720 above the latest ledger is hidden but kept, not deleted (LIFE-13 says delete) | RFC 0003 6.3 | yes, Q15 |

## Stellar TypeScript client, against CLIENT-1 to CLIENT-14

| Change | Source | Needs agreement |
|---|---|---|
| Package name `@openzeppelin/guardian-coordinator-stellar-client` (the spec's name is an example); private until the coordinator is published | CLIENT-1 | no |
| `GuardianStatus` has `domains.stellar` (optional) and none of Guardian's `environment` or `sessions`, matching the coordinator's status | CLIENT-3, STATUS-4 | covered by the status row above |
| `GUARDIAN_STELLAR_ERROR_CODES` lists the coordinator's Stellar registry plus `account_released`, which the coordinator never returns | CLIENT-8 | no |
| Verify and logout are serialized per network across tabs with the Web Lock `guardian-coordinator:stellar:<network>`; without Web Locks only within a page | RFC 0003 4.3 | no |
| On `session_changed` the client throws; the app logs out and logs in again. The EVM client does the same since the alignment after feature 006, and also takes the per-network Web Lock (`guardian-coordinator:evm:<chain>`) around verify and logout | CLIENT-10, RFC 0003 4.3 | no |
| Changes to the EVM client from moving onto the shared core: redirects are refused; a failure while reading a response body throws `CoordinatorClientError` (`timeout` or `network_error`) instead of the raw error; an error body of `null` gives a normal `CoordinatorHttpError` instead of a `TypeError`; an array `meta` becomes `{}`; the package ships one bundled `index.d.ts` and no `src`. Public names are unchanged | shared client core | no |
| Response checks the spec leaves open: `logout` and `cancel` require `{"success": true}`; a delegated bundle signature must carry `delegated_auth_entry_xdr` and an empty `auth_payload_value`, and other kinds must not | CLIENT-5 | no |

## Operator API, against Guardian's dashboard

| Change | Source | Needs agreement |
|---|---|---|
| Operator login uses Ed25519 keys (not Falcon commitments); the challenge is `POST /operator/auth/challenge {public_key}` and the signed text starts with `Guardian Coordinator Operator Login v1` | RFC 0003 §7 | no |
| Routes: `/operator/session`, `/operator/accounts` (cursor pages, filters family, network, paused), `/operator/accounts/{account_id}`, `.../pause` (reason required), `.../unpause`; no release, deregistration, stats or delta views | RFC 0003 §7, Q2 | no |
| `operator_forbidden` (403) for a missing permission (`meta.permission`) or an unlisted `Origin` (`meta.reason = "origin"`); this code appears only in the operator document | new | no |
| Cookie `__Host-guardian_coordinator_operator_session` (or without `__Host-` when `Secure` is off), distinct from Guardian's dashboard cookie | RFC 0003 §7 | no |
| Accounts carry `paused_by` (operator key) in operator responses only; signers see `paused_at` and `paused_reason` | RFC 0003 §7 | no |

## EVM, against Guardian's current `/evm` API

The coordinator's EVM family is a new contract, not a drop-in for Guardian's.

| Area | Guardian today | Coordinator prototype |
|---|---|---|
| Challenge | `GET /evm/auth/challenge?address=` | `POST /evm/auth/challenge` `{network: "<chain id>", signer_id: "<address>"}`, same as Stellar |
| Login message | EIP-712 `GuardianEvmSession {wallet, nonce, issued_at, expires_at}`, domain `{name: "Guardian EVM Session", version: "1"}` | EIP-712 `GuardianEvmSession {wallet, deployment, nonce, issuedAt, expiresAt}`, domain `{name: "Guardian Coordinator EVM Session", version: "1", chainId}`; the deployment id is signed (EVM-9) |
| Verify | `{address, nonce, signature}` | `{network, signer_id, nonce, proof: {kind: "eip712", value}}`; sessions can hold several signers |
| Register | `{chain_id, account_address, multisig_validator_address}`; response includes `signers`, `threshold` | `{network, account_address, multisig_validator_address, signer_id}`; response has `multisig_validator_address`, `signers`, `threshold` |
| Validator check | not installed: `502 rpc_validation_failed` | not installed: `400 evm_validator_not_installed`, at registration and create; also when the account's `isValidatorInstalled` reverts |
| A contract call that reverts | (not distinguished) | `502 rpc_validation_failed`: the contract's answer, the same on every URL, so no other URL is asked |
| A contract call that runs out of gas, or a response over 1 MiB | (not distinguished) | the next URL is asked (the provider's own gas cap or envelope may be the cause); `502 rpc_unavailable` if none answers |
| Nonce | uint256, key in the high 192 bits | the same; a value above 2^256 - 1 or not canonical decimal is `400 invalid_input` |
| Execution detection | EntryPoint nonce read at the latest block | read at the finalized block, so an executed proposal stays visible until the consuming block is final (RFC 6.3); create refuses a nonce already used at the latest block |
| Create, approve, cancel | no acting signer field; signature is a bare hex string | `signer_id` names the acting signer; `signature: {kind: "ecdsa", value}`; `ttl_seconds` capped at 608,400 (EVM-7) |
| List | 403 for the whole list if the caller is absent from one proposal | omits proposals the session's signers are not members of (EVM-2) |
| Approve | read, append, unconditional write (concurrent approvals can be lost) | one row per signature; concurrent approvals are all kept (EVM-3) |
| Executable | withheld until the validator threshold is met; `{hash, payload, signatures, signers}` | returns every collected signature, as Stellar does (Q6), as `{proposal_id, account_id, network, account_address, user_op_hash, nonce, payload, signatures[{signer_id, kind, value}]}`; the proposal's `signer_snapshot` carries `threshold` so clients decide readiness |
| Proposal object | `chain_id`, flat `signatures[{signer, signature}]` | `network`, `signer_snapshot{multisig_validator_address, threshold, signers[{signer_id, kind}]}`, `signatures[{signer_id, kind, value, signed_at}]` |
| Errors | `{code, message, meta}` except framework rejections | `{code, message, meta}` for every non-2xx (EVM-4) |
| Cookie | no `Secure` | `Secure` and `__Host-` by default (EVM-6) |
| Address and hash spelling | trimmed and lowercased, so checksummed (mixed-case) input is accepted | only `0x` followed by lowercase hex is accepted, in requests, ids and the config `entrypoint`; anything else is `400 invalid_input` (or a startup error for the config). The TypeScript client lowercases addresses before sending |
| Create for an id whose stored proposal has expired | the expired proposal is deleted and a new one is created | the same: the expired proposal and its signatures are deleted in the create transaction and a new proposal is stored |
