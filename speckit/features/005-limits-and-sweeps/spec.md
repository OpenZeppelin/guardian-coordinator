# Feature Specification: Rate limits and background sweeps

**Feature Branch**: `005-limits-and-sweeps`
**Created**: 2026-11-09
**Status**: Draft
**Input**: User description: "Rate limits (LIM-17) and background sweeps of expired proposals (LIFE-6), challenges and sessions."

**Source requirements**: Accounts UI `GUARDIAN_STELLAR_REQUIREMENTS_SPEC.md`
(private repository, commit `9f0d4561`): LIM-13, LIM-17, LIFE-2, LIFE-5,
LIFE-6, LIFE-11, LIFE-13, SEC-15 and the threat rows on authentication lockout,
proposal floods and RPC amplification; RFC 0003 §5 (sweep design: indexed
expiry columns, bounded batches, one runner) and §10.4 ("Core to production").

## Context

Two production gaps remain in the shared core:

- **No rate limits.** Apart from the challenge bounds (LIM-13), nothing limits
  how often a client calls the coordinator. A client can flood verify, register,
  create or approve, each of which reads the chain, so one client can load the
  RPC endpoints and storage for everyone (threat rows "RPC amplification" and
  "proposal floods"). Guardian already has a per-IP limiter for its HTTP API
  (`GUARDIAN_RATE_BURST_PER_SEC`, `GUARDIAN_RATE_PER_MIN`); LIM-17 requires the
  same for the Stellar operations, plus narrower limits on verify, register,
  create and approve.
- **No background sweep.** Expired and consumed proposals are deleted only when
  someone loads them. A proposal of an account that nobody loads again stays in
  storage forever (LIFE-6). Expired challenges and sessions are never deleted at
  all; their rows only stop being usable. Storage grows without bound.

The schema has indexes for expired proposals (`proposals_expiry_ledger`,
`proposals_expiry_ms`), sessions (`sessions_by_expiry`) and challenges
(`challenges_by_expiry`); revoked sessions that have not expired need a new
index. The network interface has no method yet for a sweep's cutoff
(`expiry_cutoff` in RFC 0003 §3.3 is listed as not built).

## User Scenarios & Testing *(mandatory)*

### User Story 1 - One client cannot flood the coordinator (Priority: P1)

A client sends requests faster than the configured limits. Its excess requests
get `429 rate_limit_exceeded` with `meta.retry_after_secs`; other clients are not
affected.

**Why this priority**: Without limits, one client can exhaust the RPC endpoints'
quota and the database for every user.

**Independent Test**: Send requests from one client address above the burst
limit and check that the excess gets 429 with `retry_after_secs`, while requests
from a second address succeed.

**Acceptance Scenarios**:

1. **Given** the per-address limits (a burst per address and route, a sustained
   rate per address), **When** one address exceeds either, **Then** its next
   request gets `429 rate_limit_exceeded` with `meta.retry_after_secs`, and no
   chain read or storage write happens for it.
2. **Given** another address under its limits, **Then** its requests succeed.
3. **Given** verify, **When** one address sends more than the configured verify
   limit (default 10 per minute) for one (network, signer id), with the signer
   id taken from the request body, **Then** the excess gets 429; the same signer
   id from another address is not affected (LIM-17, SEC-15: no authentication
   limit keyed by signer id alone).
4. **Given** a session, **When** it calls register more than 10 times a minute,
   or one address registers one account more than 10 times a minute across
   sessions, or a session calls create and approve together more than 60 times
   a minute, **Then** the excess gets 429 (LIM-17 defaults, configurable).

   LIM-17 suggests a register limit per account (a SHOULD). Any client can get a
   session with its own key, so a limit keyed by the account alone would let an
   attacker use up a victim account's registrations and lock its owner out, the
   lockout SEC-15 rules out for signer ids. The account limit is therefore keyed
   by (account, client address).
5. **Given** `/status` and `/ready`, **Then** they are not limited (load balancer
   and client polling).
6. **Given** the operator turns rate limiting off, **Then** no request is
   limited, and the server logs a warning at startup.

---

### User Story 2 - Expired proposals leave storage without being loaded (Priority: P1)

A proposal expires and nobody loads its account again. Within one sweep
interval it is deleted.

**Why this priority**: LIFE-6 is a MUST; without it storage grows with every
abandoned proposal.

**Independent Test**: Create a proposal with a short expiry on each family, let
it expire, never load the account, and check that the row is gone after the next
sweep while an unexpired proposal is kept.

**Acceptance Scenarios**:

1. **Given** a Stellar proposal with `E ≤ L` for the network's latest ledger `L`,
   read through the network's passphrase-checked RPC client, and whose stored
   network identity equals the configured one, **When** the sweep runs,
   **Then** it is deleted with its signatures. A proposal whose
   `created_at_ledger` is more than 720 above `L` is hidden, as on the load path,
   and not deleted: that is the recorded LIFE-13 deviation awaiting agreement
   (Q15), and the sweep follows the load path so both stay consistent.
2. **Given** an EVM proposal whose expiry time has passed by the instance's clock
   (as on the load path), **When** the sweep runs, **Then** it is deleted with its
   signatures. Clock skew between instances can move this by the skew; that is
   accepted, as it already is for the load path.
3. **Given** an unexpired proposal, **Then** the sweep keeps it.
4. **Given** a Stellar network whose latest ledger cannot be read (every RPC URL
   fails), **When** the sweep runs for that network, **Then** it deletes nothing
   for that network and tries again next time (LIFE-5); other networks are swept
   as usual. (The EVM cutoff is the clock and needs no read.)
5. **Given** a proposal whose stored network identity differs from the
   configured one, or whose network is no longer configured, **Then** the sweep
   never deletes it (LIFE-11, LIFE-13).
6. **Given** several coordinator instances, **When** sweeps are due, **Then** at
   most one instance sweeps a given network at a time, and the result is the same
   as one sweep.
7. **Given** a very large backlog, **Then** the sweep deletes in bounded batches
   so no single statement holds locks long enough to delay requests.

The sweep does not check consumption: a consumed proposal that has not expired
stays until it expires or is loaded (RFC 0003 §5: no consumption inference in
the sweep; it reads only the latest ledger, LIFE-6).

---

### User Story 3 - Expired challenges and sessions are removed (Priority: P2)

Challenges and sessions past their expiry, and revoked sessions, are deleted by
the same background task.

**Why this priority**: They are small but unbounded; a flood of challenges (within
LIM-13) would leave rows forever.

**Independent Test**: Create challenges and sessions with short lifetimes, wait,
and check that the sweep deletes them while live ones stay usable.

**Acceptance Scenarios**:

1. **Given** a challenge past its expiry, **When** the sweep runs, **Then** it is
   deleted; an unexpired challenge is kept and still verifies.
2. **Given** a session past its expiry, or revoked, **When** the sweep runs,
   **Then** it and its signer rows are deleted; a live session is untouched.
3. **Given** a request that is using a session the sweep is deleting, **Then** the
   request either completes with the session or fails with
   `authentication_failed`, never with a storage error.

### Edge Cases

- The client address comes from the same source as the challenge bound (the
  copied `client_ip` middleware): the rightmost `X-Forwarded-For` entry, then
  `X-Real-IP`, then the connection address. As in Guardian, this requires the
  deployment to reach the server only through its load balancer, which sets
  these headers; a server reachable directly lets a client choose its address
  and escape or misdirect the limits. The README and the deployment notes state
  this requirement.
- A request with no usable address is limited under one shared key and logged.
  The server binary always has the connection address, so this happens only in
  embedded test setups; it fails closed.
- Check order: the per-address limits run first, before the body is read. The
  verify limit runs after the body is parsed and before the challenge is
  consumed or the proof checked. The session limits run after authentication
  and before any chain read. Every request that reaches a check counts,
  including ones later refused.
- The burst limit is keyed by route template (for example
  `/stellar/proposals/{proposal_id}/approve`), not the raw path, so a client
  cannot get a fresh bucket per proposal id.
- IPv6 addresses are counted by their /64 prefix, as LIM-13 does for challenges.
- A 429 response for a rate limit is checked before any chain read (threat row
  "RPC amplification").
- Rate limit state is per instance. As in Guardian, the operator sets the global
  limits and `GUARDIAN_MAX_REPLICAS`, and each instance enforces its share
  (limit divided by replicas, at least 1), so the fleet total stays near the
  configured limit when the load balancer spreads traffic evenly.
- The sweep interval defaults to one hour (LIFE-6 SHOULD); it is configurable,
  with a lower bound so it cannot run continuously.
- A sweep that deletes a proposal at the same time as a request approves it
  leaves storage consistent: the approve fails with `proposal_not_found` or
  completes before the delete.

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: Every family route except `/status` and `/ready` MUST be subject
  to per-address limits: a burst per (address, route template) and a sustained
  rate per address, set by `GUARDIAN_RATE_BURST_PER_SEC` (default 200) and
  `GUARDIAN_RATE_PER_MIN` (default 5,000), Guardian's production values, divided
  by `GUARDIAN_MAX_REPLICAS` (default 1), with the `GUARDIAN_RATE_LIMIT_ENABLED`
  switch (default on) (LIM-17). Guardian's Miden-specific keys (`account_id`
  query, `x-pubkey`) are not ported.
- **FR-002**: Verify MUST be limited per (address, network, signer id), default
  10 per minute; register per session and per (account, address), default 10
  per minute each; create and approve together per session, default 60 per
  minute (LIM-17). These apply to both families, with the check order of the
  edge cases.
- **FR-003**: Authentication and account limits MUST NOT be keyed by signer id
  or account id without the client address (LIM-17, SEC-15).
- **FR-004**: A limited request MUST get `429 rate_limit_exceeded` with
  `meta.retry_after_secs` and MUST cause no chain read or storage write.
- **FR-005**: A background sweep MUST run per configured (family, network),
  default once an hour (`GUARDIAN_SWEEP_INTERVAL_SECS`, at least 60), deleting
  every proposal whose stored network identity equals the configured one and
  that is expired: Stellar by `E ≤ L` with `L` the latest ledger; EVM by its
  expiry time (LIFE-6). The cutoff comes from a new network interface method,
  `expiry_cutoff(network)`.
- **FR-006**: When a Stellar network's cutoff cannot be read, the sweep MUST
  delete nothing for that network in that run (LIFE-5).
- **FR-007**: The sweep MUST delete in bounded batches and MUST run on at most
  one instance per network at a time, using a session-level Postgres advisory
  lock per (family, network) held on one connection for the run; challenge and
  session deletion uses its own lock key.
- **FR-008**: The sweep MUST NOT delete proposals of unconfigured networks or of
  another network identity (LIFE-11, LIFE-13), and MUST NOT infer consumption.
- **FR-009**: The same background task MUST delete expired challenges and
  expired or revoked sessions with their signer rows, with an index added for
  revoked sessions.
- **FR-010**: Rate limit and sweep settings MUST be documented in the README
  and the configuration notes, and the 429 behavior in the OpenAPI documents;
  `docs/contract-changes.md` records any client-visible change.

### Key Entities

- **Rate limit key**: (client address or /64, route) for bursts; client address
  for the sustained rate; (address, network, signer id) for verify; session for
  register, create and approve; account for register.
- **Sweep cutoff**: per (family, network), the value below which a proposal is
  expired: the latest ledger for Stellar (`E ≤ L`; the 720-ledger rule only hides), the current
  time for EVM.
- **Sweep run**: per network, deletes in batches; records how many proposals,
  challenges and sessions it deleted in logs (no identifiers).

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: A client over the limit gets 429 with `retry_after_secs` while a
  second client at normal rate sees no 429, in an automated test.
- **SC-002**: Each LIM-17 limit is shown by a test: verify per (address, signer),
  register per session and per account, create and approve per session.
- **SC-003**: A proposal that expires and is never loaded is gone within one
  sweep interval on both families, in a test against the local networks.
- **SC-004**: With the network's RPC unavailable, a sweep deletes nothing for that
  network, shown by a test.
- **SC-005**: Two sweeps started at once on one network delete each expired
  proposal once and never fail, shown by a Postgres test.
- **SC-006**: Expired challenges and sessions are deleted and live ones keep
  working, shown by a Postgres test.

## Assumptions

- The per-address limiter is ported from Guardian's HTTP limiter
  (`crates/server/src/middleware/rate_limit.rs`, recorded in `PROVENANCE.md`),
  without its gRPC parts.
- Rate limit state is in memory per instance, as in Guardian. A shared limiter
  across instances is out of scope.
- One instance is chosen per sweep with a Postgres advisory lock per (family,
  network); no leader election service.
- Pagination (Q3) is out of scope.
- Metrics for limits and sweeps come with the platform work, not this feature;
  this feature logs counts.
