---
name: verify-proposal-lifecycle
description: Check a guardian-coordinator change against the TLA+ model of the proposal lifecycle (models/proposal-lifecycle) - create and its cap, approve, cancel, lazy deletion, pause - and update the model when the change is intended. Use when a diff touches crates/core/src/proposals/store.rs or handlers.rs, crates/core/src/sweep.rs, pause in crates/core/src/operator/store.rs, the proposals or proposal_signatures tables, or how a family's observe reports executed or expired proposals; or when asked whether proposals can lose signatures, be deleted while active, pass the cap or change while paused.
---

# Verify the proposal lifecycle

`models/proposal-lifecycle/ProposalLifecycle.tla` checks every interleaving,
within small bounds, of creates, approvals, a cancel, a deleting read, a pause
and chain events (a nonce used, an expiry passed) for one account. It holds
the code to five promises:

| Invariant | Plain promise |
|---|---|
| `SignatureOnCheckedInstance` | a signature lands only on the proposal instance it was verified against, never on a recreated one with the same id |
| `NoLostApproval` | an approval answered 200 is never lost while its proposal exists |
| `DeletionNeedsEvidence` | only cancel deletes a proposal the chain still shows active |
| `CapHolds` | concurrent creates never pass the per-account cap |
| `NoMutationWhilePaused` | after a pause commits, no create, approve or cancel commits |

`models/proposal-lifecycle/README.md` maps every model action to the code,
states the assumptions (observations are honest and only move forward; EVM
expiry is the coordinator's clock) and lists what is left out: sessions
(`models/session-auth`), the sweeper, unpause, approving twice.

## 1. Does the change touch it?

Yes when the diff changes any of these, even if it only moves code:

- `ProposalStore::{create, append_signature, cancel, delete_instances}`, or
  `lock_active_account` / `lock_instance` in `crates/core/src/proposals/store.rs`;
- `create`, `approve`, `cancel`, `list`, `load_active` or `prune_inactive` in
  `crates/core/src/proposals/handlers.rs`;
- the sweep's `DELETE` in `crates/core/src/sweep.rs`, or `set_pause` in
  `crates/core/src/operator/store.rs`;
- a migration on `proposals` or `proposal_signatures` (keys, cascade);
- a new place that deletes proposal rows or inserts signatures;
- a family's `observe` or liveness (`crates/evm/src/family.rs` observe and
  its block tag, `crates/stellar/src/expiry.rs`): the model assumes an
  observation never reports an active proposal as inactive, and `check.sh`
  cannot judge that, so read the change yourself;
- transaction isolation or the account row lock bodies
  (`lock_active_account`, `lock_instance` in `store.rs`).

If none applies, stop here.

## 2. Run the check

```bash
./models/proposal-lifecycle/check.sh
```

Needs Java and tla2tools 1.7.4 at `~/.cache/guardian-tla/tla2tools-1.7.4.jar`
(or `TLA2TOOLS_JAR`); CONTRIBUTING.md, Set up. About a minute on a laptop,
longer on a CI runner. CI runs it in `ci.yml` next to the session model. A
good run prints `PASS` for `none` on both families and the expected
`FAIL:<Invariant>` for each broken variant, and exits 0.

## 3. Read a failure

- **`anchor changed: ...` or `anchor order changed ...`**: something the
  model relies on (`anchors.txt`, grouped by model action) changed, or a
  proposal row is now inserted, updated or deleted in a new place. Open the
  code and compare it with the README's "What each action mirrors". Before
  touching `anchors.txt`, write down what you confirmed: the lock mode each
  request takes on the account row (`FOR UPDATE` or `FOR SHARE`), that the
  count still runs after the lock, that writes act on the loaded *instance
  id*, and that only `Expired` and `Consumed` delete. If all of that still
  holds (a rename, a refactor), update the anchor. If not, go to 4. A new
  write path must become a model action first.
- **`none ... FAIL:<Invariant>`**: the design breaks a promise. Rerun with
  `KEEP_TLC_OUTPUT=<dir>` to keep the traces (`<dir>/none-<family>.out`;
  the directory is created), and tell it as
  requests in the code's words: for example "create c1 inserts instance 1;
  approve b loads instance 1; cancel deletes it; create c2 inserts instance 2;
  approve b commits onto instance 2". Actions are `<Name>Read`, `Lock`,
  `Count`, `Insert`, `Load`, `Commit` per request, as in the README's table.
  If each step is something the code can
  really do, it is a bug: report it with that sequence and do not weaken the
  invariant. If a step is impossible in the code (the model allows something
  the code forbids), the model is wrong: fix the action and say why.
- **A variant `PASS` where `FAIL` is expected**: the model no longer reaches
  the race that variant guards, so the matching invariant is no longer
  checked. Usually a guard added to the model by mistake; find it before
  trusting a pass.
- **A variant fails a different invariant than expected**: the variant now
  reaches another harm first; read its trace. Usually the model changed
  around it; update `expected.txt` only once the new trace is the race the
  variant is meant to show.
- **`ERROR`**: TLC itself failed (syntax, Java); read
  `<dir>/<variant>-<family>.out`.

## 4. An intended change to the design

Change `ProposalLifecycle.tla` to match the new code, keep every action's
README row pointing at real code, update `anchors.txt`, and run `check.sh`. Every broken variant must still fail its invariant; if a
new promise is added, add an invariant and a broken variant that fails it.
Keep the run under a few minutes: add bounds or symmetry before adding
processes.

## 5. Also run

`scripts/test-postgres.sh` runs the store tests that exercise single
interleavings against real Postgres, among them
`an_approval_cannot_attach_to_a_recreated_instance`,
`concurrent_creates_never_exceed_the_limit` and
`a_pause_waits_for_a_mutation_holding_the_account_row`.

Report what ran, the result of each line of `check.sh`, and any trace in the
code's words.
