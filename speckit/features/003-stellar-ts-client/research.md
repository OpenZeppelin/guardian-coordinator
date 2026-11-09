# Research: Stellar TypeScript client

Decisions for feature 003. Each has a decision, its rationale and the
alternatives considered. Source requirements are CLIENT-1 to CLIENT-14 of the
Accounts UI Stellar spec (commit `9f0d4561`) and RFC 0003 §4.3.

## R1. Shared core: a private workspace package bundled into each client

**Decision**: Add `packages/client-core` (`@openzeppelin/guardian-coordinator-client-core`,
private, never published, a `devDependency` of each client, with `exports` and
`types` pointing at `src/index.ts` so typecheck and vitest need no core build). It holds the request function (fetch, `credentials:
'include'`, timeout, JSON parse), the cookie jar, the error-body parser, the
code normalizer, the client error base and the per-name lock. Make the repo an
npm workspace (root `package.json` with `workspaces: ["packages/*"]`, one root
`package-lock.json`). Each client builds with `tsup` (esbuild plus bundled
declarations) and bundles the core (`noExternal`), so the built `dist` of each
client has no runtime dependency on the core or on the other client
(CLIENT-1). Declarations are bundled too (tsup `dts: { resolve: [core name] }`),
and a test fails if any file in `dist` names the core package. The EVM
client's `tsconfig.json` drops `rootDir: "src"`; its `files` keeps shipping `src`
for now, which imports the core by name, so `files` becomes `["dist"]` in both
clients.

**Rationale**: FR-010 asks for one shared module, not copies. A private package
cannot be a runtime dependency of a package that will be published, so it is
bundled. `tsc` alone cannot emit a package whose sources live outside its
`rootDir` without leaking the core's path into `dist`.

**Alternatives**: a shared source directory compiled by each package's `tsc`
(breaks `rootDir`, or needs path aliases that `tsc` does not rewrite); a
published core package (one more package to version and release, rejected as
too early, same reasoning as the team discussion on shared components);
copying the code (forbidden by FR-010).

## R2. Error classes: one shared constructor helper, two named classes per package

**Decision**: The core exports `parseErrorBody(status, statusText, body,
normalize)` returning `{status, statusText, code, rawCode, message, meta,
body}`, and `ClientErrorCode`. The Stellar package defines
`GuardianStellarHttpError` and `GuardianStellarClientError`; the EVM package
keeps `CoordinatorHttpError` and `CoordinatorClientError`. The request function
takes two factories (`httpError`, `clientError`) so every error thrown by a
package is that package's class. No class is shared, so `instanceof` never
crosses packages.

**Rationale**: CLIENT-2 fixes the Stellar names; the EVM package's names and
behavior must not change (FR-010, SC-004). Factories keep the request code
shared without a shared class hierarchy.

**Alternatives**: a shared base class both extend (makes `instanceof
CoreHttpError` true for both packages' errors, a hidden coupling the app could
start relying on).

## R3. No retry in the shared request code

**Decision**: The core request function never retries. The EVM client keeps its
own `session_changed` re-login in `CoordinatorEvmClient.login` (unchanged). The
Stellar `login` throws `session_changed` (CLIENT-10).

**Rationale**: Clarification 1 and CLIENT-10.

## R4. Sync SHA-256 from `@noble/hashes`

**Decision**: The one runtime dependency is `@noble/hashes` (`sha256`), pinned
exactly.

**Rationale**: CLIENT-2 declares `sep53MessageHash`, `webauthnSessionChallenge`,
`buildStellarSessionMessage` (via the message) and `computeStellarProposalId` as
synchronous. Web Crypto's `subtle.digest` is async only. `@noble/hashes` is
audited, has no dependencies, and runs in browsers and Node.

**Alternatives**: `node:crypto` (not in browsers); a hand-written SHA-256 (no
reason to own it); making helpers async (contradicts CLIENT-2).

## R5. Strkeys, XDR and DER written in the package, no Stellar SDK

**Decision**: The package implements:
- strkey decode and encode for `G` and `C` (RFC 4648 base32, version byte,
  CRC16-XModem, canonical form check), used by `stellarAccountId`,
  `stellarSignerId` and request validation;
- the one XDR value it builds, `WebAuthnSigData` (§7.9): an `ScVal` map with the
  symbol keys `authenticator_data`, `client_data`, `signature` in that order and
  `ScVal` bytes values;
- DER ECDSA parsing (strict: one `SEQUENCE` of two positive minimal `INTEGER`s,
  no trailing bytes) and low-S normalization with the P-256 order `n` as a
  `bigint`.

`@stellar/stellar-sdk` is a dev dependency used only by tests to build real
transactions (R9). A test asserts that `dependencies` names only
`@noble/hashes`.

**Rationale**: CLIENT-1 says SHOULD NOT depend on the Stellar SDK at runtime, and
the API exposes no SDK objects. The three encodings are small and fully covered
by vectors and fixed cases.

**Alternatives**: `@stellar/stellar-base` as a runtime dependency (against the
CLIENT-1 SHOULD, and Accounts UI runs two SDK majors).

## R6. Cross-tab ordering: Web Locks around verify and logout only

**Decision**: The core exports `withLock(name, fn)`. Where
`globalThis.navigator?.locks?.request` exists it uses
`navigator.locks.request(name, {mode: 'exclusive'}, fn)`; otherwise an
in-process promise chain per name. The Stellar package uses the name
`guardian-coordinator:stellar:<network>` and takes the lock only around the
verify request and the logout request (FR-008). The challenge fetch and the
signer call run outside it. The EVM client does not adopt the lock in this
feature (its behavior must not change); adopting it is listed as a follow-up
next to the session_changed alignment.

**Rationale**: RFC 0003 §4.3 serializes verify and logout per family and
network; holding the lock across a signer prompt would block every other tab
while a user decides.

**Alternatives**: `BroadcastChannel` coordination (more code, weaker
guarantees); locking the whole login (blocks tabs on prompts).

## R7. Error code list from the coordinator's Stellar OpenAPI document

**Decision**: `GUARDIAN_STELLAR_ERROR_CODES` lists the codes the coordinator's
Stellar family can return. The test reads the error code enum of
`docs/openapi/openapi-stellar.json`, applies the normalizer, and requires set
equality with the list minus `account_released`, as the EVM test does with
`openapi-evm.json`. The normalizer maps `GUARDIAN_ACCOUNT_PAUSED` to
`account_paused` and `GUARDIAN_ACCOUNT_RELEASED` to `account_released`
(CLIENT-8). `account_released` is the one extra: CLIENT-8 requires every Table
4-3 code, and the coordinator never emits it (it has no release state); the
README says so. A second test checks that every error code the vector file uses
is in the list.

**Rationale**: Constitution IV ("checked against every client package in CI")
and spec US4 scenario 1. The OpenAPI document is generated from the registry and
already checked by `gen-openapi --check`.

## R8. Vector bookkeeping: a Rust list of cases run by the client

**Decision**: In `crates/stellar/tests/vectors.rs`, add
`RUN_IN_CLIENT: &[(&str, &str, &str)]` of (id prefix, `include_str!` of the TS
test file, test name). `signin/client-` moves from `NOT_RUN` to `RUN_IN_CLIENT`
with source `packages/stellar-client/test/vectors.test.ts` and test name
`client challenge checks`. `every_case_runs_or_is_listed_as_not_run` counts
these as handled and asserts the test name is present in the source, the same
drift guard `RUN_ELSEWHERE` uses. The 33 submission-helper cases keep their
three existing `NOT_RUN` entries, each reason reworded to say the app does it.
The not-run total drops from 49 to 38.

**Rationale**: SC-007 and the existing coverage design: a case is either run by
named code that exists or listed with a reason.

## R9. Helper coverage

| Helper | Evidence |
|---|---|
| strkey code (R5) | `strkeys/` 25 cases (valid decode, version byte, payload; every refusal) |
| `stellarAccountId` | `account_ids/` 3 `derive` cases; the 11 `parse` cases check request validation of a full account id (the ones needing configured networks are server-only and asserted out by id) |
| `stellarSignerId` | `signers/` 27 `signer_xdr` cases: the test decodes `input.signer_xdr` with the dev-only SDK into a verifier and key data or a delegated address, then compares `expected.signer_id`; the 23 `signer_id_local` cases check the form validation |
| `computeStellarProposalId` | `proposal_ids/` 5 cases (preimage and id) |
| `buildStellarSessionMessage` | `signin/message-*` 5 cases (bytes, length, SHA-256) and `signin/client-valid` |
| `sep53MessageHash` | `signin/message-*` 5 and `signin/sep53-vector-*` 2 |
| `webauthnSessionChallenge` | `signin/message-*` 5 (`webauthn_challenge_bytes`) |
| `encodeWebAuthnSigData` | `signatures/webauthn-*` cases with `input.value_components`: encoding the three components must give exactly `input.request.signature.value`; the four malformed-by-design cases (`webauthn-extra-map-key`, `webauthn-key-order`, `webauthn-63-byte-signature`, `webauthn-sig-data-over-4096`) are excluded by id, because their `check` is null |
| `compactP256Signature` | fixed cases: low S, high S, 31- and 33-byte integers, malformed DER (bad tag, long form length, trailing bytes, negative or non-minimal integer); and real browser DER in the passkey browser test |
| CLIENT-4 request checks | `create_requests/` 27 cases (data-model) |

Every exclusion is by explicit case id with a reason in the test, never a
silent skip.

## R10. Node integration tests against the local network

**Decision**: `scripts/test-stellar-client.sh`, modeled on
`scripts/test-evm-client.sh`: start the local Stellar fixture
(`scripts/stellar-local.sh`), Postgres, and the coordinator with the Stellar
config, then run `vitest` with `COORDINATOR_URL` set. The fixture gains one
account, `STELLAR_LOCAL_MIXED_ACCOUNT`, with signers A (Ed25519), the passkey P
and `Delegated(wallet)`, so one proposal can collect all three kinds (SC-001).
Tests build the transfer, simulate it, and compute the auth digest with
`@stellar/stellar-sdk` (dev only), the way the app would. The mixed account
is funded from the native SAC like the other accounts in the fixture's funding
loop, or simulating the transfer fails. `@stellar/stellar-sdk` is pinned exactly
to a release that supports protocol 29 (the quickstart image) and decodes the
XDR the coordinator's `stellar-xdr` 28 emits; the test-only digest code is also
checked against the 12 `auth_digests/` vectors so a skew shows up offline. The
ed25519 and passkey keys are the fixed test keys of `crates/server/tests/common`; the wallet
secret comes from `target/stellar-local.env` and is never printed.

The bundle is checked for shape (three signatures, `delegatedAuthEntryXdr` set
for the wallet, `authPayloadValue` bytes); on-chain execution stays with the
Rust e2e suite.

## R11. Real-browser tests with Playwright and Chromium

**Decision**: Playwright (`@playwright/test`, Chromium only) under
`packages/stellar-client/browser/`. The test page and its bundle (built by
esbuild from `browser/page.ts`) are served by `page.route` at
`http://localhost:<coordinator port>/__client-test/`, so the page and the API
share one origin and the real `HttpOnly` cookie applies with no CORS (the
coordinator sends no CORS headers). The coordinator runs with
`GUARDIAN_INSECURE_COOKIES=true`, as in the EVM client tests.

- Cross-tab (US3): two pages in one browser context, each logging in a
  different Ed25519 signer of the same network at the same moment, 20 runs;
  then the logout-during-login case, checked through which signers' calls
  succeed. A third case disables `navigator.locks` with an init script and runs
  two concurrent logins in one page, which the in-process fallback orders
  (two tabs share no in-process chain, so cross-tab ordering is not claimed
  there). Unit tests of the fallback stub `navigator.locks` away, because Node
  22+ provides it. The page signs Ed25519 with Web Crypto (`Ed25519` is in
  Chromium), so the page bundle needs no signing library.
- Passkey (US5): a CDP virtual authenticator (`WebAuthn.enable`,
  `WebAuthn.addVirtualAuthenticator` with `ctap2`, internal transport,
  `hasUserVerification`, `isUserVerified` and `automaticPresenceSimulation` all
  true, because the coordinator requires the UP and UV flags) and `WebAuthn.addCredential` importing the PKCS#8 form of the
  fixed passkey key, `rpId: 'localhost'`. The page builds the signer from
  `webauthnSessionChallenge`, `navigator.credentials.get`,
  `compactP256Signature` and `encodeWebAuthnSigData`, logs in, then approves a
  proposal the Node side created.

`localhost` is used, not `127.0.0.1`, because a WebAuthn RP ID cannot be an IP
address.

**Alternatives**: WebdriverIO (heavier setup), Puppeteer (no test runner,
fewer assertions), a static server plus CORS on the coordinator (a server change
this feature does not need).

## R12. CI

**Decision**:
- The `typescript` job runs at the repo root: `npm ci`, then typecheck, build
  and unit tests for all three packages (`npm run -ws ...`).
- The `networks` job's `npm ci` step moves to the root and its cache key to the
  root lockfile (today it installs in `packages/evm-client`).
- The `networks` job adds `scripts/test-stellar-client.sh` after
  `test-evm-client.sh`, installs Chromium with `npx playwright install
  --with-deps chromium`, and runs the browser tests in the same script.
- Node caching uses the root lockfile.

**Rationale**: the network job already brings up the local Stellar network;
browser tests need the coordinator, so they go there.
