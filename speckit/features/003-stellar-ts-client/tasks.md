---
description: "Task list for the Stellar TypeScript client"
---

# Tasks: Stellar TypeScript client

**Input**: `speckit/features/003-stellar-ts-client/` (spec.md FR-001 to FR-013, SC-001 to SC-007; plan.md; research.md R1 to R12; data-model.md; contracts/stellar-client-api.md; quickstart.md)

**Tests**: required. The spec makes vectors, mocked-fetch tests, the local-network flow and the browser runs the acceptance evidence (FR-009, FR-013, constitution VI). Each phase writes its tests first and sees them fail.

**Paths**: repository root is `/Users/zeljkomarkovic/Documents/Projects/guardian-coordinator`. Source spec (private, never copied into the repo beyond identifiers): `/private/tmp/claude-501/-Users-zeljkomarkovic-Documents-Projects-guardian/80f06bf0-f95c-4ca1-b8bf-6e1805958b09/scratchpad/stellar/spec.md`. Vectors: `crates/stellar/tests/vectors/guardian-stellar-test-vectors.json`.

**Rules**: no server contract change (if one becomes necessary, stop and follow the contract-change workflow). No secrets printed or written outside `target/stellar-local.env`. Every vector exclusion is by case id with a reason.

## Format: `[ID] [P?] [Story] Description`

---

## Phase 1: Setup (workspace)

- [x] T001 Create the root `package.json` (private, `workspaces: ["packages/*"]`, `engines.node >=20`, scripts `typecheck`, `build`, `test` that run `-ws`). Move `packages/evm-client/package-lock.json` to a root `package-lock.json` (`npm install` at the root). Confirm `npm run -w packages/evm-client test` still gives 10 passed and 2 skipped
- [x] T002 Update `.github/workflows/ci.yml` (R12):
  - the `typescript` job runs at the root: `npm ci`, `npm run typecheck`, `npm run build`, `npm test`; cache on `package-lock.json`;
  - the `networks` job's install step runs `npm ci` at the root, with the cache on the root lockfile.
  Run `actionlint`
- [x] T003 Update `scripts/test-evm-client.sh` so it runs vitest through the workspace (`npm run -w packages/evm-client test -- …` or `npx vitest` in the package after a root install); check that the integration tests pass against Anvil

---

## Phase 2: Foundational (shared core, EVM client unchanged)

- [x] T004 Create `packages/client-core` (R1): `package.json` (private, `exports` and `types` pointing at `src/index.ts`), `tsconfig.json`, `vitest` limited to `src/**/*.test.ts`
- [x] T005 [P] Write the core tests first in `packages/client-core/src/*.test.ts`:
  - `request`: `credentials: 'include'`, JSON body and content type, the cookie header from the jar, timeout gives the `timeout` client error from the factory, a fetch rejection gives `network_error`, non-JSON 2xx gives `invalid_response`, non-2xx calls the HTTP error factory with status, status text and body, and exactly one fetch call per request (no retry);
  - `cookies`: set, replace, clear on empty value and on `Max-Age=0` (any case), multiple `Set-Cookie` lines, the `getSetCookie` absent fallback;
  - `parseErrorBody`: code, raw code, message default, meta default `{}`, non-JSON body;
  - `withLock`: with `navigator.locks` stubbed away, two calls on one name run in order and calls on two names overlap; with a fake `navigator.locks.request`, the name and `exclusive` mode are passed; a throwing function releases the lock
- [x] T006 Implement `packages/client-core/src/{request,cookies,errors,lock,index}.ts` from the code in `packages/evm-client/src/client.ts` (`request`, `storeCookies`) and `errors.ts` (body parsing), with error factories as parameters (R2) and no retry (R3); T005 passes
- [x] T007 Port `packages/evm-client` to the core:
  - `client.ts` calls the core request with factories building `CoordinatorHttpError` and `CoordinatorClientError`; `login` keeps its own session_changed re-login;
  - `errors.ts` builds its fields with `parseErrorBody`; class names, fields and `normalizeErrorCode` unchanged;
  - build with tsup (ESM, `dts: { resolve: ['@openzeppelin/guardian-coordinator-client-core'] }`, core in `noExternal`); drop `rootDir` from `tsconfig.json`; `files: ["dist"]`; core as a `devDependency`.
  The 10 unit tests pass unchanged, and `scripts/test-evm-client.sh` passes the 2 integration tests (SC-004)
- [x] T008 Add `packages/evm-client/src/dist.test.ts` (skipped when `dist` is absent, run in CI after build): no file under `dist` contains the core package name, and `package.json` `dependencies` is empty

**Checkpoint**: EVM client green on the shared core; CI from T002 green.

---

## Phase 3: User Story 4 - Byte-exact helpers (P1)

**Goal**: the eight CLIENT-2 helpers and the strkey code produce the spec's bytes.
**Independent test**: `npm run -w packages/stellar-client test -- vectors der`.

- [x] T009 [US4] Scaffold `packages/stellar-client`: `package.json` (`@openzeppelin/guardian-coordinator-stellar-client`, private, ESM, `files: ["dist"]`, `dependencies: {"@noble/hashes": "<exact>"}`, dev deps tsup, vitest, typescript, `@stellar/stellar-sdk` pinned exactly (R10), `@playwright/test`, esbuild, the core), `tsconfig.json`, `tsup.config.ts` (as T007), `vitest.config.ts` with `include: ['test/**/*.test.ts']`
- [x] T010 [P] [US4] Write `packages/stellar-client/test/vectors.test.ts` helper sections first (R9), loading the vector file by path from the repo root:
  - `strkeys/` 25 cases;
  - `account_ids/` 3 `derive` cases through `stellarAccountId`;
  - `signers/` 27 `signer_xdr` cases (decode `input.signer_xdr` with the SDK, then `stellarSignerId`);
  - `proposal_ids/` 5 (preimage via an internal export, and id);
  - `signin/message-*` 5 (message bytes, length, SHA-256, `webauthn_challenge_bytes`, `sep53_hash`) and `signin/sep53-vector-*` 2;
  - `signatures/webauthn-*` with `value_components`, excluding by id the four malformed-by-design cases;
  - a final test that counts the cases each section ran, so a vector file change that drops cases fails
- [x] T011 [P] [US4] Write `packages/stellar-client/test/der.test.ts`: low S, high S (returns `r ‖ (n − s)`), 31- and 33-byte integers, and refusals (bad tag, long-form length, trailing bytes, negative integer, non-minimal integer, r or s zero or at least n) throwing `invalid_argument`
- [x] T012 [US4] Implement `src/strkey.ts` (base32, version bytes for G and C, CRC16-XModem, canonical form)
- [x] T013 [US4] Implement `src/ids.ts` (`stellarAccountId`, `stellarSignerId`, `computeStellarProposalId`) and `src/session.ts` (`buildStellarSessionMessage`, `sep53MessageHash`, `webauthnSessionChallenge`) with `@noble/hashes/sha256`
- [x] T014 [US4] Implement `src/webauthn.ts` (`encodeWebAuthnSigData` as the `ScVal` map of R5, `compactP256Signature` with strict DER and low-S); T010 and T011 pass

---

## Phase 4: User Story 1 - The app signs a user in (P1)

**Goal**: `login` per CLIENT-6, errors per CLIENT-8, the 11 client vectors.
**Independent test**: `vectors.test.ts` "client challenge checks" and `client.test.ts` login section.

- [x] T015 [US1] Implement `src/errors.ts`: `GUARDIAN_STELLAR_ERROR_CODES` (registry plus `account_released`, R7), normalizer (`GUARDIAN_ACCOUNT_PAUSED`, `GUARDIAN_ACCOUNT_RELEASED`), `GuardianStellarHttpError` and `GuardianStellarClientError` built on the core
- [x] T016 [P] [US1] Add to `test/vectors.test.ts` the test named `client challenge checks`: for each of the 11 `signin/client-` cases, a fetch stub returns `input.challenge`, the client uses `input.client_options`, and the test asserts `expected.client_error`, `expected.signer_called`, and for the valid case the SHA-256 of the message the signer received
- [x] T017 [P] [US1] Write `test/client.test.ts` login section first: constructor without `expectedDeploymentId` throws `invalid_argument`; `null` skips equality but keeps the NET-13 form check; `expectedNetworkPassphrase` mismatch; verify body exactly `{network, signer_id, nonce, proof: {kind, value}}`; a 63-byte Ed25519 proof throws `invalid_argument` without verify; verify responses naming another signer, another kind, or leaving the signer out of `signers` throw `invalid_response`; `session_changed` throws once with one verify call and no second signer call; `logout(network)` then `login` succeeds against the stub
- [x] T018 [US1] Implement `src/validate.ts` (network name, account id, signer id, hex, canonical base64, u32, int64 nonce per data-model) and `src/parse.ts` (challenge, session, status with `domains.stellar` optional and unknown members ignored)
- [x] T019 [US1] Implement `src/client.ts` constructor, `status`, `accountId`, `challenge`, `login`, `logout` (contract login sequence; verify and logout inside `withLock('guardian-coordinator:stellar:' + network)`; challenge and signer outside); T016 and T017 pass
- [x] T020 [US1] Rust bookkeeping in `crates/stellar/tests/vectors.rs` (R8): add `RUN_IN_CLIENT` with `("signin/client-", include_str!("../../../packages/stellar-client/test/vectors.test.ts"), "client challenge checks")`; count it as handled in `every_case_runs_or_is_listed_as_not_run` and assert the test name is in the source; remove `signin/client-` from `NOT_RUN`; reword the `auth_digests/`, `auth_payloads/` and `live/real-entry-` reasons to name them as app work. `cargo test -p coordinator-stellar --test vectors` passes

---

## Phase 5: User Story 2 - The app coordinates a proposal (P1)

**Goal**: every operation validated in and out.
**Independent test**: `client.test.ts` operations section, then T029.

- [x] T021 [P] [US2] Write `test/client.test.ts` operations section first:
  - each of `configure`, `createProposal`, `listProposals`, `getProposal`, `approveProposal`, `getExecutableProposal`, `cancelProposal` sends exactly the wire fields (an intercepting fetch checks the body keys and that no RPC URL, passphrase, signer list or proposer appears, SC-005) and parses the documented response;
  - `create_requests/` 27 cases: form refusals throw `invalid_argument` with zero fetch calls; accepted cases are sent unchanged;
  - response shape refusals: a missing field, a wrong type, non-canonical base64, a delegated bundle signature without `delegatedAuthEntryXdr` or with a non-empty `authPayloadValue`, a non-delegated one carrying it; `logout` and `cancel` require `{success: true}`;
  - error normalization: `GUARDIAN_ACCOUNT_PAUSED` gives `account_paused`, an unknown code gives `code: null` with `rawCode` kept, every field of CLIENT-8 is set;
  - `GUARDIAN_STELLAR_ERROR_CODES` equals the normalized enum of `docs/openapi/openapi-stellar.json` plus `account_released`, and contains every error code the vector file uses
- [x] T022 [US2] Implement the operations and their parsers in `src/client.ts` and `src/parse.ts` (`authPayloadValue` as `Uint8Array`); T021 passes
- [x] T023 [US2] Write `src/index.ts` exporting exactly the CLIENT-2 and CLIENT-3 names; add `test/exports.test.ts` comparing the export list to the CLIENT-2 list and checking `dependencies` is only `@noble/hashes`; add the `dist` check of T008 for this package

---

## Phase 6: User Story 3 - Browser tabs share sessions safely (P1, unit part)

- [x] T024 [US3] Add to `test/client.test.ts`: with `navigator.locks` stubbed away, two concurrent `login` calls on one network run their verify requests one after the other while the two signer calls overlap; logout and verify on one network are ordered; two networks do not block each other; with a fake `navigator.locks`, the lock name is `guardian-coordinator:stellar:<network>`

---

## Phase 7: Local network (US1, US2 evidence)

- [x] T025 Extend `scripts/stellar-local.sh`: `STELLAR_LOCAL_MIXED_ACCOUNT` with signers `External(ed25519, A)`, `External(webauthn, P)` and `Delegated(wallet)`, policies `{}`, funded in the native funding loop; add a read-back to `crates/stellar/tests/local_network.rs` `delegated_fixture_reads_back` (or a sibling test) for its rule 0; `scripts/test-stellar-local.sh` passes
- [x] T026 Write `scripts/test-stellar-client.sh` modeled on `scripts/test-evm-client.sh`: fixture, Postgres, coordinator with the Stellar config and `GUARDIAN_INSECURE_COOKIES=true` on `127.0.0.1`, then `vitest run test/integration.test.ts` with `COORDINATOR_URL=http://localhost:<port>` and the fixture env, then Playwright (T030, T031). No secret is echoed
- [x] T027 [P] Add `packages/stellar-client/test/support/` helpers: Ed25519 and P-256 test signers with the fixed keys of `crates/server/tests/common` (seed bytes as constants), a wallet signer from `STELLAR_LOCAL_WALLET_SECRET` using SEP-53, a transfer builder with `@stellar/stellar-sdk` (simulate, take the account's auth entry, compute the auth digest), and a delegated entry builder for the wallet; check the digest code against the 12 `auth_digests/` vectors in `vectors.test.ts`
- [x] T028 [US1] Write `test/integration.test.ts` (skipped without `COORDINATOR_URL`): `status` lists the local network; login with each of the three kinds on the mixed account gives the right `signerKind`; two signers in one client share a session
- [x] T029 [US2] In `test/integration.test.ts`: `configure` the mixed account; A creates a proposal; passkey and wallet approve; `listProposals` and `getProposal` show three signatures; `getExecutableProposal` returns three signatures with `delegatedAuthEntryXdr` only on the wallet's; a second proposal is cancelled and disappears (SC-001)

---

## Phase 8: User Stories 3 and 5 - Real browser (P1 / P2)

- [x] T030 [US3] Create `packages/stellar-client/browser/` (`playwright.config.ts`, Chromium only; `page.ts` bundled with esbuild into the test page; `serve.ts` that registers `page.route('http://localhost:<port>/__client-test/**')` to serve the page and bundle). Ed25519 signing in the page with Web Crypto
- [x] T031 [US3] Write `browser/cross-tab.spec.ts`:
  - two pages in one context log in signers A and B of one network at once, then both pages' authenticated calls for A and B succeed; repeated 20 times (SC-003);
  - one page logs out while the other logs in: afterwards either both signers' calls succeed in both pages or all return 401, never a mix;
  - with `navigator.locks` removed by an init script, two concurrent logins in one page both end in one session
- [x] T032 [US5] Write `browser/passkey.spec.ts`: CDP `WebAuthn.enable`, `addVirtualAuthenticator` (`ctap2`, internal, `hasResidentKey`, `hasUserVerification`, `isUserVerified`, `automaticPresenceSimulation`), `addCredential` with the PKCS#8 of the fixed passkey key and `rpId: 'localhost'`; the page logs in with a signer built from `webauthnSessionChallenge`, `navigator.credentials.get`, `compactP256Signature` and `encodeWebAuthnSigData` (session kind `webauthn`), then approves a proposal the Node side created on the mixed account, asserting with the auth digest as challenge (SC-006)
- [x] T033 Add the Stellar client step to the `networks` CI job: `npx playwright install --with-deps chromium` then `./scripts/test-stellar-client.sh`; failure logs include the coordinator log and the Playwright trace as an artifact (no secrets in either). Run `actionlint`

---

## Phase 9: Polish

- [x] T034 [P] Write `packages/stellar-client/README.md` (CLIENT-14): install, constructor, login per kind with signer interface examples, the `session_changed` recovery (`logout` then `login`, only that signer remains, logout without a signer id revokes all), cross-tab ordering and the no-Web-Locks limit, operations, errors and codes (`account_released` never emitted by the coordinator), what stays with the app (digest, AuthPayload, delegated entry). Add `test/readme.test.ts` that extracts identifiers used in the README code blocks and checks each is exported
- [x] T035 [P] Update docs: `README.md` (packages and test scripts), `GATE0.md`, `docs/rfcs/0003-summary.md` (vector coverage 384 of 422, client tests), `docs/contract-changes.md` (client row, no wire change), and record follow-ups (EVM client: adopt the lock, align session_changed with CLIENT-10)
- [x] T036 Full validation: `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, `gen-openapi --check`, `scripts/check-schema.sh`, `scripts/test-postgres.sh`, `scripts/test-stellar-local.sh`, `scripts/test-e2e.sh`, `scripts/test-evm-client.sh`, `scripts/test-stellar-client.sh`, root `npm run typecheck && npm run build && npm test`, TLA `check.sh`, `actionlint`; no em-dashes in changed files; mark tasks done

---

## Dependencies

- Phase 1 then Phase 2 (core) before any Stellar package task.
- US4 (Phase 3) before US1 (login needs the message and hash helpers).
- US1 before US2 (operations need sessions in integration); unit parts of US2 only need T018.
- US3 unit (T024) needs T019. Phase 7 needs Phases 3 to 6. Phase 8 needs T026 and T027.
- Polish last.

## Parallel examples

- T005 alongside T004 once the package exists; T010 and T011 together; T016 and T017 together; T021 alongside T022's parser work only after the test is in place; T034 and T035 together.

## Implementation strategy

MVP is Phases 1 to 5 (shared core, helpers, login and operations against stubs, vector bookkeeping). Then the local network and browser evidence, which the spec requires before the feature is done.
