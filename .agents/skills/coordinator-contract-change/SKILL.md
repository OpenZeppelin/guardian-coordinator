---
name: coordinator-contract-change
description: Change the coordinator's wire contract completely - an HTTP route, request or response field, error code, status code, cookie or /status block - across server, OpenAPI documents, both TypeScript clients, tests, qualification and the client-facing docs. Use when a diff changes what a client sends or receives, when adding an endpoint or error code, or when asked whether a change is breaking for clients.
---

# Coordinator contract change

The contract is what a client sees: paths, methods, bodies, status codes,
error `code`s and `meta`, cookies and `GET /status`. Clients are the Accounts
UI (through `packages/stellar-client` and `packages/evm-client`) and
Guardian's dashboard (operator API). A change is done only when every layer
below agrees.

## 1. Decide what kind of change it is

- **Additive** (a new optional field, a new route): no client breaks.
- **Breaking** (a removed or renamed field, a new required field, a changed
  status or error code, a stricter validation): clients break until updated.
- **Spec-relevant**: anything the Stellar requirements spec or Guardian's
  current API defines. Compare with `docs/DESIGN.md` (Deviations from the
  Stellar requirements spec) and the EVM client README (differences from
  Guardian's EVM API).

A breaking or spec-relevant change needs agreement: say so before
implementing, and record it in step 5.

## 2. Server

- Handlers and routes live in `crates/core/src/{auth,proposals,operator}/`,
  family request and response types in `crates/stellar/src/` and
  `crates/evm/src/`, shared types in `crates/network-api/`.
- A new error code goes into the family's error type and its
  `Network::ERROR_CODES`, or into `COMMON_ERROR_CODES` in
  `crates/network-api/src/error.rs`.
- Every non-2xx answer keeps the `{code, message, meta}` envelope.
- `GET /status`: `crates/core/src/status.rs`, and a family's block comes from
  its `Family::status_json`.

## 3. Generated documents and clients

1. Regenerate OpenAPI: `cargo run -q -p coordinator-server --bin gen-openapi`,
   and commit `docs/openapi/*.json`. CI fails while they are stale.
2. Update `packages/stellar-client` and/or `packages/evm-client`: types, the
   request or parse code, and `src/errors.ts` for error codes. Code shared by
   both goes in `packages/client-core`.
3. Each client's README is checked against its exports (`readme.test.ts`);
   update it for a changed method.

## 4. Tests

- An end-to-end test in `crates/server/tests/` for the new behavior,
  including its error path. A Stellar acceptance step renamed or moved must
  be updated in `acceptance_map.rs`.
- Client unit tests: `src/*.test.ts` in the client, or its `test/` directory
  (`packages/stellar-client/test/`).
- When the change affects a business rule, a qualification scenario in
  `qualification/manifest/scenarios.toml` with its action in
  `qualification/driver/src/actions/`, and, if a control patch no longer
  applies, the patch under `qualification/controls/`.

## 5. Docs

- `CHANGELOG.md`: an entry under `Unreleased` in the right section (Server,
  Stellar client, EVM client), marked **Breaking** when it is.
- The client package READMEs when clients use the change.
- `docs/DESIGN.md`: a row in Deviations when the change departs from the
  Stellar requirements spec, and the mark in
  `crates/server/tests/acceptance_map.rs`.
- `docs/TROUBLESHOOTING.md` for a new error code a client or operator will
  see; `docs/CONFIGURATION.md` for a new setting.

## 6. Validate

Use `coordinator-validation-matrix`: at least the OpenAPI check,
`scripts/test-e2e.sh`, the TypeScript client checks and the client scripts
against a server (`scripts/test-stellar-client.sh`,
`scripts/test-evm-client.sh`).

## Output

What changed in each layer, whether it is breaking, the agreement row added,
and the checks run.
