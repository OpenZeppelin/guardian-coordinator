---------------------------- MODULE SessionAuth ----------------------------
(***************************************************************************)
(* One coordinator session shared by one browser: signers join through     *)
(* verify, a mutation by signer "a" authenticates and later commits, and   *)
(* logout revokes the session or removes a signer. Each request is split   *)
(* into the read it makes before its database transaction and the commit   *)
(* inside it, so concurrent requests can interleave between the two.       *)
(*                                                                         *)
(* Mutation selects a deliberately broken variant; each must fail.         *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS Joiners, MaxSigners, Mutation

ASSUME Mutation \in {"none", "CheckOutsideTx", "CreateOnStale",
                     "ConsumeBeforeLock", "CountOutsideLock"}

Actor == "a"
Signers == Joiners \cup {Actor}

VARIABLES
    tok,         \* current token version of the session row
    nextTok,     \* next token version to mint
    revoked,     \* the session row is revoked
    signers,     \* signers the session row holds
    cookie,      \* token version the browser presents
    chal,        \* challenge state per joiner
    jpc,         \* join request phase per joiner
    jtok,        \* token the join presented
    jcount,      \* signer count the join saw before its transaction
    jresp,       \* token a successful join returns, 0 when none
    mpc,         \* mutation phase
    mtok,        \* token the mutation presented
    staleCommit, \* a mutation committed without a live session
    joined,      \* joiners whose join succeeded
    removed,     \* signers removed by logout
    logouts

vars == <<tok, nextTok, revoked, signers, cookie, chal, jpc, jtok, jcount,
          jresp, mpc, mtok, staleCommit, joined, removed, logouts>>

Init ==
    /\ tok = 1
    /\ nextTok = 2
    /\ revoked = FALSE
    /\ signers = {Actor}
    /\ cookie = 1
    /\ chal = [j \in Joiners |-> "open"]
    /\ jpc = [j \in Joiners |-> "idle"]
    /\ jtok = [j \in Joiners |-> 0]
    /\ jcount = [j \in Joiners |-> 0]
    /\ jresp = [j \in Joiners |-> 0]
    /\ mpc = "idle"
    /\ mtok = 0
    /\ staleCommit = FALSE
    /\ joined = {}
    /\ removed = {}
    /\ logouts = 0

Live(t) == t = tok /\ ~revoked

\* verify: the pre-transaction read of the cookie and, for the broken
\* CountOutsideLock variant, of the signer count
JoinRead(j) ==
    /\ jpc[j] = "idle"
    /\ chal[j] = "open"
    /\ jpc' = [jpc EXCEPT ![j] = "read"]
    /\ jtok' = [jtok EXCEPT ![j] = cookie]
    /\ jcount' = [jcount EXCEPT ![j] = Cardinality(signers)]
    /\ UNCHANGED <<tok, nextTok, revoked, signers, cookie, chal, jresp, mpc,
                   mtok, staleCommit, joined, removed, logouts>>

\* commit_login: lock the session, check it, consume the challenge, add the
\* signer and rotate the token, all in one transaction
JoinCommit(j) ==
    /\ jpc[j] = "read"
    /\ jpc' = [jpc EXCEPT ![j] = "done"]
    /\ IF ~Live(jtok[j])
       THEN IF Mutation = "CreateOnStale"
            THEN /\ tok' = nextTok
                 /\ nextTok' = nextTok + 1
                 /\ revoked' = FALSE
                 /\ signers' = {j}
                 /\ chal' = [chal EXCEPT ![j] = "consumed"]
                 /\ jresp' = [jresp EXCEPT ![j] = nextTok]
                 /\ joined' = joined \cup {j}
            ELSE /\ chal' = IF Mutation = "ConsumeBeforeLock"
                            THEN [chal EXCEPT ![j] = "consumed"] ELSE chal
                 /\ UNCHANGED <<tok, nextTok, revoked, signers, jresp, joined>>
       ELSE LET count == IF Mutation = "CountOutsideLock"
                         THEN jcount[j] ELSE Cardinality(signers)
            IN IF count >= MaxSigners
               THEN /\ chal' = IF Mutation = "ConsumeBeforeLock"
                               THEN [chal EXCEPT ![j] = "consumed"] ELSE chal
                    /\ UNCHANGED <<tok, nextTok, revoked, signers, jresp, joined>>
               ELSE /\ tok' = nextTok
                    /\ nextTok' = nextTok + 1
                    /\ signers' = signers \cup {j}
                    /\ chal' = [chal EXCEPT ![j] = "consumed"]
                    /\ jresp' = [jresp EXCEPT ![j] = nextTok]
                    /\ joined' = joined \cup {j}
                    /\ UNCHANGED revoked
    /\ UNCHANGED <<cookie, jtok, jcount, mpc, mtok, staleCommit, removed, logouts>>

\* the browser installs the cookie of a successful join's response, in any order
Deliver(j) ==
    /\ jresp[j] # 0
    /\ cookie' = jresp[j]
    /\ jresp' = [jresp EXCEPT ![j] = 0]
    /\ UNCHANGED <<tok, nextTok, revoked, signers, chal, jpc, jtok, jcount,
                   mpc, mtok, staleCommit, joined, removed, logouts>>

\* the handler's authenticate before any chain read
MutationAuth ==
    /\ mpc = "idle"
    /\ Live(cookie) /\ Actor \in signers
    /\ mpc' = "authed"
    /\ mtok' = cookie
    /\ UNCHANGED <<tok, nextTok, revoked, signers, cookie, chal, jpc, jtok,
                   jcount, jresp, staleCommit, joined, removed, logouts>>

\* create, append_signature or cancel: lock_session_share inside the transaction
MutationCommit ==
    /\ mpc = "authed"
    /\ mpc' = "done"
    /\ LET allowed == Live(mtok) /\ Actor \in signers
       IN staleCommit' = (staleCommit \/
                          (~allowed /\ Mutation = "CheckOutsideTx"))
    /\ UNCHANGED <<tok, nextTok, revoked, signers, cookie, chal, jpc, jtok,
                   jcount, jresp, mtok, joined, removed, logouts>>

\* logout without signer_id: revoke the session the cookie names
Revoke ==
    /\ logouts = 0
    /\ Live(cookie)
    /\ revoked' = TRUE
    /\ logouts' = 1
    /\ UNCHANGED <<tok, nextTok, signers, cookie, chal, jpc, jtok, jcount,
                   jresp, mpc, mtok, staleCommit, joined, removed>>

\* logout with signer_id: remove one signer from the session
RemoveSigner(s) ==
    /\ logouts = 0
    /\ Live(cookie)
    /\ s \in signers
    /\ signers' = signers \ {s}
    /\ removed' = removed \cup {s}
    /\ logouts' = 1
    /\ UNCHANGED <<tok, nextTok, revoked, cookie, chal, jpc, jtok, jcount,
                   jresp, mpc, mtok, staleCommit, joined>>

Next ==
    \/ \E j \in Joiners : JoinRead(j) \/ JoinCommit(j) \/ Deliver(j)
    \/ MutationAuth \/ MutationCommit
    \/ Revoke
    \/ \E s \in Signers : RemoveSigner(s)

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ tok \in Nat /\ cookie \in Nat
    /\ signers \subseteq Signers
    /\ chal \in [Joiners -> {"open", "consumed"}]

\* a mutation never commits with a replaced, revoked or signer-less session
NoStaleCommit == ~staleCommit

\* the signers the browser joined stay in the session its cookie names
JoinedSignersKept ==
    (~revoked /\ cookie = tok) => ((joined \cup {Actor}) \ removed) \subseteq signers

\* a join refused by session_changed or the limit leaves its challenge usable
RefusedJoinKeepsChallenge ==
    \A j \in Joiners : chal[j] = "consumed" => j \in joined

SignerLimit == Cardinality(signers) <= MaxSigners

\* a replaced token never authenticates again
ReplacedTokensDead == \A t \in 1..(nextTok - 1) : t # tok => ~Live(t)
=============================================================================
