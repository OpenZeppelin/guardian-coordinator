# Guardian Coordinator Constitution

**Version**: 1.0.0  
**Ratified**: 2026-10-22  
**Last Amended**: 2026-10-22

## Purpose

This constitution governs how feature work is specified, planned and delivered
in the Guardian Coordinator: a service that collects and verifies signatures for
smart-account proposals on several chain families, reads chain state, and never
writes to a chain. It is adapted from Guardian's constitution (Guardian
`speckit/constitution.md`, version 1.1.0) for a coordinator with no custody
role. The design it follows is Guardian RFC 0003.

## Principles

### I. Product Boundary

The coordinator MUST NOT build, sign or submit a transaction. It MAY simulate
only to read authorization state (for example Soroban view calls that read
context rules). It MUST treat client payloads and authorization entries as
opaque. It MUST NOT evaluate policies or whether collected signatures meet a
threshold, and MUST NOT report execution status: a proposal that is no longer
active is absent.

Rationale: clients construct and submit transactions and the chain enforces
authorization. The coordinator is trusted for availability and honest display,
never for authorization.

### II. Network Isolation

Family-specific cryptography, chain reads and finality rules MUST live in the
family's network crate. Shared handlers MUST NOT branch on the family to
implement them. Network crates MUST NOT depend on the core crate. A failure of
one network's RPC endpoints MUST NOT change another network's readiness or
behavior. Abstractions are added for families that are implemented, not for
hypothetical ones.

Rationale: the shared core stays small and every family is testable on its own.

### III. Explicit Lifecycles and Atomic Records

After creation, a proposal changes only by appended signatures or by deletion of
the whole proposal. Each state change MUST be a single atomic storage operation
with a documented unit (session join, challenge consume, create, approve,
delete, sweep). A failed or uncertain chain read MUST NOT delete, return or act
on a proposal. Features MUST NOT introduce implicit fallback paths or silent
rewrites. Deleted records leave no tombstones.

Rationale: lost signatures and deletions on bad reads are the failures that
clients cannot detect.

### IV. Explicit Authentication and Stable Boundary Errors

A session signer MUST join only through a verified proof made with that
signer's own key. Every mutating request MUST name its acting signer, and
signers of one session MUST NOT be combined to pass a check. Every non-2xx
response, including request-parsing failures, MUST use the
`{code, message, meta}` body. Error codes are stable once released, registered
in one list, and checked against every client package in CI.

Rationale: auth and error drift produce the most expensive cross-layer failures.

### V. Contract Propagation

A change to the server contract MUST update, in the same change, the generated
OpenAPI description, every affected TypeScript client package, and the
documentation. A breaking wire change requires an RFC and a new route prefix.

Rationale: clients are built against the contract; partial propagation ships
silent breakage.

### VI. Evidence-Driven Delivery

Every feature MUST define independently testable user stories, acceptance
scenarios and a targeted validation plan. Each network family's acceptance
scenarios MUST run in CI against a local chain, and live-network runs MUST pass
before a release candidate. Byte-level logic MUST be checked against the
family's test vectors in both the server and the client packages.

Rationale: a domain that is kept compiling but not exercised decays unnoticed.

## System Invariants

- No code path builds, signs or submits a transaction.
- Postgres is the only storage backend.
- Proposal identifiers are deterministic; a proposal holds at most one signature
  per signer.
- Membership is decided from the rule or signer snapshot read from chain at
  creation, never from registration records or client-supplied signer lists.
- RPC URLs and network identities come only from operator configuration, and
  each RPC URL's network identity is checked before use.
- Logs never contain payloads, authorization entries, signatures, proofs,
  session tokens or RPC URLs.

## Governance

### Amendment Process

Changes to this constitution MUST be made in `speckit/constitution.md`, copied
to `.specify/memory/constitution.md`, and accompanied by any required template
updates under `.specify/templates/`.

### Versioning Policy

- MAJOR: removals or redefinitions that change governance expectations
- MINOR: new principles, sections or materially expanded rules
- PATCH: clarifications, wording fixes or non-semantic refinements

### Compliance Review

Feature specifications, plans, tasks and analysis outputs MUST treat this
constitution as authoritative. If a feature cannot satisfy a principle, the work
MUST stop and either simplify the design or amend the constitution explicitly
before implementation continues.
