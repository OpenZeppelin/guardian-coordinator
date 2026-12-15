# Design

What the coordinator is, the rules it keeps, and why. The wire contract is in
`openapi/`, and how clients use it in the client packages' READMEs; changes
between releases are in `CHANGELOG.md` at the repository root.

## Purpose

The coordinator collects and verifies signatures for smart-account proposals
on several chain families (Stellar and EVM today). Clients build a
transaction, ask the coordinator to hold it while the account's other signers
approve, then fetch the collected signatures and submit the transaction
themselves. The coordinator reads chain state and never writes to a chain.

It was split out of Guardian, which combines a Miden custodian (holds account
state, signs, submits transactions) with an EVM coordinator in one binary. The
coordinator half needed none of the custodian, yet could not start without a
Miden node, stored EVM proposals as Miden deltas and used Miden keys for
operator login. A separate service with no Miden dependency removes that
coupling, and gives the coordinator its own toolchain, releases and CI. Code
shared with Guardian (HTTP middleware, logging, migrations) lives in
`guardian-commons`.

## Principles

1. **Product boundary.** The coordinator never builds, signs or submits a
   transaction. It simulates only to read authorization state (Soroban view
   calls that read context rules). Payloads and authorization entries are
   opaque to it. It does not evaluate policies or whether the collected
   signatures meet a threshold, and does not report execution status: a
   proposal that is no longer active is absent. Clients construct and submit
   transactions and the chain enforces authorization, so the coordinator is
   trusted for availability and honest display, never for authorization.
2. **Network isolation.** Family-specific cryptography, chain reads and
   finality rules live in the family's crate. Shared handlers never branch on
   the family, and network crates never depend on core. An RPC failure on one
   network does not change another network's readiness or behaviour.
   Abstractions are added for families that exist, not hypothetical ones.
3. **Explicit lifecycles, atomic records.** After creation a proposal changes
   only by appended signatures or by deletion of the whole proposal. Each state
   change is one atomic storage operation. A failed or uncertain chain read
   never deletes, returns or acts on a proposal. Deleted records leave no
   tombstones.
4. **Explicit authentication, stable errors.** A signer joins a session only
   through a proof made with its own key. Every mutating request names its
   acting signer, and signers of one session are never combined to pass a
   check. Every non-2xx response uses the `{code, message, meta}` body. Error
   codes are stable once released, registered in one list and checked against
   both client packages in CI.
5. **Contract propagation.** A change to the wire contract updates, in the
   same change, the generated OpenAPI, both TypeScript clients and the docs
   (the `coordinator-contract-change` skill lists every place). After a
   family's v1 release, changes are additive; a breaking change needs a new
   route prefix.
6. **Evidence-driven delivery.** Each family's acceptance scenarios run in CI
   against a local chain, and live-network qualification passes before a
   release. Byte-level logic is checked against the family's test vectors in
   both the server and the client.

### Invariants

- No code path builds, signs or submits a transaction.
- Postgres is the only storage backend.
- Proposal ids are deterministic; a proposal holds at most one signature per
  signer.
- Membership is decided from the rule or signer snapshot read from chain at
  creation, never from registration records or client-supplied signer lists.
- RPC URLs and network identities come only from operator configuration, and
  each RPC URL's network identity is checked before use.
- Logs never contain payloads, authorization entries, signatures, proofs,
  session tokens or RPC URLs.

## Architecture

```
crates/
  core/          HTTP server, sessions, challenges, proposal store, lifecycle,
                 sweeps, errors, limits, status, operator API, metrics
  network-api/   the Network and Proposals traits, SnapshotView, shared types
  stellar/       XDR, strkey, signer ids, proofs, signatures, Soroban RPC
  evm/           EIP-712, ecrecover, validator and EntryPoint reads, JSON-RPC
  server/        the binary: lists the enabled families behind Cargo features
packages/
  client-core/   shared TypeScript transport, errors, cookie jar, locks
  stellar-client/, evm-client/
```

### Division of responsibility

| Concern | Core | Network crate |
|---|---|---|
| Routes | mounts `/{family}/...` per enabled family; `/status`, `/ready` | none |
| Account id | prefix routing (`stellar:`, `evm:`) | parse and canonicalize the rest |
| Login | nonce, times, deployment id; single-use challenges; bounds; sessions; cookies | challenge view, signer id syntax, proof verification, chain checks after the proof |
| Acting signer | checks `signer_id` is a signer of the session | none |
| Registration | idempotent record, pause fields, replacing superseded settings | request body, chain checks, settings to store (EVM: the validator), whether stored settings are superseded |
| Create | idempotency by id, atomic insert, payload size, pause gate, limits on active proposals | facts and proposal id, snapshot read, first-signature check, observation key |
| Membership | through `SnapshotView` | snapshot contents |
| Approve | one signature per signer, atomic insert, pause gate | signature structure, verification, chain checks |
| Lifecycle | deletes the checked instance on load and in sweeps; keeps it on uncertainty | classifies active, expired or consumed under its finality policy |
| Errors | the `{code, message, meta}` body and the code registry | its codes, registered with core |
| Limits | body size, rate limits | family limits (entry and rule sizes) |
| Chain reads | timeout budget and cancellation | RPC client, failover, identity check |

### The network interface

`crates/network-api/src/network.rs` (login) and `proposals.rs` (accounts and
proposals) define two traits, so a family's login can be built and tested
first. Creating a proposal is one network call (`admit`), because Stellar's
create checks interleave chain reads and membership in a fixed order; core
still owns idempotency, the pause gate and the transaction. Login is split into
pure steps plus one chain call, so core runs the check order itself. Every
request and response type has a `ToSchema` bound, so OpenAPI is generated from
the types, and a test fails when the committed documents are stale.

Families are monomorphized, not registered at runtime: the traits have
associated types, so there is no `dyn Network`. The server binary lists the
enabled families explicitly, each behind a Cargo feature. Adding one:
`ADDING_A_NETWORK.md`.

| | Stellar | EVM |
|---|---|---|
| Account id | `stellar:<network>:<C...>` | `evm:<chain_id>:<address>` |
| Account settings | none (rules are read from the account) | the multisig validator address |
| Challenge | a text message naming the deployment id | EIP-712 typed data with the deployment id and chain id |
| Login proof | Ed25519, WebAuthn, SEP-53 (delegated) | ECDSA (EIP-712) |
| Snapshot | context rules and verifier instances | validator signers and threshold |
| Signature check | Ed25519, WebAuthn P-256, delegated entry plus classic account reads | `ecrecover` over the user operation hash |
| Proposal id | SHA-256 of tag, network, account, auth digest | keccak256 of chain, account, validator, hash, nonce |
| Expiry | a ledger | creation time plus a capped TTL |
| Consumed | the nonce ledger entry exists | EntryPoint nonce above the proposal's, read at the `finalized` block |

## Sessions and login

- **One session per family and network per browser**, in its own cookie:
  `HttpOnly`, `SameSite=Strict`, `Path=/`, `Secure` and the `__Host-` prefix
  by default. Only `SHA-256(token)` is stored.
- **Adding a signer** takes a verify request that presents the session's
  cookie and a proof made with that signer's own key. A proof adds only the
  signer it was made for.
- **Acting signer.** Register, create, approve and cancel name the acting
  signer; core requires it to be in the session and authorizes the request for
  that signer alone.
- **Revocation.** Logout without `signer_id` revokes the session; with one it
  removes that signer, and revokes the session when none remain.
- **Token rotation.** Adding a signer replaces the token atomically with the
  insertion, without extending the session. A replaced token never
  authenticates again.
- **Concurrent joins.** Verify creates a session only when no cookie is
  presented. A presented cookie that is unknown, expired, revoked or replaced
  gets `409 session_changed`, with no `Set-Cookie`, so a losing join cannot
  replace the browser's cookie with a new single-signer session.
- **Recovery.** Challenge consumption and session change commit together; a
  conflict leaves the challenge unused. Logout always answers 200 and clears
  the cookie, and changes the session only when the cookie is still current,
  so a browser holding a stale cookie recovers with a normal login.
- **Cookie ordering.** The clients serialize verify and logout per family and
  network across tabs (Web Locks in browsers, the cookie jar in Node), because
  a late logout response would otherwise clear a newer cookie.
- **In-flight requests.** Reads authorize at their authentication check.
  Mutations recheck token, expiry, revocation and acting signer inside their
  transaction.
- **Challenges** are single-use, expire after 300 seconds, and are bounded per
  client address (IPv6 by /64) and in total. An unexpired challenge is never
  evicted. Each issue takes a deployment-wide lock, so after the store
  refuses a client at its per-client cap, the process refuses that client's
  next challenge requests itself for up to 5 seconds (the store's retry
  time when that is shorter), instead of letting each wait for the lock to be
  refused. A request already queued for its turn at the lock when the pause
  starts is refused the same way once its turn comes, without a database
  connection. Each of those `429`s still reports the store's retry time, the
  earliest expiry of the client's open challenges. Which challenges are open,
  and that retry time, are judged by the clock once the lock is held, not
  when the request arrived. Only that
  refusal starts the pause (the total cap is not the client's doing), and each
  replica learns of it on its own.
- **Sign-in and approvals stay apart.** On EVM a sign-in proof and an
  approval are both ECDSA over a 32-byte digest, and a create states its
  `user_op_hash` instead of the server deriving it. Each EVM challenge stores
  its EIP-712 session digest, and a create whose `user_op_hash` equals the
  digest of an unconsumed challenge is `invalid_evm_proposal`
  (`user_op_hash_is_sign_in`), so a co-signer's approval cannot log in as
  them. An expired challenge keeps blocking its digest until the sweep
  deletes it, so no replica's clock decides when the check stops. The digest
  depends on a nonce drawn at issue, so its challenge always exists before a
  create can name it, and approvals sign the hash create stored: checking at
  create suffices. This is a backstop; clients recompute the hash from the
  user operation before signing. It covers one deployment's
  challenges only. Stellar's sign-in and approval formats differ, so it stores
  no digest.

`models/session-auth` is a TLA+ model of join, rotation and revocation; CI
checks it, and broken variants fail their invariants.

## Proposals

- **Same proposal created twice.** The id binds network, account and signed
  digest. A create for an existing id returns the stored proposal to a member
  and does not store the request's signature; create never merges signatures.
  A create with the same id and a different payload is
  `409 proposal_payload_conflict`. A create whose id is stored under another
  network identity (the network's passphrase or chain id was configured
  differently when it was created) is `409 proposal_network_conflict`: every
  read under the current identity treats that row as absent, so it is never
  returned, and it is kept unchanged.
- **Instances.** Each insertion gets an internal `instance_id`; signatures
  reference it. An approval checked against a deleted instance cannot attach to
  a recreated one.
- **Admission.** Creates for one account serialize on the account row, so no
  concurrent create passes the per-account cap or a proposer's share of it:
  half the cap, at least one. Only the proposer can cancel, so without the
  share one signer could fill the account and keep the others from proposing
  for as long as it replaces its proposals as they expire (each lives up to
  a week on EVM). Two signers together can still fill it, and at a cap of 1
  the share is the whole cap, so the first proposer can. The share applies to
  single-signer accounts too: a Stellar snapshot lists one rule's signers,
  not the account's, so it cannot show that nobody else proposes. Returning
  an existing proposal takes no slot. Before counting, a create deletes the
  account's expired proposals (those of the network identity in use, as the
  sweep does), so short-lived proposals cannot pile up outside the cap until
  the sweep. A create a limit refuses (the cap, the share or the key limits
  below) then removes the account's executed and expired proposals page by
  page (500 stored proposals each), trying the create again after each page
  that removed any and once after the last page (another request may have
  removed what held it back), until it fits or no page is left. A cleanup of
  several pages that still ends refused pauses the account's next one for 30
  seconds, so creates cannot keep every stored proposal under chain reads;
  the default cap fits one page and is never paused. A new proposal whose
  admitted expiry has passed by the insert (waiting for the account lock and
  the cleanup's chain reads take time) is refused, so no proposal is stored
  already expired: on EVM as `invalid_evm_proposal` (`ttl_seconds`), judged
  by the clock after the locks and again right before the insert; on Stellar
  as `stellar_entry_expired`, judged by the latest ledger the create
  observed (at admission or during the cleanup), which the answer reports.
  A family can also bound the distinct keys of the chain reads its liveness
  check makes (`Admission::observation_key`,
  `Proposals::MAX_OBSERVATION_KEYS_PER_ACCOUNT`): EVM allows 8 nonce keys
  among an account's active proposals, and 4 (half, at least one) among one
  proposer's, whether or not a cap is set. A list request (one page, at
  most 500 proposals) is therefore one wave of at most 8 concurrent
  `getNonce` reads however proposers chose their nonces, and the cleanup
  above makes at most 8 per page it reads (one page at the default cap). A
  proposer whose active proposals already span 4 keys cannot add a proposal
  in any other key, even one another signer opened: it chooses its keys and
  only it can cancel, so otherwise one signer could hold all 8 and keep the
  others from opening the key their wallet uses. Two signers together can
  still fill them. The rules bound how many keys a proposer holds, not how
  long it holds them: it can replace its proposals as they expire. A create
  in a key its proposer already holds is never refused by either rule.
  Every refusal is `pending_proposals_limit`, and the cleanup above frees
  the keys of the proposals it removes. Rows written before the key was
  stored (or by a replica still on the previous release during a rollout)
  have none and are not counted until they expire (at most 608,400 seconds
  on EVM).
- **Pause and revocation** are ordered against mutations by the same locks. A
  committed pause blocks later mutations; it cannot revoke signatures already
  collected or stop on-chain submission.
- **Lists** are paged with a sealed cursor; clients read until `next_cursor`
  is null. A page counts only proposals the session is a member of: rows
  are read without facts and payloads, filtered by their signer snapshot,
  and only the visible ones are read in full and observed. The cursor
  follows the last
  proposal returned, and only when another visible one follows. One
  request reads at most 1000 rows (`LIST_SCAN_BOUND`); a scan that reaches it
  returns what it found with a cursor to go on. So on an account of up to
  1000 stored rows a non-member gets one empty page and cannot count its
  proposals; on a larger one it gets empty pages with cursors and, following
  them, learns the row count to within 1000.

`models/proposal-lifecycle` is a TLA+ model of create (with the cap), approve,
cancel, lazy deletion and pause racing with chain events; CI checks it, and
broken variants fail their invariants.

## Storage

Postgres only. Tables: `accounts`, `proposals`, `proposal_signatures`,
`sessions`, `session_signers`, `challenges`, plus the operator tables and
`storage_metadata`. Facts and snapshots are stored as JSONB (encrypted when a
storage key is set) and are immutable for an instance.

RPC and cryptographic work happens before a write transaction opens. The
transaction then rechecks mutable state under row locks, always in the order
session, account, proposal. Login reads the clock after taking its locks, so a
challenge that expires during verification is refused. Proposal transactions
read it as they open, before their locks: a create that waited then counts a
row that expired meanwhile as still active, which errs toward the cap.

| Operation | Atomic unit |
|---|---|
| Verify (join) | lock the presented session; check token, expiry, revocation and signer count; consume the challenge and add its signer, rotating the token for a new signer |
| Initial login | with no cookie: consume the challenge and create the session with its signer |
| Logout | lock the session, recheck its token, remove the signer or revoke |
| Registration | recheck the session; insert, or validate existing settings without overwriting them or the pause (`409 account_settings_conflict` on a difference). The stored settings and their revision are read before the chain checks. A registration with the settings read is an ordinary one, and stored settings that changed in between answer `409 account_settings_conflict`. One with other settings asks the family whether the settings read are superseded (EVM: the account answers `false` for the stored validator, read at the block number the new validator was checked at), read from chain outside any transaction; if so, a transaction locks the account: stored settings that already equal the new ones (another registration replaced them first) are an ordinary registration; otherwise it checks the settings revision is still the one read (`409 account_settings_conflict` otherwise), rechecks the session and the pause (`GUARDIAN_ACCOUNT_PAUSED`), and replaces the settings and the registrant and increments the revision. The account's proposals are not deleted or changed (Known limitations) |
| Create | recheck session and pause; lock the account; delete the account's expired proposals; return an existing proposal before the cap; refuse an admitted expiry that has passed; count against the cap, then the proposer's share, then the proposer's distinct observation keys against half the family's limit and the account's against the limit; insert the instance and first signature together |
| Approve | recheck session, pause and membership; insert against the instance (`proposal_already_signed` on a duplicate) |
| Cancel | recheck session, pause and proposer; delete the loaded instance |
| Lifecycle deletion | delete only the observed instance, on sufficient evidence |
| Sweep | delete bounded batches of expired proposals by indexed expiry columns, per network; expired challenges and sessions likewise |

## Threat model

The authorization claim holds given correct account contracts, correct
signature verification and trusted client code:

> A compromised coordinator cannot authorize an action beyond the authority
> granted by valid signatures and enforced by the account contract.

| Adversary | Can | Cannot |
|---|---|---|
| Compromised coordinator, database or server operator | disclose, hide, delete or delay proposals and signatures; fabricate responses; deny service; submit an action with approvals it already holds | forge a signature or expand the authority valid signatures grant |
| Malicious RPC endpoint | fabricate membership and verifier observations; cause wrong disclosure or admission; hide consumption; cause early deletion | forge signer authorization a correct account contract accepts |
| Malicious proposer | send facts that disagree with the opaque entry; create proposals within limits; submit actions it holds approvals for | obtain another signer's authorization without that signer's signature |
| Session thief | read proposals the session can see; cancel proposals its signers created; reuse signatures it obtains | produce a new valid signature from the session token alone |
| Operator key holder | read permitted data; pause accounts | gain signing authority from an operator permission |

Anyone holding enough valid approvals can submit the action, also after the
coordinator deletes its copy; deletion and pause do not revoke signatures on
chain. The coordinator is trusted for the confidentiality and availability of
what it stores, and since it uses observed membership for access control, its
RPC trust also affects confidentiality.

**Clients** derive the intent they display and sign from the payload
themselves, never from the coordinator's facts, verify signatures, check the
expected deployment and network, and do not treat the coordinator's snapshot
as independent evidence of membership or readiness.

**RPC.** URLs are operator-configured. Each URL's identity (Stellar
`getNetwork` passphrase, EVM `eth_chainId`) is checked before use and again
periodically; this catches misconfiguration, not a lying endpoint. Failover
improves availability, not trust. Quorum reads across providers are out of
scope for v1.

**Deletion evidence.** Each family defines what evidence allows irreversible
deletion and never falls back to weaker evidence. Stellar uses closed-ledger
observations; expiry and nonce consumption are separate reasons. EVM reads
consumption at the `finalized` block (`safe` is a different guarantee). Stale
observations, inconsistent answers and RPC failures keep the proposal and
report an error or degraded health. A Stellar proposal whose creation ledger
is far above the latest ledger is hidden but kept, because a lagging RPC looks
the same as a network reset. Such a proposal does not count against the
per-account cap or the proposer's share: a create judges it by the same
margin (`NETWORK_RESET_MARGIN_LEDGERS`, 720) against the ledger it judges
expiry by, so proposals no request can see, approve or cancel do not refuse
new ones for as long as the new network takes to reach their old expiry. The
cost: an RPC that lags more than the margin makes recent proposals look the
same as pre-reset ones, so while it lags they are hidden and not counted. An
account can then hold more than its cap, and one proposer more than its
share, by up to the number of them, until they expire, execute or are
cancelled.

## Operators

Operators log in with Ed25519 keys from an allowlist file, with the
permissions `dashboard:read` (list accounts) and `accounts:pause`. Pause is
the only intervention: a coordinated smart account has no on-chain pointer to
the coordinator, so there is nothing to release. Deregistration is out of
scope for v1, so account rows persist. Settings: `CONFIGURATION.md`,
Operators.

## Observability

Metrics carry only bounded labels (family, network, route template, RPC
method, outcome and similar), never account, signer, proposal or session ids,
addresses or URLs. Logs never contain payloads, entries, signatures, proofs,
tokens or RPC URLs. The metric list is in `CONFIGURATION.md`, Metrics.

## Deviations from the Stellar requirements spec

The coordinator implements the Accounts UI's Stellar requirements spec, except
where listed here. Each deviation is deliberate and needs the spec owners'
agreement before production: the spec adopts it, or the coordinator changes.
`crates/server/tests/acceptance_map.rs` marks every acceptance step it
affects.

| Spec | Coordinator |
|---|---|
| SESS-6, SESS-11, SESS-16 | A verify with a stale session cookie answers `409 session_changed` without replacing the cookie; logout always answers 200 and clears the cookie (Sessions above) |
| PROP-22 | Lists are paged (`limit`, sealed `cursor`, `next_cursor`); pages count the proposals visible to the session, and a client reads until `next_cursor` is null, because inactive proposals are deleted and left out of a page and one request reads at most 1000 stored rows |
| PROP-17 | A default cap of 100 active proposals per account, of which each proposer may hold half (at a cap of 1, the whole cap); a refused create first removes executed and expired proposals, page by page until it fits, and either refusal is `pending_proposals_limit` (409) at step 13 of PROP-19 |
| REG-4, LIM-9, STATUS-4 | For account code listed in `account_wasm_hashes`, registration reads rules from contract storage, ids up to 1000, not only 0 to 31; `/status` lists the hashes |
| REG-3 | `stellar_account_code_unsupported` with reason `too_many_rules` when listed code has rule ids past 1000 |
| REG-7 | `409 account_settings_conflict` when an account is registered again with different settings. EVM only: a registration with another validator (which passed the usual checks) replaces the stored one, read before those checks, when the account answers `false` to `isModuleInstalled` for it and the settings revision is still the one read, unless the account is paused; proposals created under the previous validator are kept for the signers recorded on them, count against the account's limits and cannot execute while that validator is not installed (Known limitations). Stellar is unchanged |
| ERR-1 | `404 not_found` for a path that is no operation; every rejected body is `400 invalid_input`, including a wrong `Content-Type` |
| PROP read and approve errors | A non-member gets `404 proposal_not_found`, not `403 signer_not_authorized`, so proposal ids cannot be probed |
| PROP-3, duplicate create | `409 proposal_payload_conflict` when a create names an existing id with another payload |
| PROP-3, create after a network reconfiguration | `409 proposal_network_conflict` when a create names an id stored under another network identity, instead of returning a proposal that every read then treats as absent |
| LIFE-13 | A proposal whose creation ledger is more than 720 above the latest ledger is hidden but kept, not deleted (a lagging RPC looks the same as a network reset), and a create does not count it against the cap or the proposer's share. While an RPC lags more than 720 ledgers, recent proposals are hidden and not counted the same way, so an account can then hold more than the cap, and one proposer more than its share, by up to the number of them, until they expire, execute or are cancelled (Deletion evidence above) |
| LIM-13 | After the store refuses a client at its per-address bound, the process refuses that client's challenge requests for up to 5 seconds without asking the store, so a client that frees a slot by logging in meanwhile is still refused until the pause ends; the spec refuses only while the bound is reached. This keeps a client at its bound from taking the deployment-wide issue lock for every retry (Sessions above) |
| Error codes | The common `session_signer_limit` replaces `stellar_session_signer_limit` once the spec adopts it; until then Stellar keeps the spec's code |
| STATUS-2 | `GET /status` reports each family under `domains.<family>`, without Guardian's `environment` and `sessions` |
| CHAIN-11, Table 6-2 | A delegated create reads the classic account and nonce in a separate call after the signature check, keeping PROP-19's error order at the cost of one call |
| NET-7 | An RPC URL that answers an HTTP 4xx (for example an expired API key) or a malformed 200 also moves the read to the next URL; a well-formed answer never falls back |
| LIM-17 | Verify counts against the per (client address, network, signer id) limit only when its nonce names an open challenge for that network and signer; any other verify is refused `401 authentication_failed` without being counted, so it cannot add limiter keys for signers nobody asked to log in. Such a request stops at the challenge lookup, before the proof check and the chain read the limit protects, so leaving it uncounted costs nothing the limit bounds |
| Session message format | The login message names no web origin (Known limitations) |

## Known limitations

- The Stellar login message names the deployment, network and signer, but no
  web origin. A phishing page can get a real challenge signed by an Ed25519
  or wallet signer and use the session to read that signer's proposals,
  cancel the ones it created, register accounts and log the session out. It
  cannot create or approve, which need signatures over the proposal's
  digest. Passkeys are not affected: WebAuthn binds the relying party.
- EVM: no setting for the finality block tag on chains without `finalized`;
  lifecycle reads are not batched with multicall (one `getNonce` per nonce
  key in each observed page, which is why an account's active proposals may
  hold at most 8 keys: Admission above).
- EVM: an account that moves to another validator is registered with it
  again only once the previous one is uninstalled (while both are
  installed, the registered one stays). The stored validator and its
  settings revision are read from the database before the chain checks; a
  registration whose stored settings changed in between answers `409
  account_settings_conflict`, and a replacement applies only while the
  revision is the one read. On chain, the stored validator is read at the
  same block number as the new validator's checks: the latest block when
  registration read it, which is not a finalized block, so a reorg can
  change what that number refers to between the reads. Only an explicit
  "not installed" answer (`false`) replaces it: a revert or an empty answer
  keeps it. Two registrations replacing with the same validator both
  succeed. Replacing
  the registration does not delete or invalidate proposals created under
  the previous validator. Each stays visible to the signers recorded on it,
  who can still approve it, and its proposer can still cancel it; signers
  of the new validator who are not recorded on it do not see it. Such
  proposals count against the account's proposal limits (the cap, the
  proposer's share and the nonce-key limits) until they expire, are
  cancelled or their nonce is used, and they cannot execute while that
  validator is not installed on the account.
- A shared Postgres is the only coordination between replicas; rate limits are
  per process, divided by `GUARDIAN_MAX_REPLICAS`.
