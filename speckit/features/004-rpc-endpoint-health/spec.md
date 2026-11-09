# Feature Specification: RPC endpoint identity and health

**Feature Branch**: `004-rpc-endpoint-health`
**Created**: 2026-11-09
**Status**: Draft
**Input**: User description: "RPC endpoint identity rechecks, per-URL health with degraded status, and the Stellar maxEntryTTL startup check."

**Source requirements**: Accounts UI `GUARDIAN_STELLAR_REQUIREMENTS_SPEC.md`
(private repository, commit `9f0d4561`): NET-5, NET-6, NET-7, NET-14, LIM-10,
LIM-16, STATUS-3, CHAIN-1, §7.4, §7.11; RFC 0003 §4.2 (status and readiness)
and §6.2 (client and RPC trust, both families).

## Context

Each network has an ordered list of operator-configured RPC URLs. Before its
first read through a URL, the coordinator checks that the URL serves the
configured network (Stellar: `getNetwork` passphrase, NET-6; EVM:
`eth_chainId`). Today that result is cached for the life of the process:

- a URL that passed is never checked again, so a URL repointed at another
  network keeps being read (NET-6 SHOULD recheck at least hourly);
- a URL found serving another network is never used again, even after the
  operator fixes it, until a restart (a check that fails for a transport reason
  leaves the URL unchecked, and the next request tries it again);
- health is reported per network only (`healthy`, `unavailable`, `unknown`),
  so a network that has lost all but one of its URLs still shows `healthy`.
  RFC 0003 §4.2 defines `degraded` for that case; it is not built.

Separately, NET-14 requires the coordinator to refuse to start when a Stellar
network's maximum proposal lifetime exceeds the network's `maxEntryTTL`, because
the chain would then reject entries the coordinator accepts. The coordinator
does not read that setting today.

## User Scenarios & Testing *(mandatory)*

### User Story 1 - A repointed URL stops being used (Priority: P1)

An operator's RPC provider repoints a URL at another network (for example
testnet instead of mainnet). Within the recheck interval the coordinator stops
reading through that URL, logs an error naming the network but not the URL, and
falls back to the next URL.

**Why this priority**: Reading another network's state is a correctness and
safety failure: membership, nonces and expiry would come from the wrong chain.

**Independent Test**: On the local network, start the coordinator with two URLs
for one network. Make the first URL answer `getNetwork` with another passphrase
(a test proxy). After the next recheck, requests are served through the second
URL and no read goes to the first.

**Acceptance Scenarios**:

1. **Given** a URL whose identity passed at startup, **When** it later serves
   another passphrase (Stellar) or chain id (EVM), **Then** within one recheck
   interval the coordinator makes no further read through it, logs one error
   naming the network and not the URL, and uses the next URL.
2. **Given** that URL is fixed, **When** the next recheck passes, **Then** the
   coordinator uses it again, without a restart.
3. **Given** a check fails for a transport reason (timeout, 5xx, 429), **When**
   the result is recorded, **Then** that call falls back to the next URL, the
   URL is not marked as serving another network, and the next request or probe
   checks it again.
4. **Given** a URL whose identity has never been checked, **When** a request
   needs it, **Then** the check runs before the first read, as today (NET-6).

---

### User Story 2 - Health shows a network losing URLs (Priority: P1)

An operator watching `/status` sees `degraded` when a network still serves but
some of its URLs fail, and how many of its URLs are usable, without any URL
being shown.

**Why this priority**: `healthy` while running on the last URL hides an outage
in progress; `degraded` gives the operator time to act.

**Independent Test**: With two URLs for one network, stop the second. Within
one probe interval the network shows `degraded` with 1 of 2 URLs usable; stop
both and it shows `unavailable`; restore both and it shows `healthy`.

**Acceptance Scenarios**:

1. **Given** every URL of a network passes its probe and identity check, **Then**
   the network is `healthy` with `rpc_urls_usable` equal to `rpc_urls_total`.
2. **Given** at least one URL passes and at least one fails, **Then** the network
   is `degraded` and requests are still served.
3. **Given** no URL passes, **Then** the network is `unavailable`.
4. **Given** the last observation is older than the maximum observation age,
   **Then** the network is `unknown`, never `healthy` or `degraded`.
5. **Given** any of these states, **Then** the status response contains no URL,
   host name or URL index, and is built without RPC calls (NET-5, STATUS-3).
6. **Given** one network is `degraded` or `unavailable`, **Then** the other
   networks' health and `/ready` are unchanged.

---

### User Story 3 - A lifetime the chain would reject stops startup (Priority: P2)

An operator configures a Stellar network's maximum proposal lifetime above the
network's `maxEntryTTL`. The coordinator refuses to start and says which network
and which values conflict.

**Why this priority**: Without it, proposals near the end of their allowed
lifetime pass the coordinator but fail on chain with "signature expiration is
too late" (§7.4). It is a configuration error, caught once.

**Independent Test**: On the local network, read the state archival setting and
start the coordinator with a lifetime one ledger above `maxEntryTTL`: it exits
with an error naming the network; with the lifetime equal to `maxEntryTTL` it
starts.

**Acceptance Scenarios**:

1. **Given** a successful read of `CONFIG_SETTING_STATE_ARCHIVAL` and a
   configured lifetime above `maxEntryTTL`, **When** the coordinator starts,
   **Then** it exits with an error naming the network, the lifetime and
   `maxEntryTTL`, and serves nothing.
2. **Given** a lifetime at or below `maxEntryTTL`, **Then** it starts.
3. **Given** the read fails (every URL fails or none passes its identity check),
   **Then** the coordinator starts and logs a warning naming the network and
   saying the check did not run, with no RPC error text that could contain a URL
   (NET-14 applies only when the read succeeds). Nothing is added to `/status`.
5. **Given** the coordinator is running, **When** the hourly task re-reads the
   setting and the configured lifetime no longer fits (a network upgrade lowered
   `maxEntryTTL`), **Then** it logs an error naming the network and both values,
   and keeps serving (the startup check is the MUST; this is a warning to the
   operator).
4. **Given** the recorded vector `live/state-archival-settings`, **Then** the
   decoder returns its `maxEntryTTL` and the case leaves the not-run list.

### Edge Cases

- A URL that times out on `getNetwork` is not marked as serving another network;
  it is failed for fallback and retried at the next check.
- Rechecks run only in the background probe, never on the request path. A
  request never waits for a recheck: it uses the URL's latest recorded result.
  A read that started before a mismatch was recorded may complete; the exposure
  is bounded by the recheck interval. Only a URL that has never been checked is
  checked inline, before its first read (NET-6), as today.
- The mismatch error is logged once per transition (from matching or unchecked
  to mismatch), not on every recheck; a transition back is logged at info level.
- A network with a single URL is `healthy` or `unavailable`, never `degraded`.
- The recheck interval is set by `GUARDIAN_RPC_IDENTITY_RECHECK_SECS`, default
  3,600, bounded to at least the probe interval and at most 3,600, so NET-6's
  "at least once per hour" always holds; a value outside the bounds stops
  startup.
- Probes of a network's URLs run concurrently, each bounded by a timeout shorter
  than the probe interval, so one slow URL cannot delay the others or make the
  observation stale. A round's `observed_at` is the time the round finished;
  every URL's result in a round is from that round.
- For NET-14, a well-formed answer that lacks the setting, or an entry that does
  not decode, counts as a failed read (warning, start).
- The log line for a mismatch names the network and the served passphrase or
  chain id, never the URL (NET-5).

## Requirements *(mandatory)*

### Functional Requirements

- **FR-001**: Each RPC URL's identity MUST be checked before its first read and
  again at a configured interval, default one hour, for both families (NET-6,
  RFC 0003 §5).
- **FR-002**: A URL whose latest identity check found another network MUST NOT
  be read through, and MUST count as failed for fallback (NET-7), until a later
  check passes; a passing recheck MUST restore it without a restart.
- **FR-003**: A check that fails for a transport reason MUST make that call fall
  back (NET-7) and MUST NOT mark the URL as serving another network; the URL is
  checked again on its next use or probe.
- **FR-004**: The background probe MUST observe every configured URL of every
  network concurrently, each with one read (`getLatestLedger` or
  `eth_blockNumber`) within a timeout shorter than the probe interval. It MUST
  reuse each URL's recorded identity and recheck it only when the recheck
  interval has passed; a URL whose identity does not match counts as unusable
  without a read.
- **FR-005**: Network health MUST be `healthy` (every URL usable), `degraded`
  (some usable, some not), `unavailable` (none usable) or `unknown` (observation
  older than the maximum age), and the status response MUST add
  `rpc_urls_usable` and `rpc_urls_total` per network and no URL information.
- **FR-006**: At startup, for each Stellar network, the coordinator SHOULD read
  `CONFIG_SETTING_STATE_ARCHIVAL`; when the read succeeds and the configured
  maximum proposal lifetime exceeds `maxEntryTTL`, it MUST exit with an error
  naming the network and both values (NET-14).
- **FR-007**: When that read fails, the coordinator MUST start and log a warning
  without RPC error text. The hourly task SHOULD re-read the setting and log an
  error when the lifetime no longer fits. A lifetime equal to `maxEntryTTL` is
  accepted: the host allows `E ≤ A + maxEntryTTL − 1` for the applying ledger
  `A ≥ L + 1`, and the coordinator allows `E ≤ L + M`, so `M ≤ maxEntryTTL` keeps
  every accepted entry inside the host's bound.
- **FR-008**: The `live/state-archival-settings` vector case MUST run against
  the decoder and leave the not-run list.
- **FR-009**: Logs and responses MUST NOT contain RPC URLs (NET-5), including
  error text from the HTTP client; the change MUST NOT add RPC calls to
  `/status` (STATUS-3).
- **FR-011**: The recheck interval MUST be configurable with
  `GUARDIAN_RPC_IDENTITY_RECHECK_SECS` (default 3,600, between the probe interval
  and 3,600), documented with the other settings.
- **FR-010**: The status change MUST be recorded in `docs/contract-changes.md`
  (`/status` is not part of the generated OpenAPI documents), and the Stellar
  TypeScript client's status type MUST expose the new fields (constitution V).

### Key Entities

- **Endpoint state**: per URL, the latest identity result (`matches`,
  `mismatch`, `unchecked`), when it was checked, and whether its latest probe
  read succeeded. Held in memory only.
- **Network health**: derived from its endpoints' states and the observation
  time; reported per network.
- **State archival settings**: `maxEntryTTL` (and `minTemporaryTTL`) read once
  at startup per Stellar network.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: In a local test, a URL switched to another network receives no
  read other than identity checks after the next recheck, and requests keep
  succeeding through the other URL.
- **SC-002**: The same URL is used again within one recheck interval after it is
  switched back, with no restart.
- **SC-003**: Health moves `healthy` → `degraded` → `unavailable` → `healthy` as
  URLs are stopped and restored, each within one probe interval, for both
  families.
- **SC-004**: A lifetime of `maxEntryTTL + 1` stops startup with a message naming
  the network; `maxEntryTTL` starts.
- **SC-005**: No log line or response captured during the tests contains an RPC
  URL or host.
- **SC-006**: Vector coverage rises to 385 of 422 cases.

## Assumptions

- The identity recheck and the health probe share one background task per
  family, so no new task type is needed.
- URL-level results stay in memory; nothing about endpoints is persisted.
- The counts `rpc_urls_usable` and `rpc_urls_total` are not secret: they reveal
  how many URLs an operator configured, not which.
- The test proxy that answers `getNetwork` with another passphrase, or stops
  answering, is test code (a small HTTP forwarder in the test harness), not a
  production component.
- NET-7's SHOULD to perform all reads of one request through one URL is out of
  scope.
- The EVM client's and the Stellar client's status parsers ignore unknown
  members today; the new fields are added to the Stellar client's
  `GuardianStatus` type so apps can read them.
