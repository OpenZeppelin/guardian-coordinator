# Implementation Plan: Stellar TypeScript client

**Branch**: `003-stellar-ts-client` | **Date**: 2026-11-09 | **Spec**: [spec.md](spec.md)
**Input**: Feature specification from `speckit/features/003-stellar-ts-client/spec.md`

## Summary

A new package, `packages/stellar-client`, implements the CLIENT-2 API for the
coordinator's Stellar family:
- `GuardianStellarClient` with login per CLIENT-6, the proposal operations, and
  request and response validation;
- the eight byte-exact helpers;
- verify and logout serialized across tabs with Web Locks.

The request, cookie, error-parsing and lock code moves into a private shared
package, `packages/client-core`, that both clients bundle. The EVM client keeps
its names and behavior.

Evidence:
- vectors (the 11 `signin/client-` cases leave the coordinator's not-run list);
- Node integration tests against the local Stellar network, with an Ed25519
  proposer and passkey and wallet approvers;
- Chromium tests for cross-tab ordering and a virtual-authenticator passkey.

The server does not change, apart from the vector bookkeeping and one fixture
account.

## Technical Context

**Language/Version**: TypeScript 5.7 (ES2022, ESM), Node 20+ (CI runs Node 24); Rust 1.98.1 for the vector bookkeeping only
**Primary Dependencies**: runtime `@noble/hashes` only; dev `tsup`, `vitest`, `@playwright/test`, `esbuild`, `@stellar/stellar-sdk` (tests only)
**Storage**: none in the package; the Node cookie jar is in memory
**Testing**: `vitest` limited to `test/**` (unit and vectors; Playwright specs live in `browser/` and run only under Playwright), `scripts/test-stellar-client.sh` (Node integration plus Playwright on Chromium against the local network), `cargo test` (bookkeeping)
**Target Platform**: browsers with `fetch` (Chromium tested), Node 20+
**Project Type**: library (npm workspace of three packages)
**Performance Goals**: none beyond the coordinator's; the lock adds no request
**Constraints**: CLIENT-1 (ESM, no `viem`, no runtime Stellar SDK, plain types); CLIENT-10 (no retry); no logging of messages, proofs or cookies
**Scale/Scope**: about 1,500 lines of source and 1,500 of tests; three packages; one script; CI changes in two jobs

## Constitution Check

| Principle | Status |
|---|---|
| I. Product Boundary | Pass. The package builds no transaction; it sends what the app built. Test code uses the Stellar SDK to build transfers as an app would. |
| II. Network Isolation | Pass. Stellar logic stays in the Stellar package; the core holds only family-neutral HTTP, cookie, error and lock code. |
| III. Explicit Lifecycles | Not affected. No implicit fallback: the lock fallback is documented and tested, and there is no retry. |
| IV. Stable Boundary Errors | Pass. The code list is checked against the generated Stellar OpenAPI document in CI (R7). |
| V. Contract Propagation | Pass. No server contract change. The new package is the propagation of the existing Stellar contract to a client. |
| VI. Evidence-Driven Delivery | Pass. Byte logic checked against the family vectors in the client package, local-network scenarios in CI, and browser tests. |

The post-design check is the same; no violations, so Complexity Tracking is
empty.

## Project Structure

### Documentation (this feature)

```text
speckit/features/003-stellar-ts-client/
├── spec.md
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/stellar-client-api.md
├── checklists/requirements.md
└── tasks.md            (next step)
```

### Source Code (repository root)

```text
package.json                    npm workspace root (private), scripts run -ws
package-lock.json               single lockfile (replaces packages/evm-client/package-lock.json)
packages/
├── client-core/                private, bundled, never published
│   └── src/ request.ts cookies.ts errors.ts lock.ts index.ts (+ *.test.ts)
├── evm-client/                 imports the core; public names unchanged; builds with tsup
│   └── src/ client.ts errors.ts ...
└── stellar-client/
    ├── package.json            @openzeppelin/guardian-coordinator-stellar-client
    ├── README.md               CLIENT-14
    ├── src/
    │   ├── index.ts            exports of CLIENT-2 and CLIENT-3 only
    │   ├── client.ts           GuardianStellarClient
    │   ├── errors.ts           GuardianStellarHttpError, GuardianStellarClientError, codes
    │   ├── types.ts            CLIENT-3 types
    │   ├── validate.ts         CLIENT-4 / CLIENT-5 checks
    │   ├── parse.ts            response parsers (camelCase)
    │   ├── strkey.ts           base32 + CRC16 G/C strkeys
    │   ├── ids.ts              stellarAccountId, stellarSignerId, computeStellarProposalId
    │   ├── session.ts          buildStellarSessionMessage, sep53MessageHash, webauthnSessionChallenge
    │   └── webauthn.ts         encodeWebAuthnSigData, compactP256Signature
    ├── test/
    │   ├── vectors.test.ts     vector cases incl. "client challenge checks"
    │   ├── client.test.ts      mocked-fetch behavior (CLIENT-4..12)
    │   ├── der.test.ts         compactP256Signature fixed cases
    │   └── integration.test.ts local network (skipped without COORDINATOR_URL)
    └── browser/
        ├── playwright.config.ts
        ├── page.ts             bundled into the test page
        ├── cross-tab.spec.ts
        └── passkey.spec.ts
crates/stellar/tests/vectors.rs  RUN_IN_CLIENT; NOT_RUN reasons reworded
scripts/stellar-local.sh         + STELLAR_LOCAL_MIXED_ACCOUNT
scripts/test-stellar-client.sh   local network + coordinator + vitest + Playwright
.github/workflows/ci.yml         typescript job at root; networks job runs the new script
docs: README.md, GATE0.md, docs/rfcs/0003-summary.md (coverage), docs/contract-changes.md (client row)
```

**Structure Decision**: npm workspace with three packages (R1). The Stellar
package mirrors the EVM package's layout so reviewers find the same files in
the same places.

## Phases (for tasks)

1. **Workspace and core**: root workspace; extract the core from the EVM client;
   EVM client builds with tsup and its 12 tests pass (SC-004).
2. **Helpers (US4)**: strkey, ids, session message, WebAuthn encoders, DER;
   vector and fixed-case tests.
3. **Client (US1, US2)**: validation, parsers, login per CLIENT-6, operations,
   errors; mocked-fetch tests; the `signin/client-` vector test; Rust
   bookkeeping moves the 11 cases.
4. **Ordering (US3)**: `withLock` around verify and logout; unit tests for the
   in-process fallback.
5. **Local network (US1, US2)**: fixture account, script, Node integration test.
6. **Browser (US3, US5)**: Playwright config, page bundle, cross-tab and passkey
   specs.
7. **CI, README, docs**: jobs, README with the recovery sequence and lock
   fallback, coverage numbers (373 to 384 of 422), follow-ups (EVM lock and
   session_changed alignment).

## Risks

- **Virtual authenticator details**: client data JSON from Chromium includes
  `crossOrigin` and may include other members; the coordinator accepts extra
  members (feature 001 R-notes), so this is the right real-world check, not a
  risk to work around.
- **Workspace migration**: CI cache paths and the EVM lockfile move; done in
  phase 1 and checked by the existing EVM CI steps before any Stellar code.
- **`SameSite=Strict` cookie in the browser tests**: same-origin serving (R11)
  keeps it applicable.

## Complexity Tracking

None.
