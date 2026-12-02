# Session authorization model

`SessionAuth.tla` models one coordinator session shared by one browser:
signers join through verify, a mutation by the original signer authenticates
and later commits, and logout revokes the session or removes a signer. Each
request is split into the read it makes before its database transaction and the
commit inside it, so concurrent requests interleave between the two.

Run `./check.sh`. The correct design must pass every invariant, and each broken
variant in `expected.txt` must fail the invariant it targets.

| Invariant | Meaning |
|---|---|
| `NoStaleCommit` | a mutation never commits with a replaced, revoked or signer-less session |
| `JoinedSignersKept` | the signers the browser joined stay in the session its cookie names |
| `RefusedJoinKeepsChallenge` | a join refused by `session_changed` or the limit leaves its challenge usable |
| `SignerLimit` | a session never holds more signers than the limit |
| `ReplacedTokensDead` | a replaced token never authenticates again |

| Broken variant | What it changes | Fails |
|---|---|---|
| `CheckOutsideTx` | mutations trust the handler's session check and skip the recheck inside their transaction | `NoStaleCommit` |
| `CreateOnStale` | a join presenting a stale cookie creates a new single-signer session and sets its cookie | `JoinedSignersKept` |
| `ConsumeBeforeLock` | the challenge is consumed even when the join is refused | `RefusedJoinKeepsChallenge` |

Finding: a variant that checks the signer limit against a count read before the
transaction does not break `SignerLimit`. Every successful join rotates the
token under a compare on the presented token, so a second join that read the
same count presents the old token and gets `session_changed`. The rotation
closes that race; the count check inside the transaction is a second guard.

## What each action mirrors

| Action | Code |
|---|---|
| `JoinRead` | `crates/core/src/auth/handlers.rs` `verify`, up to `commit_login` |
| `JoinCommit` | `crates/core/src/auth/store.rs` `AuthStore::commit_login` |
| `Deliver` | the browser applying a verify response's `Set-Cookie` |
| `MutationAuth` | `crates/core/src/proposals/handlers.rs` `authenticate` |
| `MutationCommit` | `crates/core/src/auth/guard.rs` `lock_session_share`, called by `ProposalStore::{create, append_signature, cancel, register}` |
| `Revoke`, `RemoveSigner` | `crates/core/src/auth/store.rs` `AuthStore::logout` |

Logout with a cookie that is no longer current is not modeled: it changes no
session state and only clears the browser's cookie (`docs/DESIGN.md`, Sessions), so
none of the invariants can observe it. The risk it carries, a late logout
response clearing a newer cookie, is the cross-tab ordering below.

The model has one session and two joiners. It does not model several browsers
sharing a session, expiry, or the order in which a browser's tabs send requests
(`docs/DESIGN.md`, Sessions, cookie ordering), which is client work.
