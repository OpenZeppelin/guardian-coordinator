# Feature Specification: Stellar acceptance scenarios on the local profile

**Feature Branch**: `008-stellar-acceptance-scenarios`
**Created**: 2026-11-12
**Status**: Draft
**Input**: User description: "Check where we are with Stellar support per the specs and implement what is left."

**Source requirements**: Accounts UI `GUARDIAN_STELLAR_REQUIREMENTS_SPEC.md`
(private repository, commit `9f0d4561`): §9.1 (environments), §9.2 (AS-1 to
AS-24), §9.3 (SC-1, SC-4), STATUS-2, SCOPE-2, CHAIN-11 and Table 6-2; RFC 0003
§10.3 ("Stellar launch requires the revised acceptance scenarios on a local
chain").

## Context

Features 001 to 007 built every requirement group of the Stellar spec. What is
missing is the evidence SC-1 asks for: every scenario of §9.2 passing on the
local profile in CI.

- No test names the scenario it covers, so nothing fails when a scenario has no
  test.
- These scenarios have no local end-to-end test: AS-1.2, AS-2.3, AS-5.1, AS-6.2,
  AS-6.3, AS-10, AS-12, AS-13, AS-15.1, AS-16, AS-17.2, AS-18, AS-20, AS-22
  (create and list), and AS-24.2 to AS-24.6. Several are covered by vectors or
  Postgres tests, which is not what SC-1 asks for.
- AS-1.2 is a conformance gap, not only a missing test: `/status` lists
  `domains.stellar` (and `domains.evm`) even when no network of that family is
  configured (STATUS-2 says it MUST NOT).
- SC-4 (SHOULD): no test counts RPC round trips against Table 6-2.

Out of scope: running the testnet profile (the runner needs a funded
source-account secret and has never run; the new tests that deploy their own
accounts are added to it, unverified), the smoke example (SC-7), latency
measurement (SC-6), list pagination (out of scope in the Stellar spec §11;
RFC Q3 is undecided).

## User Scenarios & Testing *(mandatory)*

### User Story 1 - Every acceptance scenario has a named local test (Priority: P1)

A reviewer opens one table and sees, for each of the 59 numbered steps of
AS-1 to AS-24, the test that covers it. A step without a test, or a table row
that names a test that no longer exists, fails `cargo test`.

**Independent Test**: remove a row or rename a test; the map test fails.

**Acceptance Scenarios**:

1. **Given** the map, **When** `cargo test --workspace` runs, **Then** it
   checks that every step AS-1.1 to AS-24.6 has at least one row and that each
   row's test function exists in the file it names.
2. **Given** a step covered by the TypeScript client (AS-5.3), **Then** its row
   names the client test file and test title.

### User Story 2 - The missing scenarios run against the local network (Priority: P1)

Each scenario listed in Context runs through HTTP against the server, Postgres
and the local Stellar network, with the outcome the spec states.

**Independent Test**: `scripts/test-e2e.sh` (the tests are in
`crates/server/tests/stellar_acceptance.rs`).

**Acceptance Scenarios**: the scenario text of §9.2 for each step. Where the
coordinator deliberately differs from the spec, the test asserts the
coordinator's behavior and the map row says so:

- `stellar_session_signer_limit` stays the Stellar code (RFC Q16 undecided).
- A stale token on verify answers `session_changed` (RFC Q1); AS-24.1's
  "previous token fails with `authentication_failed`" holds for every other
  operation and is what the test checks.

### User Story 3 - A deployment without Stellar networks does not list the domain (Priority: P2)

**Acceptance Scenarios**:

1. **Given** no Stellar network is configured, **When** a client reads
   `/status`, **Then** the response has no `domains.stellar` (AS-1.2,
   STATUS-2). The same holds for `domains.evm` with no EVM chain.

### User Story 4 - RPC round trips stay within Table 6-2 (Priority: P3)

**Acceptance Scenarios**:

1. **Given** a counting RPC proxy, **When** each operation runs once, **Then**
   its RPC calls (not counting `getNetwork`) are within Table 6-2, except the
   recorded deviation of feature 002 (the delegated chain read is a separate
   call at create).

## Requirements *(mandatory)*

- **FR-001**: A scenario map MUST list every step of AS-1 to AS-24 with the
  test that covers it, and a test MUST fail when a step has no row or a row
  names a missing test.
- **FR-002**: Each scenario listed in Context MUST have a local end-to-end test
  that asserts the spec's outcome.
- **FR-003**: Scenarios that change chain state (AS-10, AS-12, AS-13) MUST use
  an account the test deploys itself and a source account the test funds
  itself, so that they can run in parallel and be repeated on one fixture.
- **FR-004**: `/status` MUST omit a family from `domains` when that family has
  no configured network.
- **FR-005**: A test MUST count RPC calls per operation and compare them with
  Table 6-2.
- **FR-006**: The nested-transfer test contract MUST be the Accounts UI
  artifact, byte for byte (SHA-256 `d0410591…3241`), recorded in
  `PROVENANCE.md`.

## Success Criteria *(mandatory)*

- **SC-001**: `scripts/test-e2e.sh` passes with the new tests, three times in a
  row on one local network (the fixture accounts are redeployed each time; the
  chain keeps its state).
- **SC-002**: The map test passes and fails when one row is removed (checked
  once by hand).
- **SC-003**: Every defect a new scenario test exposes is fixed with the test
  as its regression test, or recorded as a deviation with a reason.
