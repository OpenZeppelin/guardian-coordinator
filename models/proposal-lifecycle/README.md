# Proposal lifecycle model

`ProposalLifecycle.tla` models the proposals of one account while requests
race: the proposer creates them up to the per-account cap, two signers
approve, the proposer cancels, a read deletes rows it observes as executed or
expired, an operator pauses the account, and at any moment a nonce is used or
an expiry passes. Every stored row is an *instance*: a create inserts a new
instance id, so a proposal id that is deleted and created again gets a new
one.

Each request is split the way the code is: what it reads before its database
transaction, the account row lock it takes (`FOR UPDATE` for create and
pause, `FOR SHARE` for approve and cancel), and the statements it runs while
holding it. Postgres runs at READ COMMITTED, so each statement sees what has
committed; the lock is what orders requests, and the model holds it
explicitly, so a weaker lock can be written as a broken variant.

Run `./check.sh` (Java and tla2tools 1.7.4, as for `models/session-auth`;
about a minute on a laptop, longer on a CI runner). It first checks that the
code still has what the model relies on (`anchors.txt`), then runs TLC on the
correct design for Stellar and for EVM, and on each broken variant in
`expected.txt`.

## Properties

| Invariant | Promise | Harm if broken |
|---|---|---|
| `SignatureOnCheckedInstance` | a signature is stored only on the instance it was verified against | a signature verified against a deleted instance lands on its recreation, whose signer snapshot (membership) was never checked for that signer |
| `NoLostApproval` | an approval answered 200 stays on its instance while the instance exists | a signer is told their approval counted, but it is gone from the bundle |
| `DeletionNeedsEvidence` | only cancel deletes a row whose observation says it is still active | a live proposal disappears with its signatures |
| `CapHolds` | an account never holds more unexpired proposals than the cap | concurrent creates pass `GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT` |
| `NoMutationWhilePaused` | once an account is paused, no create, approve or cancel commits | a paused account keeps changing |

Each must fail on a broken variant, or it proves nothing:

| Broken variant | What it changes | Fails |
|---|---|---|
| `ApproveById` | approve inserts into whichever instance has the proposal id at commit, not the one it loaded | `SignatureOnCheckedInstance` |
| `ReadModifyWrite` | approve writes back the signature set it loaded plus its own (Guardian's old EVM approve) | `NoLostApproval` |
| `DeleteById` | lazy deletion deletes by proposal id instead of the observed instance id | `DeletionNeedsEvidence` |
| `CountOutsideTx` | create counts the account's proposals before its transaction | `CapHolds` |
| `CreateShareLock` | create locks the account row `FOR SHARE` instead of `FOR UPDATE` | `CapHolds` |
| `ApproveNoLock` | approve reads the pause without locking the account row | `NoMutationWhilePaused` |
| `CreateDeletesLive` | create deletes the account's other rows without checking their expiry | `DeletionNeedsEvidence` |

## What each action mirrors

| Action | Code |
|---|---|
| `CreateRead` | `crates/core/src/proposals/handlers.rs` `create`: `admit` (chain reads, a used nonce refused; Stellar's observed ledger) |
| `CreateLock` | `crates/core/src/proposals/store.rs` `ProposalStore::create`: `lock_active_account(.., AccountLock::Update)` |
| `CreateCount` | the same transaction: pause check, delete of the account's expired rows of the current network identity (any id), existing-row lookup, refusal of a new proposal whose admitted expiry has already passed, count of unexpired rows against the cap, then of the proposer's unexpired rows against its share (`ProposalLimits::per_proposer`), neither counting a row whose creation ledger is more than the family's `RESET_MARGIN_LEDGERS` above the observed ledger (Stellar: hidden after a network reset; see Left out), then, for a key the proposer's unexpired rows do not hold, of the proposer's distinct observation keys against half the family's `MAX_OBSERVATION_KEYS_PER_ACCOUNT` (at least one) and, for a key no unexpired row of the account holds, of the account's distinct keys against the limit (with or without a cap). Stellar judges expiry by the admission's observed ledger (admit's, or a later one the create's cleanup observed), EVM by `Utc::now()` read after the locks (and once more right before the insert, for the refusal). A refusal rolls the delete back; returning the existing row commits it. The model leaves out the expiry refusal: it only refuses more, and refusals insert and delete nothing |
| `CreateInsert` | the same transaction: insert of the instance and its first signature, commit |
| `ApproveLoad` | `handlers.rs` `approve` up to `verify_approval`: `load_active` loads the row and observes it; an inactive row is not approved |
| `ApproveLock`, `ApproveCommit` | `store.rs` `append_signature`: account row `FOR SHARE` (pause), instance `FOR SHARE`, insert `(instance_id, signer_id)` (primary key; a duplicate is `proposal_already_signed`) |
| `CancelLoad`, `CancelLock`, `CancelCommit` | `handlers.rs` `cancel`, then `store.rs` `cancel`: account row `FOR SHARE` (pause), instance `FOR UPDATE`, proposer check, delete of that instance |
| `ReadLoad`, `ReadObserve`, `ReadDelete` | `handlers.rs` `load_active`, `list` and `prune_page` (called by `prune_inactive`): load rows, observe them, then `store.rs` `delete_instances` with the ids observed `Expired` or `Consumed`. `Absent`, `Active`, stale or failed observations delete nothing |
| `Execute` | the nonce is used on chain: by the proposal's signatures or by any operation with the same nonce, before or after the coordinator deleted its copy |
| `Expire` | a stored instance's expiry passes (Stellar: its signature expiration ledger; EVM: creation time plus the TTL) |
| `Pause` | `crates/core/src/operator/store.rs` `set_pause`: account row `FOR UPDATE`, update |

The retries after `pending_proposals_limit` (`prune_inactive`: after each
page that deleted rows, and once after the last page, `ProposalStore::create`
again with the same admission, its observed ledger raised to the latest one
a page observed) are each a `Read*` deletion (or another request's)
followed by a create whose `CreateRead` happened at the same moment as the
first; the model covers such a step within its bounds (one deleting read),
for a refusal by the cap or by the share (and so for one by the
observation keys, which takes the same path). A later ledger only judges
more rows expired, as a later `CreateRead` would, and observations only
move forward.

## Bounds and assumptions

Two proposal ids, three create requests (so a proposal can be created,
cancelled and created again, and two creates can race), one approve request
each from signers `b` and `c`, one cancel, one deleting read, a cap of one,
and one pause. Creates and proposal ids are symmetric. The passing runs
explore about 9.1 million (Stellar) and 4.8 million (EVM) distinct states.

- **Observations are honest and only move forward.** A used nonce stays used
  and a passed expiry stays passed, so an observation can be stale (it then
  deletes nothing) but never reports an active proposal as inactive.
  `DeletionNeedsEvidence` therefore checks *which* row is deleted, not
  whether the observation was right. A lying or wrong observation (a
  malicious RPC, EVM reading consumption at a block that can reorg, Stellar
  mistaking a reset for expiry) is outside the model; `anchors.txt` pins the
  code that keeps observations forward-only (EVM's `BlockTag::Finalized`,
  Stellar's `Absent` for a reset or another network), and DESIGN.md's threat
  model covers the RPC.
- **EVM expiry is the coordinator's clock, not the chain's.** Replicas'
  clocks can differ or step back; the model treats expiry as one forward
  clock. A skewed replica can treat a proposal as expired up to the skew
  early, which is a TTL fuzziness, not a deletion of a live proposal by the
  wrong request.

## Left out

- Sessions, joins and revocation: `models/session-auth`.
- Membership, signature verification and payload checks: the instance is
  verified once against its immutable snapshot; the model takes that as given.
- The sweeper (`crates/core/src/sweep.rs`): one `DELETE` of rows whose own
  expiry is at or before the cutoff it read. It removes only rows expired by
  that cutoff (up to replica clock skew on EVM). Modelling it costs about five
  times the states for no new race.
- Unpause, an approver approving twice, approve by the proposer, several
  accounts or replicas (they share Postgres, which is what the locks are),
  registration, storage encryption, rate limits.
- A second proposer. The proposer's share (half the cap, at least 1) is
  counted in `CreateCount` after the cap, in the same transaction under the
  same `FOR UPDATE` lock, with the same expiry rule; `anchors.txt` pins that
  order. With one proposer and a cap of 1 the share equals the cap, so
  `CapHolds` is also the share's promise here. Telling the two apart needs a
  second proposer and a cap of 2, several times the states, for no race the
  lock does not already exclude.
- The family's limits on distinct observation keys (EVM: at most 4 nonce
  keys among one proposer's active proposals and 8 among the account's).
  They are two more refusals in `CreateCount`, under the same lock and
  expiry rule, before the insert; `anchors.txt` pins that order. A refusal
  only removes transitions, and they guard no promise the invariants state
  (they bound the chain reads of a list), so the model leaves them out.
  Tests cover them instead: in `crates/core/tests/postgres_store.rs`
  (`scripts/test-postgres.sh`)
  `a_create_adding_a_key_past_the_limit_is_refused_but_a_held_key_is_not`,
  `expired_rows_and_rows_without_a_key_do_not_hold_a_key`,
  `a_proposer_opens_at_most_half_the_keys_while_another_still_can` and
  `no_proposer_holds_more_than_half_the_keys_when_another_leaves`; end to
  end in `crates/server/tests/evm_cap.rs` (`scripts/test-e2e.sh`)
  `an_account_holds_at_most_eight_nonce_keys_and_a_proposer_opens_four`
  and, for the cleanup going on page by page until a key is free,
  `a_refused_create_keeps_removing_until_a_key_is_free`.
- Rows hidden after a network reset. Stellar reports a row `Absent` when
  its creation ledger is more than `NETWORK_RESET_MARGIN_LEDGERS` above the
  latest ledger, and the cap and the share do not count such a row
  (`Proposals::RESET_MARGIN_LEDGERS`, judged by the create's observed
  ledger). A reset moves the observed ledger backward, which the model's
  assumption that observations only move forward excludes, so the model has
  no hidden rows: every stored row it counts is one a request can see, and
  `CapHolds` is the promise for those rows. Hidden rows are only kept, never
  deleted or written, so they add no transition. Tests cover the count
  instead: in `crates/core/tests/postgres_store.rs`
  `proposals_created_past_the_reset_margin_do_not_count_against_the_cap`,
  `proposals_created_past_the_reset_margin_do_not_count_against_the_share`,
  `proposals_created_within_the_reset_margin_still_count_against_the_cap`
  and `proposals_without_a_creation_ledger_still_count_against_the_cap`.

## What `check.sh` cannot see

The anchors catch edits to the lines listed in `anchors.txt` and new insert
or delete paths for proposal rows. They do not understand meaning: a change
that keeps every anchored line but alters behaviour (for example a new
`Liveness` value that a family maps differently, a transaction isolation
change, or a new code path that writes proposal rows through raw SQL with
other wording) passes. Read such changes against the table above.
