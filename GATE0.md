# Gate 0: executable prototype and decision report

> Historical record of the Gate 0 time box (2026-10-22 to 2026-10-29). Later
> work is in the commit history; open items are in `docs/AGREEMENTS.md`.

| | |
|---|---|
| **Design** | [RFC 0003](docs/rfcs/0003-guardian-coordinator.md), revision 3, section 10.2 (local copy; the reviewed version is the Guardian RFC) |
| **Time box** | 2026-10-22 to 2026-10-29, five working days. Unfinished criteria are reported as unfinished and estimated separately; the box is not extended silently |
| **Guardian baseline** | `main` at `c8621dc5`. Every copied module records its source path at that commit in `PROVENANCE.md` |
| **Approach** | Start from a minimal skeleton and copy only the Guardian modules the slice needs. Do not copy the whole server and delete Miden afterwards |
| **Status** | Complete: all seven criteria met, with the limits stated per criterion (section 7) |

## 1. Acceptance criteria

Each criterion is met only when its evidence column holds a command that a
reviewer can run, and its result.

| # | Criterion (RFC 10.2) | Status | Evidence |
|---|---|---|---|
| 1 | Startup and operation with no Miden node configuration or dependency | met: the server runs the whole Stellar slice (login, registration, proposals) with no Miden crate in the dependency graph and no Miden configuration | `cargo tree --workspace \| grep -ci miden` (0, 2026-10-22); `scripts/test-e2e.sh` |
| 2 | Stellar path: challenge, login, registration, create, approve, bundle (one signer kind) | met for Ed25519 signers against the pinned contracts on a local network: login, registration (rules read from chain), create, duplicate create, approve, bundle, list filtering, cancel, expiry; WebAuthn and delegated signers are out of Gate 0 | `scripts/test-e2e.sh` (2026-10-22: 9 tests pass) |
| 3 | Postgres persistence across restart; two concurrent approvals keep both signatures | met: three concurrent approvals from different signers are all stored and two concurrent approvals from one signer store exactly one, in 5 rounds; a second app instance on the same database (a new pool, as after a restart) returns every signature. Feature 007 adds a killed-process test: ten SIGKILLs of the server binary at random points under 20 concurrent writers, storage invariants checked after each, every acknowledged proposal read back | `scripts/test-e2e.sh`, `concurrent_approvals_keep_every_signature_and_survive_restart`, `a_killed_coordinator_loses_nothing_it_acknowledged`; `scripts/check-schema.sh` |
| 4 | Minimal EVM adapter through the same orchestration and persistence; controlled fixtures for races, local chains for real RPC and signature checks | met for a throwaway adapter (`crates/evm`, about 1,040 lines, written new with Guardian's EVM code as reference): EIP-712 login naming the deployment, registration through the validator's `getSigners`, create, concurrent approvals (3 signers plus a duplicate, 3 rounds), restart, bundle, and execution detected through the EntryPoint nonce, all on Anvil with mock validator and EntryPoint contracts. The generic core handlers and tables serve both families unchanged; no family name appears in core outside a cookie unit test. It took two interface changes (section 5). Not production-ready: see the shortcuts in section 5 | `scripts/test-e2e.sh` (2026-10-22: 2 EVM tests pass next to 9 Stellar tests); `grep -rn '"stellar"\|"evm"' crates/core/src` |
| 5 | Concurrent session join, including reversed responses, cannot overwrite the winning cookie with a new single-signer session | met at the server, per RFC 4.3: of two joins presenting the same token exactly one succeeds and rotates the token; the other gets `409 session_changed` with no `Set-Cookie`, so response order cannot matter; its challenge stays usable and a retry with the winning cookie joins. Not covered: browser and Node cookie ordering across tabs (client work) | `scripts/test-e2e.sh`, `concurrent_joins_never_replace_the_winning_cookie` (10 rounds) |
| 6 | Both family routers and generated OpenAPI; client contract changes captured | met: OpenAPI 3.1 documents for both families are generated from the families' types by one generic builder (`crates/core/src/openapi.rs`) and committed in `docs/openapi/`; every operation has a typed 200 body and lists its error statuses; a test fails when the committed documents are stale or a schema reference dangles. Client contract changes are in `docs/contract-changes.md`. Error codes are listed per document, not per status | `cargo run -p coordinator-server --bin gen-openapi -- --check`; `cargo test -p coordinator-server --test openapi` (2026-10-22: 2 tests pass) |
| 7 | Independent network health: a Stellar RPC outage keeps EVM ready and vice versa; storage failure affects shared readiness; observation ages shown; no deletion on failed reads | met: background probes per network feed cached health in each family's `/status` block (`healthy`, `unavailable`, `unknown` when older than the maximum observation age, with `observed_at`, `last_success_at`, `observation_age_ms`); `/ready` checks storage only. Pausing the Stellar container makes Stellar `unavailable` and its requests `502 rpc_unavailable` while EVM stays healthy and serves, and the reverse for a frozen Anvil; `/ready` stays 200; after recovery the proposals are still there. Unreachable storage makes `/ready` 503. `degraded` and per-URL counts added later in feature 004 | `scripts/test-e2e.sh`, `an_outage_of_one_network_leaves_the_other_serving_and_deletes_nothing`; `cargo test -p coordinator-core health` (3 tests) |

## 2. Plan

| Day | Work |
|---|---|
| 1 | Done: skeleton, speckit setup, module inventory; HTTP middleware and secret wrappers copied; error envelope rewritten with JSON for every rejection; Postgres schema with constraint checks. Not done: storage crate choice wired in (see 5) |
| 2 | Done: diesel wired (pool, embedded migrations under an advisory lock, `scripts/test-postgres.sh`); shared error trait moved to `network-api`; Stellar crate with the deterministic Ed25519 pieces, checked against the vectors. Not done, moved to day 3: network interface draft, Soroban RPC client, local Stellar network, HTTP login, registration and create |
| 3 | Done: network interface for login (`crates/network-api/src/network.rs`); Postgres challenge and session stores with the atomic units of RFC 5.2; generic challenge, verify and logout handlers; Stellar implementation and config loader; server library and env config; `scripts/test-e2e.sh`. Also done: Stellar CLI upgraded to 28.1.0; local quickstart on protocol 29 with the pinned contracts deployed (`scripts/stellar-local.sh`); Soroban RPC client with passphrase check, ordered fallback, batched ledger reads and view simulation; context-rule and instance decoders; secret wrappers moved to `network-api`. Then: proposal side of the interface (`Proposals` trait); account and proposal stores; registration, create, list, get, approve, executable and cancel handlers; Stellar flows (REG-3 to REG-7, PROP-1 to PROP-22 for Ed25519, LIFE-2 to LIFE-4, LIFE-13); four-signer test account; 4 proposal e2e tests |
| 4 | Done early (day 3): EVM adapter on Anvil (criterion 4), `scripts/evm-local.sh`, mock contracts in `crates/evm/tests/contracts`. Remaining: OpenAPI for both routers (criterion 6) |
| 5 | Done early (day 3): per-network health probes, `/ready`, outage test (criterion 7); this report |

## 3. Guardian module inventory (first pass)

Sizes and dependencies were read on 2026-10-22 from a Guardian checkout and must
be rechecked at `c8621dc5` when a module is copied. "Miden refs" counts lines
mentioning `miden`. "Internal deps" lists the Guardian `crate::` modules each
file imports.

| Guardian path | LOC | Miden refs | Internal deps | Plan | Needed for |
|---|---|---|---|---|---|
| `crates/server/src/middleware/body_limit.rs` | 127 | 0 | none | **copied** unchanged | all routes |
| `crates/server/src/middleware/client_ip.rs` | 57 | 0 | none | **copied**, tonic branch removed | rate limits, challenge bounds |
| `crates/server/src/middleware/cors.rs` | 189 | 0 | none | **copied**, Miden headers removed | browser clients |
| `crates/server/src/middleware/rate_limit.rs` | 1,222 | 0 | config, error, metrics, testing | adapt: HTTP path only, local error and metrics types | per-IP and per-session limits |
| `crates/server/src/middleware/rate_limit_grpc.rs` | 77 | 0 | rate_limit, metrics | skip: HTTP only | |
| `crates/server/src/error.rs` | 1,710 | 12 | none | **rewritten** (about 330 lines in `crates/core/src/error.rs`); extractor rejections in `crates/core/src/extract.rs`, fallbacks in `crates/core/src/http.rs` | all routes |
| `crates/server/src/secret/{wrappers,digest,ct}.rs` | 199 | 0 | none | **copied**, visibility widened, `is_empty` added | token hashing, redaction |
| `crates/server/src/coordination/leader.rs` | 113 | 0 | error, storage | adapt to the new storage | sweep, reclaim |
| `crates/server/src/coordination/postgres/lease.rs` | 214 | 0 | coordination, error, storage, testing | adapt if the leader needs it | sweep |
| `crates/server/src/coordination/challenge_store.rs` + `postgres/challenge_store.rs` | 578 | 1 | error, schema, storage | adapt: replace oldest-first eviction with per-address and global bounds | login |
| `crates/server/src/coordination/session_store.rs` + `postgres/session_store.rs` | 670 | 3 | error, schema, storage | reference only: multi-signer sessions need a new schema | login |
| `crates/server/src/coordination/postgres/stats_store.rs` | 735 | 0 | coordination, error, storage | skip | |
| `crates/server/src/dashboard/permissions.rs` | 164 | 0 | none | copy; drop `accounts:freeze`, `policies:write` | operator (after Gate 0) |
| `crates/server/src/dashboard/{middleware,authz}.rs` | 235 | 0 | audit, dashboard, error, middleware, state | adapt | operator (after Gate 0) |
| `crates/server/src/dashboard/{state,allowlist}.rs` | 1,606 | 4 | coordination, network, secret | rewrite with an Ed25519 verifier, same flow | operator (after Gate 0) |
| `crates/server/src/services/status.rs` | 121 | 0 | build_info | rewritten in `crates/core/src/status.rs` (new response shape, RFC 4.2) | status |
| `crates/server/src/metrics/{recorder,http,router,labels,names}.rs` | 1,603 | 5 | build_info, middleware, secret, metrics | adapt a subset: HTTP metrics, family and network labels only | observability (after Gate 0) |
| `crates/server/src/metrics/{grpc,refresher,storage}.rs` | 1,458 | 0 | builder, metadata, delta_object, storage | skip | |
| `crates/server/src/config/stage.rs` | 155 | 0 | builder, error | evaluate | config |
| `crates/server/src/evm/*.rs`, `crates/server/src/api/evm.rs` | 2,475 | 0 | many | reference for the throwaway EVM adapter; not copied into core | criterion 4 |

## 4. D versus F comparison

Measured on 2026-10-22, the day all Gate 0 work was done.

- **How much came from Guardian.** About 800 lines were copied (HTTP
  middleware, secret wrappers, the migration runner) out of about 10,300 lines
  of Rust in the prototype, roughly 8%. The rest is new because the coordinator
  differs where it matters: multi-signer sessions, a relational proposal schema,
  an error trait shared with network crates, and the network interface. The
  Guardian EVM module was used as reference only; copying it would have pulled
  in `alloy`.
- **Adaptation cost of what was copied.** Small and mechanical: visibility,
  removed gRPC and Miden branches, two clippy-required methods, one missing
  `futures-util` feature that Guardian gets through feature unification. None
  needed a change in Guardian.
- **Ongoing cost of the copies.** Guardian changed the copied files 3 times in
  the last 3 months (`cors.rs` twice, `client_ip.rs` once). The `client_ip.rs`
  change was a security fix (rightmost `X-Forwarded-For`, #384). Under D, such
  a fix has to be noticed and copied; under F it is still a separate copy unless
  the two workspaces share a crate. Expected effort: well under a day a month,
  but it needs an owner who watches Guardian (Q12).
- **Conflicts a shared workspace would have caused.** None observed. The
  coordinator uses the same toolchain (1.98.1) and the same versions of the
  shared dependencies as Guardian's lockfile, by choice. The Miden pins never
  came into play because nothing depends on them.
- **Conclusion.** The build evidence does not separate D from F. Both give
  build independence; neither showed a conflict. The choice rests on ownership,
  repository visibility and history (Q5, Q12): D gives a clean repository and
  independent access; F keeps one repository and makes cross-copy fixes easier
  to see. Copied code is AGPL-3.0 under either.

## 5. Interface changes

Changes to the RFC 3.3 sketch found while building the slice, each with the
reason and the test that forced it.

| Date | Change | Reason | Evidence |
|---|---|---|---|
| 2026-10-22 | Errors: a `WireError` trait (status, code, message, retryable, meta, retry-after) implemented by `CoreError` and, later, by each network crate's error type; `meta` is an open map, not Guardian's fixed struct | network codes carry family-specific `meta` keys (Stellar Table 4-3), which a fixed struct cannot hold without core knowing every family | `crates/core/src/error.rs` tests |
| 2026-10-22 | New code `not_found` (404) for unknown paths | the Stellar spec requires JSON for every non-2xx but defines no code for a path that is no operation; to agree with Accounts UI | `crates/core/src/http.rs` `unknown_path_is_json_not_found` |
| 2026-10-22 | Every rejected request body maps to `invalid_input` 400, including a missing or wrong content type (axum's 415); only an oversized body maps to `request_too_large` 413 with `meta.limit_bytes` | Stellar ERR-1 | `crates/core/src/http.rs` tests |
| 2026-10-22 | Schema: a proposal row has an internal `instance_id`; signatures reference it with cascade, and their order is an identity sequence rather than a computed position | RFC 3.3 asks lifecycle results to name the checked instance; a computed position would make two concurrent approvals collide | `scripts/check-schema.sh` |
| 2026-10-22 | Schema: session rotation replaces `token_hash` in place under a compare on the presented hash, so a replaced token cannot authenticate | Stellar SESS-16 | `scripts/check-schema.sh` |

| 2026-10-22 | `WireError` and the shared codes (`CommonError`) live in `network-api`, not core | constitution II: network crates must not depend on core, but they return shared codes (`invalid_input`, `rpc_validation_failed`, ...) | `crates/network-api/src/error.rs`; `every_error_code_in_the_vectors_is_registered` |
| 2026-10-22 | The 256-byte `key_data` limit (LIM-8) is checked on a whole rule, not when one signer is decoded: a single 257-byte signer decodes and classifies as `unsupported` | vector `signers/external-webauthn-257-bytes` | `signer_ids_from_chain_and_their_kinds` |
| 2026-10-22 | The login proof check is split into pure steps (`decode_proof`, `verify_proof`, `check_verifier`); the HTTP verify flow adds the stored challenge and the one chain read | lets the spec's verify vectors run without RPC | `ed25519_login_proofs` |
| 2026-10-22 | Gate 0 implements Ed25519 only; WebAuthn and delegated proof and signature kinds return `invalid_input` with a "not implemented in Gate 0" detail | RFC 10.2: one signer kind is enough for the gate | `crates/stellar/src/auth.rs`, `signature.rs` |

| 2026-10-22 | Secret wrappers (`CredentialUrl` and others) live in `network-api` | RPC URLs are secrets (NET-5) and the Stellar crate cannot depend on core | `crates/network-api/src/secret/` |
| 2026-10-22 | The local profile runs quickstart with `--protocol-version 29`; at the image's default (protocol 28) every contract upload fails simulation with `HostError: Error(Context, InternalError)` | spec targets protocol 29 (§1.6) | `scripts/stellar-local.sh` |

| 2026-10-22 | Login is split across the interface as `check_network`, `parse_login_signer`, `decode_login_proof`, `verify_login_proof` (pure) and `check_login_signer` (the chain read), so core runs the spec's SESS-6 check order itself and calls the network only for family-specific steps | SESS-6 orders syntax, proof structure, challenge lookup, proof, chain checks, session and consumption; the network cannot own the middle steps | `crates/network-api/src/network.rs` |
| 2026-10-22 | The interface returns `&'static str` signer kinds and takes a `session_signer_limit` hook, because the limit code (`stellar_session_signer_limit`) is family-specific while core enforces the limit | Stellar Table 4-3 | `crates/stellar/src/family.rs` |
| 2026-10-22 | New common code `session_changed` (409, retryable): a verify (and, until 2026-11-09, a logout) presenting a token that is unknown, expired, revoked or replaced, including a change between lookup and commit; no `Set-Cookie`. Challenge consumption and the session change commit in one transaction, so a refused join leaves the challenge usable | RFC 4.3 (amends Stellar SESS-6, SESS-11, SESS-16; Q1) | `a_second_signer_joins_and_the_old_token_stops_working`, `concurrent_joins_never_replace_the_winning_cookie` |
| 2026-10-22 | Gate 0 does not yet apply the per-endpoint rate limits of LIM-17 or the hourly passphrase recheck of NET-6; challenge bounds per client and in total (LIM-13) are applied | time box | `crates/core/src/auth/store.rs` |

| 2026-10-22 | The proposal side is a second trait, `Proposals: Network`, so a family's login can be built before its proposals | keeps each piece small and testable | `crates/network-api/src/proposals.rs` |
| 2026-10-22 | Admission is one network call (`admit`), not the RFC 3.3 split into `admit_facts`, `read_snapshot` and `verify_signature`: Stellar's create checks interleave chain reads and membership (PROP-19 steps 5 to 10), so the split would push Stellar ordering into core | PROP-19 | `crates/stellar/src/flows.rs` `admit` |
| 2026-10-22 | ~~`proposal_view` and `bundle` return `serde_json::Value`~~ Withdrawn the same day for criterion 6: they now return the associated types `ProposalView` and `Bundle` | typed OpenAPI | `crates/network-api/src/proposals.rs` |
| 2026-10-22 | Core finds an account's address by splitting the account id; the address should come from the `accounts` row instead | shortcut | `crates/core/src/proposals/store.rs` `address_from_account_id` |
| 2026-10-22 | The pause gate is checked inside the create, approve and cancel transactions (`FOR SHARE` on the account row) | RFC 4.4 | `crates/core/src/proposals/store.rs` `ensure_not_paused` |
| 2026-10-22 | Not built in Gate 0: the background expiry sweep (LIFE-6), the pending-proposal limit, and a local test of REG-3 `not_wasm` (the native asset contract) | time box | |

| 2026-10-22 | `admit` receives the account's stored settings (`&Self::AccountSettings`) | EVM's create needs the validator address saved at registration; Stellar ignores it. Found by the EVM adapter | `crates/evm/src/family.rs` `admit` |
| 2026-10-22 | `register` receives the request (`Self::RegisterRequest`) | EVM registration reads `multisig_validator_address` from the request; predicted by review 1 of RFC rev 2. Found by the EVM adapter | `crates/evm/src/family.rs` `register` |
| 2026-10-22 | ~~EVM adapter shortcuts~~ Closed by EVM parity the same day: `isModuleInstalled` checked, threshold read and validated, uint256 nonces, finalized-block consumption reads. Still open: one `eth_call` per proposal in `observe` (no multicall); no executable threshold check, by Q6's proposed answer | EVM parity | `crates/evm/src/family.rs`, `evm_wide_nonces_use_their_key_and_overflow_is_refused` |

| 2026-10-22 | Typed contract surface: every request and response type a family supplies has a `ToSchema` bound (`ChallengeView`, `LoginProof`, `RegisterRequest`, `RegistrationDetails`, `CreateRequest`, `SignatureInput`, `ProposalView`, `Bundle`); `Registration` is generic over its details; each family declares `ERROR_CODES` | criterion 6: OpenAPI generated from types, not hand-written | `crates/network-api/src/{network,proposals}.rs` |
| 2026-10-22 | Generic handlers rule out `#[utoipa::path]`, so the OpenAPI document is built programmatically from the families' associated types, one builder for every family | criterion 6 | `crates/core/src/openapi.rs` |

| 2026-10-22 | Each family lists its networks and offers a `probe`; core owns the probe loop, the cache and the staleness rule | RFC 4.2: health is per network and must not need the family to know about the others | `crates/network-api/src/network.rs`, `crates/core/src/health.rs` |

### Storage

- Query layer: `diesel` with `diesel-async` and `deadpool`, as in Guardian
  (decided 2026-10-22), so Guardian's Postgres challenge store and lease can be
  copied.
- The worker lease table for leader election is not in the schema yet; it comes
  with `coordination/postgres/lease.rs` if the sweep needs it in Gate 0.

## 6. Questions to settle during Gate 0

None of these was settled during the gate; each needs people, not code. The
prototype supplies evidence for some of them:

| Question | Evidence from the prototype |
|---|---|
| Q1 session-race amendments | the amended behavior is built and tested (criterion 5): `session_changed` with no cookie change; a refused join keeps its challenge usable |
| Q2 pause only | pause is checked inside create, approve and cancel transactions; there is no release concept in the prototype |
| Q3 pagination | not built; list returns every visible proposal |
| Q10 EVM production usage | not investigated; it decides between removal and a drain (RFC 9.2) |
| Q12 ownership | section 4: the copies need someone who watches Guardian's fixes |
| Q9 audit | not addressed |

## 7. Report

### Result

All seven criteria are met, each within the limits stated in its row. The
whole gate was built in one day (2026-10-22) by one engineer driving AI-assisted
implementation, well inside the five-day box. No second person has reviewed any
of it yet.

| Validation | Result (2026-10-22) |
|---|---|
| `cargo test --workspace` (unit, test vectors, OpenAPI) | 54 tests pass |
| `scripts/check-schema.sh` | 7 schema checks pass |
| `scripts/test-postgres.sh` | migrations apply twice |
| `scripts/test-stellar-local.sh` | 4 tests against the pinned contracts |
| `scripts/test-e2e.sh` | 12 tests: 5 login, 4 Stellar proposals, 2 EVM, 1 cross-network outage |
| `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check` | clean |
| `cargo tree --workspace \| grep -ci miden` | 0 |

### Conformance gaps against RFC 0003

Found when comparing the prototype with RFC sections 4.3, 5.2 and 6.3 while
drafting revision 4. The first four were closed in the focused Phase 0 on
2026-10-22; the fifth belongs to the EVM port.

| Gap | Status | Evidence |
|---|---|---|
| Create, approve, cancel and register checked the session before their transaction, not inside it (RFC 4.3) | closed: each locks the session row `FOR SHARE` inside its transaction and requires the acting signer to still be in it (`crates/core/src/auth/guard.rs`) | `mutations_recheck_the_session_inside_their_transaction` (removed signer, replaced token, revoked session); `models/session-auth`, `CheckOutsideTx` fails `NoStaleCommit` |
| Verify consumed the challenge before locking the session (RFC 5.2 lock order) | closed: verify locks the presented session `FOR UPDATE`, then consumes the challenge; every transaction takes session, account, proposal in that order | `mixed_concurrent_joins_and_mutations_never_deadlock` (60 mixed operations, repeated 4 times); `ConsumeBeforeLock` fails `RefusedJoinKeepsChallenge` |
| A repeated registration overwrote stored settings (RFC 5.2) | closed: insert does nothing on conflict; different settings return `409 account_settings_conflict`; pause and `created_at` are kept | `registration_validates_settings_and_keeps_pause` |
| Create did not serialize admission on the account row (RFC 4.4, 5.2) | closed: create locks the account row `FOR UPDATE`, returns an existing proposal before counting, and enforces `GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT` when set | `concurrent_creates_never_exceed_the_limit` (12 concurrent creates, limit 3: exactly 3 created) |
| Core derived the account address from the account id | closed: proposals are loaded joined with their account row | all e2e tests |
| The EVM adapter reads nonces at the latest block (RFC 6.3) | closed with EVM parity (2026-10-22): deletion evidence is read at the finalized block; Anvil runs with one-slot epochs so finality trails by two blocks | `evm_concurrent_approvals_restart_bundle_and_consumption` (still visible before finality, deleted after) |

### Corrections from review (2026-10-22)

An independent review of the Phase 0 code found three defects, each
reproduced against the code. They are fixed, with regression tests; the earlier
claims they contradict are corrected here rather than removed.

| Finding | Earlier claim it corrects | Fix | Regression test |
|---|---|---|---|
| A lagging RPC whose latest ledger is more than 720 below a proposal's creation ledger made Stellar delete the proposal as expired | "failed reads delete nothing" (criterion 7) held for failed reads but not for stale answers | such a proposal is hidden (not listed, `proposal_not_found`) and kept. This departs from the spec's LIFE-13 and its vector `expiry/lifecycle-ledger-reset`, which say delete (RFC Q15) | `lifecycle_matches_the_spec_except_recorded_deviations` |
| `commit_login` checked challenge and session expiry against a time captured before the proof check and the verifier RPC | "a challenge is consumed exactly once while unexpired" | the clock is read inside the transaction, after the session row lock; the session guard and logout do the same, and mutations recheck expiry right before their write | `a_challenge_that_expires_during_verification_is_refused`, `a_session_that_expires_while_waiting_for_a_lock_cannot_write` |
| The global challenge cap was checked under a per-client lock, so different clients could exceed it together | "challenge bounds per client and in total (LIM-13) are applied" (section 5) | challenge issuance takes one global advisory lock | `the_global_challenge_cap_holds_across_clients` (fails with the old per-client lock, checked) |

Also covered: an approval cannot attach to a deleted and recreated proposal
(`an_approval_cannot_attach_to_a_recreated_instance`), and pause and proposer
ownership are rechecked inside the transaction
(`pause_and_ownership_are_checked_inside_the_transaction`).

### Corrections from review (2026-11-09)

A review of the published prototype (guardian-coordinator issue #1) found two
problems; both are fixed (RFC 0003 section 10.8).

| Finding | Earlier claim it corrects | Fix | Test |
|---|---|---|---|
| A browser that missed a verify or logout response kept a stale `HttpOnly` cookie; verify and logout both refused it with `session_changed` and nothing cleared it, so the browser was locked out of that network for up to 8 hours. The "explicit reset" of RFC 4.3 did not exist | "the client explicitly resets the session" (RFC 4.3) | logout always returns 200 and clears the cookie, and changes a session only when the cookie is current; the TS client logs out and logs in once on `session_changed` | `a_browser_left_with_a_stale_cookie_recovers_by_logging_out`; client `session recovery` tests |
| About 180 of the spec's 422 vector cases ran: create requests, multi-signer sessions, logout, membership, passphrase checks and the recorded rule reads did not | "passes the Accounts UI team's test vectors" (summary) | 262 cases run in `crates/stellar/tests/vectors.rs`, logout and session-join cases in `crates/core/tests/postgres_session_vectors.rs`; the other 160 are in `NOT_RUN` with reasons; per-group counts are pinned | `every_case_runs_or_is_listed_as_not_run` |

### What the prototype does not have

- Signer kinds: none missing. WebAuthn signers (feature 001, RFC 0003 section
  10.9) and delegated signers with SEP-53 login (feature 002, section 10.10)
  were added on 2026-11-09.
- Operator surface: the dashboard UI and an operator client package. Operator
  login, account listing and pause were added in feature 006 (RFC 0003 section
  10.14).
- Client: the Stellar TypeScript client is built (feature 003, `packages/stellar-client`), with cross-tab ordering tested in Chromium. The EVM client now takes the same cross-tab lock and throws `session_changed` for the app to recover.
- Limits and lifecycle: pagination (Q3). Rate limits (LIM-17) and the
  background sweep (LIFE-6) were added in feature 005 (RFC 0003 section 10.13).
- Network checks: none missing. The hourly identity recheck (NET-6), the
  `maxEntryTTL` startup check (NET-14) and `degraded` health were added in
  feature 004 (RFC 0003 section 10.12).
- Platform: infrastructure (Terraform, a deployed environment) and testnet runs in CI. Postgres TLS, metrics, request timeouts, graceful shutdown and the image were added in feature 007 (RFC 0003 section 10.15).
- Acceptance scenarios: a testnet run (the runner lists the passkey and
  delegated scenarios and those that deploy their own accounts, and has never
  run), the smoke example (SC-7) and latency
  measurement (SC-6). Every step of AS-1 to AS-24 has a named local test since
  feature 008 (RFC 0003 section 10.16), which also fixed two defects the
  scenarios exposed (`stellar_session_network_mismatch` was never returned;
  `/status` listed families without networks).
- Error mapping: error codes per HTTP status in OpenAPI.
- EVM adapter: the shortcuts listed in section 5.

### Interface (Decision 1b)

Recommend accepting the core-plus-network-crates design. Evidence:

- Two families run through one set of generic handlers, stores and tables, and
  one OpenAPI builder. No family name appears in core outside a cookie unit
  test.
- The EVM adapter needed two small interface changes (stored settings into
  `admit`, the request into `register`) and no special cases.
- One deviation from RFC 3.3 should go back into the RFC: admission is one
  network call, because Stellar's create checks interleave chain reads and
  membership.

### Repository (Decision 1c)

The prototype does not separate D from F on technical grounds (section 4).
Recommend deciding on ownership and visibility (Q5, Q12), and recording that the
copies need an owner for cross-product security fixes in either layout.

### Keep the code

Recommend keeping the prototype as the base for Phase 0, not rewriting it:

- the Stellar and core code is structured as production code and tested
  against the spec's vectors;
- the shortcuts are listed and individually fixable;
- the EVM adapter can be the starting point for phase 2, but it is unreviewed
  and labeled throwaway.

All of it needs the second-reviewer pass before anything ships.

### Revised estimates

Provisional, for one engineer driving AI-assisted implementation plus a second
reviewer about one day a week. The gate went much faster than its box, so
writing code is not the constraint; review, the spec decisions (Q1, Q3) and
testnet are.

| Phase | RFC rev 3 | Revised | What remains |
|---|---|---|---|
| Core to production | 2.5 to 3.5 weeks | 1.5 to 2.5 weeks | operator login, pause API, rate limits, sweep, pagination (Q3), TLS, metrics, CI, deployment |
| Stellar | 6.5 to 7 weeks | 4 to 5.5 weeks | WebAuthn, delegated, SEP-53, TypeScript client, the remaining acceptance scenarios, testnet, review rounds |
| EVM port | after Stellar | 1 to 1.5 weeks | the adapter shortcuts, client package, cutover (RFC 9.2) |
