------------------------- MODULE ProposalLifecycle -------------------------
(***************************************************************************)
(* The proposals of one account: proposer "a" creates them (up to a cap of *)
(* active ones), signers "b" and "c" approve, "a" cancels, reads delete    *)
(* proposals the chain shows as executed or expired, the sweeper deletes   *)
(* expired ones, and an operator can pause the account. On the chain, a    *)
(* proposal's nonce can be used and its expiry can pass at any time.       *)
(*                                                                         *)
(* Every stored row is an instance: a create inserts a new instance id,    *)
(* and a proposal id deleted and created again gets a new instance. Each   *)
(* request is split into what it reads before its database transaction,    *)
(* the account row lock it takes, and the statements after it, as in the  *)
(* code (Postgres READ COMMITTED: each statement sees what has committed). *)
(*                                                                         *)
(* Mutation selects a deliberately broken variant; each must fail.         *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS Pids, Creates, Cap, Family, Mutation

ASSUME Family \in {"stellar", "evm"}
ASSUME Mutation \in {"none", "ApproveById", "ReadModifyWrite", "DeleteById",
                     "CountOutsideTx", "CreateShareLock", "ApproveNoLock",
                     "CreateDeletesLive"}

Proposer == "a"
Approvers == {"b", "c"}
Canceller == "k"
InstIds == 1..Cardinality(Creates)
NoInst == 0
NoPid == "none"
Free == "free"

VARIABLES
    ipid,        \* instance -> proposal id (set when created)
    istate,      \* instance -> "none", "stored" or "deleted"
    isigs,       \* instance -> signers whose signature it holds
    iexp,        \* instance -> its expiry has passed
    nextI,       \* next instance id to insert
    nonce,       \* proposal id -> "open" or "used" (executed on chain)
    paused,      \* the account is paused
    lockU,       \* who holds the account row FOR UPDATE, or Free
    lockS,       \* who hold the account row FOR SHARE
    cpc, cpid, cexp, ccount, creplace,  \* create requests
    apc, ainst, asigs, apaused,         \* approve requests, one per approver
    kpc, kinst,                         \* the cancel request
    lpc, linst,                         \* a read that deletes inactive rows
    checked,     \* <<signer, instance>> an approval was verified against
    acked,       \* <<signer, instance>> an approval answered 200 for
    wrongDelete, \* a row was deleted while active and not cancelled
    afterPause   \* a mutation committed while the account was paused

vars == <<ipid, istate, isigs, iexp, nextI, nonce, paused, lockU, lockS,
          cpc, cpid, cexp, ccount, creplace, apc, ainst, asigs, apaused,
          kpc, kinst, lpc, linst, checked, acked, wrongDelete, afterPause>>

Stored == {i \in InstIds : istate[i] = "stored"}
Expired == {i \in InstIds : iexp[i]}
\* what the chain and the clock say about an instance: executed or expired
Inactive(i) == nonce[ipid[i]] = "used" \/ iexp[i]
Release(who) ==
    /\ lockU' = IF lockU = who THEN Free ELSE lockU
    /\ lockS' = lockS \ {who}

Init ==
    /\ ipid = [i \in InstIds |-> NoPid]
    /\ istate = [i \in InstIds |-> "none"]
    /\ isigs = [i \in InstIds |-> {}]
    /\ iexp = [i \in InstIds |-> FALSE]
    /\ nextI = 1
    /\ nonce = [p \in Pids |-> "open"]
    /\ paused = FALSE
    /\ lockU = Free /\ lockS = {}
    /\ cpc = [c \in Creates |-> "idle"]
    /\ cpid = [c \in Creates |-> NoPid]
    /\ cexp = [c \in Creates |-> {}]
    /\ ccount = [c \in Creates |-> 0]
    /\ creplace = [c \in Creates |-> {}]
    /\ apc = [s \in Approvers |-> "idle"]
    /\ ainst = [s \in Approvers |-> NoInst]
    /\ asigs = [s \in Approvers |-> {}]
    /\ apaused = [s \in Approvers |-> FALSE]
    /\ kpc = "idle" /\ kinst = NoInst
    /\ lpc = "idle" /\ linst = NoInst
    /\ checked = {} /\ acked = {}
    /\ wrongDelete = FALSE /\ afterPause = FALSE

\* Deleting rows outside cancel must be justified by the chain or the clock.
Delete(ids) ==
    /\ istate' = [i \in InstIds |-> IF i \in ids /\ istate[i] = "stored"
                                    THEN "deleted" ELSE istate[i]]
    /\ wrongDelete' = (wrongDelete \/ \E i \in ids : istate[i] = "stored" /\ ~Inactive(i))

----------------------------------------------------------------------------
(* create: handlers.rs `create` runs admit before the transaction, then     *)
(* store.rs `ProposalStore::create` locks the account row FOR UPDATE,       *)
(* deletes the account's expired rows, returns an existing row, counts the  *)
(* unexpired rows against the cap, and inserts the instance and its first   *)
(* signature                                                                *)

\* admit: chain reads (a used nonce is refused); Stellar's observed ledger
\* says which rows have expired
CreateRead(c, p) ==
    /\ cpc[c] = "idle"
    /\ nonce[p] = "open"
    /\ cpc' = [cpc EXCEPT ![c] = "read"]
    /\ cpid' = [cpid EXCEPT ![c] = p]
    \* recorded only where a run reads them, so they add no states otherwise
    /\ cexp' = [cexp EXCEPT ![c] = IF Family = "stellar" THEN Expired ELSE {}]
    /\ ccount' = [ccount EXCEPT ![c] = IF Mutation = "CountOutsideTx"
                                       THEN Cardinality(Stored \ Expired) ELSE 0]
    /\ UNCHANGED <<ipid, istate, isigs, iexp, nextI, nonce, paused, lockU, lockS,
                   creplace, apc, ainst, asigs, apaused, kpc, kinst, lpc, linst,
                   checked, acked, wrongDelete, afterPause>>

\* lock_active_account(.., AccountLock::Update): waits for every other holder
CreateLock(c) ==
    /\ cpc[c] = "read"
    /\ lockU = Free
    /\ IF Mutation = "CreateShareLock"
       THEN /\ lockS' = lockS \cup {c} /\ UNCHANGED lockU
       ELSE /\ lockS = {} /\ lockU' = c /\ UNCHANGED lockS
    /\ cpc' = [cpc EXCEPT ![c] = "locked"]
    /\ UNCHANGED <<ipid, istate, isigs, iexp, nextI, nonce, paused, cpid, cexp,
                   ccount, creplace, apc, ainst, asigs, apaused, kpc, kinst, lpc,
                   linst, checked, acked, wrongDelete, afterPause>>

\* the pause check, the delete of the account's expired rows (every id, not
\* only this one), the existing-row lookup and the count: Stellar judges
\* expiry by admit's observed ledger, EVM by the clock at this statement. A
\* refusal (pause, cap) rolls the delete back; returning an existing row
\* commits it. The broken variant deletes the account's rows unexpired too.
\* The code's second count, of the proposer's own rows against its share
\* (half the cap, at least 1), is this count here: every row is a's, and a
\* cap of 1 is also a's share.
CreateCount(c) ==
    /\ cpc[c] = "locked"
    /\ LET p == cpid[c]
           seen == IF Family = "evm" THEN Expired ELSE cexp[c]
           replaced == IF Mutation = "CreateDeletesLive"
                       THEN {i \in Stored : ipid[i] # p}
                       ELSE Stored \cap seen
           left == Stored \ replaced
           existing == \E i \in left : ipid[i] = p
           count == IF Mutation = "CountOutsideTx" THEN ccount[c]
                    ELSE Cardinality({i \in left : i \notin seen})
       IN IF paused \/ (~existing /\ count >= Cap)
          THEN /\ cpc' = [cpc EXCEPT ![c] = "done"]
               /\ Release(c)
               /\ UNCHANGED <<creplace, istate, wrongDelete>>
          ELSE IF existing
          THEN /\ cpc' = [cpc EXCEPT ![c] = "done"]
               /\ Delete(replaced)
               /\ Release(c)
               /\ UNCHANGED creplace
          ELSE /\ cpc' = [cpc EXCEPT ![c] = "counted"]
               /\ creplace' = [creplace EXCEPT ![c] = replaced]
               /\ UNCHANGED <<lockU, lockS, istate, wrongDelete>>
    /\ UNCHANGED <<ipid, isigs, iexp, nextI, nonce, paused, cpid, cexp,
                   ccount, apc, ainst, asigs, apaused, kpc, kinst, lpc, linst,
                   checked, acked, afterPause>>

\* the insert of the instance and its first signature, and the commit
CreateInsert(c) ==
    /\ cpc[c] = "counted"
    /\ cpc' = [cpc EXCEPT ![c] = "done"]
    /\ ipid' = [ipid EXCEPT ![nextI] = cpid[c]]
    /\ istate' = [i \in InstIds |->
                    IF i = nextI THEN "stored"
                    ELSE IF i \in creplace[c] /\ istate[i] = "stored" THEN "deleted"
                    ELSE istate[i]]
    /\ isigs' = [isigs EXCEPT ![nextI] = {Proposer}]
    /\ nextI' = nextI + 1
    /\ wrongDelete' = (wrongDelete \/ \E i \in creplace[c] : istate[i] = "stored" /\ ~Inactive(i))
    /\ afterPause' = (afterPause \/ paused)
    /\ Release(c)
    /\ UNCHANGED <<iexp, nonce, paused, cpid, cexp, ccount, creplace, apc, ainst,
                   asigs, apaused, kpc, kinst, lpc, linst, checked, acked>>

----------------------------------------------------------------------------
(* approve: handlers.rs `approve` loads the row (`load_active`) and verifies *)
(* the signature against it; store.rs `append_signature` locks the account *)
(* row FOR SHARE (pause check) and the instance, then inserts               *)
(* (instance_id, signer_id), the primary key                                *)

\* a row the chain shows inactive is not approved (lazy deletion is the
\* Read actions below)
ApproveLoad(s, i) ==
    /\ apc[s] = "idle"
    /\ i \in Stored
    /\ apc' = [apc EXCEPT ![s] = IF Inactive(i) THEN "done" ELSE "loaded"]
    /\ ainst' = [ainst EXCEPT ![s] = i]
    /\ asigs' = [asigs EXCEPT ![s] = IF Mutation = "ReadModifyWrite" THEN isigs[i] ELSE {}]
    /\ checked' = IF Inactive(i) THEN checked ELSE checked \cup {<<s, i>>}
    /\ UNCHANGED <<ipid, istate, isigs, iexp, nextI, nonce, paused, lockU, lockS,
                   cpc, cpid, cexp, ccount, creplace, apaused, kpc, kinst, lpc,
                   linst, acked, wrongDelete, afterPause>>

\* lock_active_account(.., AccountLock::Share): waits for a FOR UPDATE holder
\* (create, pause); the broken variant reads the pause without the lock
ApproveLock(s) ==
    /\ apc[s] = "loaded"
    /\ IF Mutation = "ApproveNoLock"
       THEN UNCHANGED <<lockU, lockS>>
       ELSE /\ lockU = Free /\ lockS' = lockS \cup {s} /\ UNCHANGED lockU
    /\ apaused' = [apaused EXCEPT ![s] = paused]
    /\ apc' = [apc EXCEPT ![s] = "locked"]
    /\ UNCHANGED <<ipid, istate, isigs, iexp, nextI, nonce, paused, cpc, cpid,
                   cexp, ccount, creplace, ainst, asigs, kpc, kinst, lpc, linst,
                   checked, acked, wrongDelete, afterPause>>

ApproveCommit(s) ==
    /\ apc[s] = "locked"
    /\ apc' = [apc EXCEPT ![s] = "done"]
    /\ LET loaded == ainst[s]
           byId == {i \in Stored : ipid[i] = ipid[loaded]}
           target == IF Mutation = "ApproveById"
                     THEN IF byId = {} THEN NoInst ELSE CHOOSE i \in byId : TRUE
                     ELSE loaded
       IN IF apaused[s] \/ target = NoInst \/ target \notin Stored \/ s \in isigs[target]
          THEN UNCHANGED <<isigs, acked, afterPause>>
          ELSE /\ isigs' = [isigs EXCEPT ![target] =
                              IF Mutation = "ReadModifyWrite"
                              THEN asigs[s] \cup {s} ELSE isigs[target] \cup {s}]
               /\ acked' = acked \cup {<<s, target>>}
               /\ afterPause' = (afterPause \/ paused)
    /\ Release(s)
    /\ UNCHANGED <<ipid, istate, iexp, nextI, nonce, paused, cpc, cpid, cexp,
                   ccount, creplace, ainst, asigs, apaused, kpc, kinst, lpc,
                   linst, checked, wrongDelete>>

----------------------------------------------------------------------------
(* cancel: handlers.rs `cancel` loads the row; store.rs `cancel` locks the  *)
(* account row FOR SHARE (pause check) and the instance FOR UPDATE, checks  *)
(* the proposer and deletes that instance                                   *)

CancelLoad(i) ==
    /\ kpc = "idle"
    /\ i \in Stored
    /\ kpc' = IF Inactive(i) THEN "done" ELSE "loaded"
    /\ kinst' = i
    /\ UNCHANGED <<ipid, istate, isigs, iexp, nextI, nonce, paused, lockU, lockS,
                   cpc, cpid, cexp, ccount, creplace, apc, ainst, asigs, apaused,
                   lpc, linst, checked, acked, wrongDelete, afterPause>>

CancelLock ==
    /\ kpc = "loaded"
    /\ lockU = Free
    /\ IF paused
       THEN /\ kpc' = "done" /\ UNCHANGED <<lockU, lockS>>
       ELSE /\ kpc' = "locked" /\ lockS' = lockS \cup {Canceller} /\ UNCHANGED lockU
    /\ UNCHANGED <<ipid, istate, isigs, iexp, nextI, nonce, paused, cpc, cpid,
                   cexp, ccount, creplace, apc, ainst, asigs, apaused, kinst, lpc,
                   linst, checked, acked, wrongDelete, afterPause>>

CancelCommit ==
    /\ kpc = "locked"
    /\ kpc' = "done"
    /\ IF kinst \in Stored
       THEN /\ istate' = [istate EXCEPT ![kinst] = "deleted"]
            /\ afterPause' = (afterPause \/ paused)
       ELSE UNCHANGED <<istate, afterPause>>
    /\ Release(Canceller)
    /\ UNCHANGED <<ipid, isigs, iexp, nextI, nonce, paused, cpc, cpid, cexp,
                   ccount, creplace, apc, ainst, asigs, apaused, kinst, lpc,
                   linst, checked, acked, wrongDelete>>

----------------------------------------------------------------------------
(* lazy deletion by a read: `load_active` (get, executable, approve,        *)
(* cancel), `list` and `prune_inactive` load rows, observe them, then call  *)
(* store.rs `delete_instances` with the instance ids observed Expired or    *)
(* Consumed                                                                 *)

ReadLoad(i) ==
    /\ lpc = "idle"
    /\ i \in Stored
    /\ lpc' = "loaded"
    /\ linst' = i
    /\ UNCHANGED <<ipid, istate, isigs, iexp, nextI, nonce, paused, lockU, lockS,
                   cpc, cpid, cexp, ccount, creplace, apc, ainst, asigs, apaused,
                   kpc, kinst, checked, acked, wrongDelete, afterPause>>

\* the observation; a failed, stale, Absent or Active answer deletes nothing
ReadObserve ==
    /\ lpc = "loaded"
    /\ lpc' = IF Inactive(linst) THEN "inactive" ELSE "done"
    /\ UNCHANGED <<ipid, istate, isigs, iexp, nextI, nonce, paused, lockU, lockS,
                   cpc, cpid, cexp, ccount, creplace, apc, ainst, asigs, apaused,
                   kpc, kinst, linst, checked, acked, wrongDelete, afterPause>>

ReadDelete ==
    /\ lpc = "inactive"
    /\ lpc' = "done"
    /\ Delete(IF Mutation = "DeleteById"
              THEN {i \in Stored : ipid[i] = ipid[linst]}
              ELSE {linst})
    /\ UNCHANGED <<ipid, isigs, iexp, nextI, nonce, paused, lockU, lockS, cpc,
                   cpid, cexp, ccount, creplace, apc, ainst, asigs, apaused, kpc,
                   kinst, linst, checked, acked, afterPause>>

----------------------------------------------------------------------------
(* the chain, the clock and the operator                                    *)

\* the proposal's nonce is used on chain: by its signatures, or by any other
\* operation with the same nonce (possibly never created here, or after the
\* coordinator deleted its copy)
Execute(p) ==
    /\ nonce[p] = "open"
    /\ nonce' = [nonce EXCEPT ![p] = "used"]
    /\ UNCHANGED <<ipid, istate, isigs, iexp, nextI, paused, lockU, lockS, cpc,
                   cpid, cexp, ccount, creplace, apc, ainst, asigs, apaused, kpc,
                   kinst, lpc, linst, checked, acked, wrongDelete, afterPause>>

\* a stored instance's expiry passes (Stellar: a ledger; EVM: creation time
\* plus the TTL on the coordinator's clock). A deleted row's expiry is never
\* read again.
Expire(i) ==
    /\ istate[i] = "stored"
    /\ ~iexp[i]
    /\ iexp' = [iexp EXCEPT ![i] = TRUE]
    /\ UNCHANGED <<ipid, istate, isigs, nextI, nonce, paused, lockU, lockS, cpc,
                   cpid, cexp, ccount, creplace, apc, ainst, asigs, apaused, kpc,
                   kinst, lpc, linst, checked, acked, wrongDelete, afterPause>>

\* operator/store.rs `set_pause`: locks the account row FOR UPDATE, so it
\* waits for every create, approve and cancel holding it
Pause ==
    /\ ~paused
    /\ lockU = Free /\ lockS = {}
    /\ paused' = TRUE
    /\ UNCHANGED <<ipid, istate, isigs, iexp, nextI, nonce, lockU, lockS, cpc,
                   cpid, cexp, ccount, creplace, apc, ainst, asigs, apaused, kpc,
                   kinst, lpc, linst, checked, acked, wrongDelete, afterPause>>

Next ==
    \/ \E c \in Creates, p \in Pids : CreateRead(c, p)
    \/ \E c \in Creates : CreateLock(c) \/ CreateCount(c) \/ CreateInsert(c)
    \/ \E s \in Approvers, i \in InstIds : ApproveLoad(s, i)
    \/ \E s \in Approvers : ApproveLock(s) \/ ApproveCommit(s)
    \/ \E i \in InstIds : CancelLoad(i) \/ ReadLoad(i) \/ Expire(i)
    \/ CancelLock \/ CancelCommit \/ ReadObserve \/ ReadDelete
    \/ \E p \in Pids : Execute(p)
    \/ Pause

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ istate \in [InstIds -> {"none", "stored", "deleted"}]
    /\ isigs \in [InstIds -> SUBSET ({Proposer} \cup Approvers)]
    /\ nonce \in [Pids -> {"open", "used"}]
    /\ nextI \in 1..(Cardinality(Creates) + 1)
    \* a FOR UPDATE holder excludes every other holder
    /\ lockU # Free => lockS = {}

\* a signature is only ever stored on the instance it was verified against
SignatureOnCheckedInstance ==
    \A i \in InstIds : \A s \in isigs[i] : s = Proposer \/ <<s, i>> \in checked

\* an approval answered 200 is kept while its instance is stored
NoLostApproval ==
    \A pair \in acked : istate[pair[2]] = "deleted" \/ pair[1] \in isigs[pair[2]]

\* only cancel deletes a row that is still active
DeletionNeedsEvidence == ~wrongDelete

\* an account never holds more unexpired proposals than the cap
CapHolds == Cardinality(Stored \ Expired) <= Cap

\* once the account is paused, no create, approve or cancel commits
NoMutationWhilePaused == ~afterPause
=============================================================================
