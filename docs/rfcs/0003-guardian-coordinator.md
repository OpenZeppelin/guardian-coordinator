# RFC 0003: Guardian Coordinator, a Miden-free proposal coordinator for EVM, Stellar and later networks

| | |
|---|---|
| **Status** | Draft |
| **Audience** | Guardian team, Accounts UI team (first client), operators |
| **Revision** | 5 (2026-11-09): review of the published prototype. Logout always clears the cookie, so a browser with a stale cookie can recover (section 4.3); every Stellar vector case for a built feature now runs (section 10.8); WebAuthn (passkey) signers are built (section 10.9); delegated (G-address) signers are built (section 10.10); CI runs every suite. Revision 4 (2026-10-22) completed Gate 0. Revision history is in Appendix D |
| **Review sought** | Acceptance of Decision 1b on the Gate 0 evidence; the ownership and visibility decision for 1c (Q5, Q12); the proposed spec amendments, including the new `not_found` code (Q1, Q3, Q13); the second-reviewer assignment (sections 2, 10 and 12) |
| **Prototype** | private repository [`OpenZeppelin/guardian-coordinator`](https://github.com/OpenZeppelin/guardian-coordinator); Gate 0 results in section 10.5 (the repository's earlier `GATE0.md` report is folded in here), copied-code record in `PROVENANCE.md`, client contract changes in `docs/contract-changes.md`, generated OpenAPI in `docs/openapi/` |

| **Inputs** | Accounts UI requirements spec `GUARDIAN_STELLAR_REQUIREMENTS_SPEC.md` (2026-10-20, in the **private** `openzeppelin-accounts-ui` repository; a public summary is Appendix C); Guardian's EVM feature [`speckit/features/001-evm-proposal-support/`](https://github.com/OpenZeppelin/guardian/tree/07623a22/speckit/features/001-evm-proposal-support) |
| **Code baseline** | Guardian `main` at [`07623a22`](https://github.com/OpenZeppelin/guardian/tree/07623a22). Every `file:line` below is against that commit |
| **Related** | [RFC 0002](https://github.com/OpenZeppelin/guardian/pull/544) (Guardian modules): policy hooks for Miden Guardian. It does not apply to the coordinator, which evaluates no policy (Decision 0) |

---

## Executive summary

Guardian today is two products in one binary:

- a **custodian** for Miden accounts: it holds account state and delta history,
  signs acknowledgements, canonicalizes, and (RFC 0001) proves and submits
  transactions;
- a **coordinator** for EVM smart accounts: sessions, proposal records,
  signature verification and a few chain reads. It holds no account state and
  only reads the chain.

The Accounts UI team now asks for a second coordinator network, Stellar
(Soroban). Adding it the way EVM was added grows the coordinator half while it
still depends on the custodian half. The binary won't start without a Miden
node, EVM proposals are stored as Miden delta proposals, and operator login uses
Miden Falcon keys.

**Proposal.** Build the **Guardian Coordinator** as a separate service with no
Miden dependency. A separate repository is preferred, subject to the Gate 0
result and assigned maintenance ownership. Start with a minimal skeleton and
copy only the Guardian modules needed for each working slice. Implement Stellar
first, with a shared core whose boundaries are demonstrated by both Stellar
and a minimal EVM adapter. Port EVM after Stellar launch, then retire Guardian's
EVM domain through the transition in section 9.2.

A one-week **Gate 0** exercises login, proposal creation, approval and bundle
retrieval with Postgres and a local Stellar chain. A minimal EVM adapter checks
the shared orchestration. The result must include executable evidence, not only
compilation or line counts. Incomplete criteria remain open at the end of the
time box; they do not become assumed successes.

**Gate 0 result.** Completed on 2026-10-22, inside its one-week box. All seven
criteria were met within stated limits (section 10.5): a Miden-free server runs
Ed25519 login, registration, proposals, concurrent approvals and lifecycle
against Postgres and a local Stellar network, and a minimal EVM adapter runs
the same generic handlers and tables on Anvil. Generated OpenAPI covers both
families, and an outage of one network leaves the other serving. The prototype
has not been reviewed by a second person, and it is weaker than sections 4.3
and 5.2 require in several places listed in section 10.5.

**Planning estimate (revised after Gate 0).** One engineer, assisted by
implementation tools, with a second reviewer available about one day a week:
core to production 1.5 to 2.5 weeks; Stellar 4 to 5.5 weeks; EVM port 1 to 1.5
weeks after Stellar. The sequential total to Stellar launch is 5.5 to 8 working
weeks before external approval or audit delays. Implementation speed is no
longer the constraint; review, the spec decisions and testnet validation are.
These are planning ranges, not statistical confidence intervals.

```mermaid
flowchart LR
  subgraph Today
    G[Guardian binary] --> M[Miden custody]
    G --> E[EVM coordination]
    G -. proposed in-repo .-> S0[Stellar coordination]
  end
  subgraph Proposed
    G2[Guardian] --> M2[Miden custody]
    C[Guardian Coordinator] --> Core[Core: sessions, proposals, lifecycle, errors, operator]
    Core --> NS[crate: stellar]
    Core --> NE[crate: evm, phase 2]
    Core --> NX[crate: next network]
  end
```

---

## Glossary

| Term | Meaning in this RFC |
|---|---|
| **Coordinator** | The proposed service. Unrelated to Guardian's `crates/server/src/coordination/` module (session, challenge and leader stores), which this RFC calls "coordination stores" |
| **Core** | The coordinator's chain-neutral crate: HTTP server, sessions, challenges, proposal store, lifecycle, errors, limits, status, operator |
| **Family** | A kind of chain the coordinator supports, with its own route prefix and account-id prefix: `stellar`, `evm` |
| **Network** | One configured instance of a family, named by the operator: `stellar-testnet`, an EVM chain id |
| **Network crate** | The crate that implements the network interface for one family |
| **Custodian / coordinator** | Miden Guardian's role (holds state, signs, submits) vs. this service's role (collects and verifies signatures, reads chain state, never writes) |

---

## 1. Background and evidence

### 1.1 The two halves differ in kind

| | Miden (custodian) | EVM and Stellar (coordinator) |
|---|---|---|
| Account state held by Guardian | yes (state, deltas, canonicalization) | no |
| Guardian signs | acknowledgements, transactions (RFC 0001) | nothing |
| Chain writes | submits transactions | none |
| Chain reads | node RPC, sync | a few view calls and ledger reads |
| Transport | HTTP and gRPC | HTTP only |
| SDKs | Rust and TS multisig SDKs | one thin TS client per family |

Miden runs through most of the server: 97 of the 200 `.rs` files under
`crates/server/src` import a Miden crate **[RAN]** (`git grep -l 'miden_' 07623a22`).
The EVM domain is 2,475 lines **[RAN]** (`evm/*.rs` 2,011, `api/evm.rs` 464),
wired in through 52 `#[cfg(feature = "evm")]` sites in 26 files **[RAN]** and
through variants on closed shared enums, for example `SessionSubject`
**[READ]** `crates/server/src/coordination/session_store.rs:18`. There is no
domain interface: the only network trait, `NetworkClient`, is Miden-only
**[READ]** `crates/server/src/network/mod.rs:272`.

### 1.2 The coordinator depends on the custodian

- Startup connects to the Miden node and fails on error, with any feature set
  **[READ]** `crates/server/src/builder/mod.rs:588`. An EVM-only deployment needs
  a reachable Miden node, and a Miden outage during a restart takes the
  coordinator down with it.
- EVM proposals are stored as Miden delta proposals **[READ]**
  `crates/server/src/evm/proposal.rs:122` (`into_delta`).
- The operator allowlist uses Miden Falcon keys **[READ]**
  `crates/server/src/dashboard/allowlist.rs:13`.

### 1.3 EVM has not been maintained

EVM landed in 9 PRs between 2026-04-09 (spec, #184) and 2026-05-01 (#208)
**[RAN]** `git log`. Since then, all of its commits have been release bumps,
dependabot updates and Miden-driven changes to shared code **[RAN]**. Issue
[#236](https://github.com/OpenZeppelin/guardian/issues/236) (2026-05-20) asks
whether any EVM chain uses Guardian; the question is still open. Known defects:

- the smoke-test mock declares `getSigners(address,uint256,uint256)` while the
  server calls `getSigners(address,uint64,uint64)`, so the smoke test fails at
  the signer read **[READ]** `crates/server/src/evm/contracts.rs:22`,
  `.agents/skills/smoke-test-evm-proposal-support/scripts/deploy-smoke-module.sh:68`;
- list fails as a whole with 403 when the caller is absent from one proposal's
  snapshot **[READ]** `crates/server/src/evm/service.rs:297`;
- concurrent approvals can lose a signature: approve reads the proposal, appends
  in memory and writes it back unconditionally **[READ]**
  `crates/server/src/evm/service.rs:316-348`.

Keeping EVM in the repo kept it compiling, not working. That is a lesson about
test gates, not about repository layout: section 9.3 makes acceptance tests a
release gate whatever the layout.

---

## 2. Decisions

| # | Decision | Proposed status |
|---|---|---|
| 0 | The coordinator's product properties (section 2.0) | accept subject to Accounts UI agreement on the client responsibilities |
| 1a | The coordinator is a separately deployed service, with its own startup, storage and operator login, and no Miden dependency | accept now: section 1 shows this |
| 1b | Shared core plus one crate per family; section 3 describes the boundary as built | proposed for acceptance: in Gate 0 two families ran through one set of generic handlers, stores and OpenAPI builder with no family-specific code in core; EVM needed two small interface changes (section 3.3) |
| 1c | Separate repository with selected Guardian modules copied from a pinned commit | evidence recorded (section 2.3): Gate 0 does not separate D from F on technical grounds; decide on ownership, visibility and history (Q5, Q12) |
| 2 | Stellar first; minimal EVM adapter in Gate 0; production EVM port after Stellar launch | accept; the EVM server and client reached Guardian parity early (section 10.7); EVM usage (Q10) is still unknown, so the cutover and the transition in section 9.2 stand |

### 2.0 Decision 0: fixed product properties

The coordinator never:

- builds, signs or submits a transaction, and simulates only to read
  authorization state (for Stellar, view calls that read context rules), never
  to build or submit;
- interprets or validates the opaque payload;
- evaluates policies or whether collected signatures meet a threshold;
- reports execution status: a proposal that is no longer active is absent.

These are the Stellar spec's SCOPE-6, PROP-3/4, EXEC-1 and LIFE-7, proposed for
the coordinator product. Clients construct transactions, validate the intent
shown to users, determine readiness and submit to the chain. The chain enforces
authorization. Accounts UI agreement on these responsibilities is required
before Phase 0. Removing EVM's executable threshold check is a separate client
contract decision before the EVM port, even though the check is not an on-chain
security boundary (Q6).

### 2.1 Options for where the coordinator lives

| Option | Up-front | Ongoing | Verdict |
|---|---|---|---|
| A. Stellar as a third domain inside the Guardian binary, like EVM | lowest | cfg sprawl doubles; Miden startup coupling stays | rejected: fails Decision 1a |
| B. Git fork of Guardian, keep Miden, sync from main | low | merge, retest and review on every sync (130 commits on main in the last 3 months, 7 migrations, 27 core commits **[RAN]**) | rejected |
| B'. Git fork, keep Miden for now, remove it later | low | B's sync cost until removal, then the removal cost | rejected |
| C. New repository from scratch | highest | none from Guardian | rejected: rebuilds sessions, rate limits, errors and operator tooling that exist today |
| **D. Separate repository with selected Guardian modules copied once** | measured in Gate 0 | fixes to copied infrastructure tracked and applied deliberately | **preferred, provisional** |
| E. Separate coordinator binary and crates inside the Guardian workspace | low to medium | shared lockfile; versioning and CI can be separated with tooling changes | viable alternative (section 2.3) |
| F. Separate coordinator workspace inside the Guardian repository | medium | separate lockfile, toolchain and release jobs; shared repository ownership and access | evaluate with D at Gate 0 |

### 2.2 Why D is preferred

- It splits along the line that already exists (section 1.1).
- The core shares behavior demonstrated by Stellar and EVM. Later families can
  extend it when their requirements are known.
- The coordinator gets its own toolchain, dependency versions, release cadence
  and CI, none of them driven by Miden upgrades (section 2.3).
- Start with a minimal skeleton, then import only modules required by the
  working slice, with source commit, original path, license and attribution.
  Guardian's `.git` is 207 MB, including a 68 MB vendored Miden SDK tarball
  (`examples/web/vendor/demox-labs-miden-sdk-0.12.6.tgz`) **[RAN]**; none of that
  history is useful to the coordinator. Copied code stays under Guardian's
  license (AGPL-3.0 **[READ]** `LICENSE`), so the coordinator is AGPL-3.0 unless
  the copied modules are relicensed by their copyright holder.

### 2.3 Repository and workspace are separate decisions

Option E can provide a separate binary without depending on the Miden server
crate. Guardian currently inherits one workspace version and uses coordinated
release tooling. That is repository policy, not a Cargo requirement. Package
version inheritance is optional, while workspace members share a lockfile
([Cargo workspaces](https://doc.rust-lang.org/cargo/reference/workspaces.html)).
Coordinator releases and CI jobs could be separated with explicit tooling work.

At the baseline, Miden sets the repository toolchain and several exact dependency
pins. A shared workspace retains dependency-resolution coupling. It does not
mean that every Miden change necessarily changes the coordinator's dependencies.
Gate 0 should demonstrate actual conflicts rather than infer them from lockfile
churn alone.

Option F keeps the coordinator in the same repository but outside Guardian's
Cargo workspace, with its own lockfile, toolchain and release jobs. It provides
build independence while retaining common repository ownership. Sharing source
between the workspaces still requires deliberate dependency boundaries.

D is preferred for independent ownership, releases and contributor guidance.
Gate 0 compares D with F and records the cost of copying and maintaining modules.

**Gate 0 evidence (2026-10-22) [RAN].** About 800 lines were copied from
Guardian (HTTP middleware, secret wrappers, the migration runner) out of about
10,300 lines of Rust in the prototype, roughly 8%. The rest is new because the
coordinator's sessions, schema, error trait and network interface differ from
Guardian's; Guardian's EVM module was used as reference, not copied. The copies
needed only mechanical changes and one missing `futures-util` feature that
Guardian gets through feature unification. Guardian changed the copied files 3
times in the previous 3 months, once for a security fix (rightmost
`X-Forwarded-For`, #384), so the copies need someone watching Guardian under D
or F. No dependency or toolchain conflict appeared: the prototype uses the same
toolchain and the same versions of the shared dependencies as Guardian's
lockfile. The build evidence therefore does not separate D from F; the choice
rests on ownership, repository visibility and history (Q5, Q12).
If the team cannot assign coordinator maintenance and security-fix ownership,
the separate repository is not accepted. Neither repository layout prevents
feature decay without the acceptance tests in section 9.3.

### 2.4 Costs and ownership

- Copied infrastructure needs fixes applied to both products. Gate 0 records
  each copied module's source commit and assigns named owners for the
  coordinator and cross-repository security-fix tracking. A security fix is
  tracked against both products until each owner records applicability and
  resolution. Shared crates can follow repeated duplication (section 11).
- A separate service needs a second image, deployment configuration and release
  process under D, E or F. This cost follows the service boundary.
- During the EVM drain, Accounts UI must discover proposals on both services
  and preserve their origin when sending mutations (section 9.2).

---

## 3. The network interface

### 3.1 Layout

```
guardian-coordinator/
  crates/
    core/          sessions, challenges, proposal store, lifecycle, sweep, errors,
                   limits, status, operator, metrics, generic HTTP handlers
    network-api/   the Network trait, SnapshotView, shared value types
    stellar/       XDR, strkey, signer ids, proofs, signatures, Soroban RPC client
    evm/           production port in phase 2; minimal working adapter in Gate 0
    server/        binary: lists the enabled families, behind Cargo features
  packages/
    client-core/   shared TS transport, error class, Node cookie jar
    stellar-client/  @openzeppelin/guardian-stellar-client
    evm-client/      phase 2
  examples/  qualification/  infra/  docs/  speckit/
```

Network crates carry the heavy chain dependencies (for Stellar: `stellar-xdr`,
`stellar-strkey`, `ed25519-dalek`, `p256`). They don't depend on core and are
tested against their family's vectors on their own.

### 3.2 Division of responsibility

| Concern | Core | Network crate |
|---|---|---|
| Routes | mounts `/{family}/...` per enabled family; status | none |
| Account id | prefix routing (`stellar:`, `evm:`), refusal of a wrong prefix | parse and canonicalize the rest |
| Login | nonce, `issued_at`, `expires_at`, deployment id; single-use consume; per-IP and global bounds; sessions; cookies | challenge view (Stellar's text message, EVM's EIP-712 typed data), signer id syntax, proof verification, chain checks after the proof |
| Acting signer | request carries `signer_id`; core checks it is a signer of the session and passes it to the network crate | none |
| Registration | idempotent record, pause fields | request body, chain checks, per-account settings to store (EVM: the validator address) |
| Create | idempotency by id, atomic insert, payload size, pause gate, check ordering | facts syntax and proposal id; snapshot read; first-signature check |
| Membership | via `SnapshotView` (section 3.3): approve needs the acting signer; get, executable and list need any session signer | snapshot contents |
| Approve | one signature per signer, atomic insert, pause gate | signature structure, verification, chain checks |
| Lifecycle | deletes the checked proposal instance on load and in bounded sweeps; preserves it on uncertainty | classifies active, expired or consumed; supplies observation context and an expiry cutoff under its network policy |
| Executable | membership, envelope | bundle body |
| Errors | `{code, message, meta}` for every non-2xx, including parse failures and 405; the stable code registry | its codes, registered with core |
| Limits | body size, per-IP and per-session rate limits | family limits (entry sizes, rule sizes) |
| Status | `domains.<family>` presence and ordering | its block |
| Config | loading, failing startup on invalid config | validation of its section |
| Chain reads | per-call timeout budget and cancellation passed down | RPC client, fallback, passphrase or chain-id check |

### 3.3 Interface as built in Gate 0

Revision 3's sketch was illustrative; Gate 0 built and exercised the version
below with Stellar and EVM. The full definitions are in the prototype's
`crates/network-api/src/{network,proposals}.rs`.

```rust
pub trait Network: Send + Sync + 'static {
    const FAMILY: &'static str;                    // "stellar", "evm"
    const ERROR_CODES: &'static [&'static str];    // joins the common registry
    type Error: WireError + From<CommonError>;
    type Signer: Clone + Send + Sync;
    type ChallengeView: Serialize + ToSchema + Send;
    type LoginProof: DeserializeOwned + ToSchema + Send;
    type DecodedProof: Send + Sync;

    fn check_network(&self, network: &str) -> Result<(), Self::Error>;
    fn parse_login_signer(&self, raw: &str) -> Result<Self::Signer, Self::Error>;
    fn signer_id(&self, signer: &Self::Signer) -> String;
    fn challenge_view(&self, challenge: &Challenge) -> Result<Self::ChallengeView, Self::Error>;
    fn decode_login_proof(&self, signer: &Self::Signer, proof: Self::LoginProof)
        -> Result<Self::DecodedProof, Self::Error>;
    fn verify_login_proof(&self, challenge: &Challenge, signer: &Self::Signer,
        proof: &Self::DecodedProof) -> Result<(), Self::Error>;
    async fn check_login_signer(&self, network: &str, signer: &Self::Signer,
        proof: &Self::DecodedProof) -> Result<&'static str, Self::Error>;   // chain checks after the proof
    fn session_signer_limit(&self, limit: usize) -> Self::Error;
    fn networks(&self) -> Vec<String>;
    async fn probe(&self, network: &str) -> Result<(), Self::Error>;        // health
}

pub trait Proposals: Network {
    type AccountSettings: Serialize + DeserializeOwned + Send + Sync;
    type RegisterRequest: DeserializeOwned + ToSchema + Send;
    type RegistrationDetails: Serialize + ToSchema + Send;
    type CreateRequest: DeserializeOwned + ToSchema + Send;
    type SignatureInput: DeserializeOwned + ToSchema + Send;
    type ProposalView: Serialize + ToSchema + Send;
    type Bundle: Serialize + ToSchema + Send;
    type Facts: Serialize + DeserializeOwned + Clone + Send + Sync;
    type Snapshot: SnapshotView + Serialize + DeserializeOwned + Clone + Send + Sync;

    fn parse_account_id(&self, raw: &str) -> Result<AccountTarget, Self::Error>;
    fn parse_acting_signer(&self, raw: &str) -> Result<String, Self::Error>;
    fn parse_proposal_id(&self, raw: &str) -> Result<String, Self::Error>;
    fn register_target(&self, request: &Self::RegisterRequest) -> Result<(AccountTarget, String), Self::Error>;
    async fn register(&self, account: &AccountTarget, actor: &Actor, request: Self::RegisterRequest)
        -> Result<Registration<Self::AccountSettings, Self::RegistrationDetails>, Self::Error>;
    fn create_target(&self, request: &Self::CreateRequest) -> Result<(AccountTarget, String), Self::Error>;
    async fn admit(&self, account: &AccountTarget, settings: &Self::AccountSettings, actor: &Actor,
        request: Self::CreateRequest) -> Result<Admission<Self::Facts, Self::Snapshot>, Self::Error>;
    async fn verify_approval(&self, proposal: &Stored<Self>, actor: &Actor,
        signature: Self::SignatureInput) -> Result<AcceptedSignature, Self::Error>;
    async fn observe(&self, network: &str, proposals: &[&Stored<Self>]) -> Result<Observation, Self::Error>;
    fn proposal_view(&self, proposal: &Stored<Self>, observed_ledger: Option<i64>) -> Self::ProposalView;
    fn bundle(&self, proposal: &Stored<Self>) -> Self::Bundle;
}
```

Async methods are declared as `impl Future<Output = ...> + Send` so generic
handlers stay `Send`.

What Gate 0 changed or found, against revision 3's sketch:

- **Two traits.** Login (`Network`) and proposals (`Proposals: Network`) are
  separate, so a family's login can be built and tested first.
- **Admission is one network call.** The sketch's split into syntax, snapshot
  and signature steps was not adopted: Stellar's create checks interleave chain
  reads and membership (PROP-19 steps 5 to 10), and splitting them would move
  Stellar ordering into core. Core still owns idempotency, the pause gate and
  the transaction.
- **Login is split into pure steps plus one chain call**, so core runs the
  Stellar spec's SESS-6 check order itself.
- **Two changes forced by EVM:** `admit` receives the account's stored settings
  (EVM needs the validator address saved at registration), and `register`
  receives the request (EVM reads the validator address from it, as review 1
  of revision 2 predicted). Neither needed family-specific code in core.
- **Typed contract surface.** Every request and response type a family supplies
  has a `ToSchema` bound, so OpenAPI is generated from types (criterion 6).
- **Not yet built:** the sketch's `ReadContext` (pinning related reads to one
  chain state and rejecting inconsistent fallback answers) and `expiry_cutoff`
  (for the background sweep). `observe` returns one observed ledger per batch.
  Both remain required by sections 3.3 of revision 3, 5.2 and 6.3, and need
  design work in Phase 0.

Core stores `Facts` and `Snapshot` as JSONB and reads them back through the
family's types; a decode failure follows Stellar LIFE-4.

### 3.4 Wiring: monomorphized per family, closed list

Associated types make `Network` unusable as `dyn Network`, which is fine: we
don't want a runtime registry. Core exposes generic handlers and a router
builder, `core::router::<N: Network>(state)`, and the server binary lists the
enabled families explicitly:

```rust
let app = core::base_router(&shared)
    .merge(core::router::<StellarNetwork>(shared.with(stellar)))   // #[cfg(feature = "stellar")]
    .merge(core::router::<EvmNetwork>(shared.with(evm)));          // #[cfg(feature = "evm")], phase 2
```

Status and background jobs need one list over all families. In Gate 0 the
server binary builds each family's router with `family_router::<N>(state)`,
starts one health prober per family, and passes each family's status block to
the status handler; a `FamilyRuntime` adapter was not needed for two families.
OpenAPI is generated per family by one generic builder from the associated
types, because `#[utoipa::path]` does not work on generic handlers. A
`gen-openapi --check` mode and a test keep the committed documents current.

### 3.5 Interface check against both families

Gate 0 runs a minimal Stellar flow and a minimal EVM adapter through shared
orchestration, persistence and generated OpenAPI. The interface is accepted
only after both work without family-specific branches in shared handlers.
The EVM adapter is not the production port, and the Stellar slice need not cover
every signer kind yet.

Gate 0 result: both families run through the same generic handlers, stores,
tables and OpenAPI builder; no family name appears in core outside a cookie
unit test **[RAN]**. The EVM row "Consumed ... read at a final block" is not
implemented in the adapter, which reads at the latest block (section 10.5).

| Interface point | Stellar (phase 1) | EVM (phase 2) |
|---|---|---|
| Account id | `stellar:<network>:<C…>` | `evm:<chain_id>:<address>` |
| Account settings | none (rules are read from the account) | multisig validator address **[READ]** `crates/server/src/api/evm.rs:51` |
| Challenge view | the nine-line text message (Stellar AUTH-2) | EIP-712 typed data **[READ]** `crates/server/src/api/evm.rs:26`, **gains the deployment id** (Stellar spec EVM-9) |
| Login proof | Ed25519, WebAuthn (59-byte tagged challenge), SEP-53 | EIP-712 signature |
| Signer id and kind | `external:<verifier>:<key>`, `delegated:<G…>`; ed25519, webauthn, delegated, unsupported | address; ecdsa |
| Snapshot | `get_context_rule(R)` simulation + verifier instances | validator `getSigners` |
| Signature check | Ed25519 strict, WebAuthn P-256, delegated entry + classic account reads | `ecrecover` over `user_op_hash` |
| Proposal id | SHA-256(tag, network, account, auth digest) | keccak256(chain, account, validator, hash, nonce) |
| Expiry | `Ledger(E)` | `UnixMs(created_at + ttl)`, **gains a cap** (EVM-7) |
| Consumed | nonce ledger entry exists | EntryPoint nonce > proposal nonce, read at a final block (section 6.3) |
| Bundle | entry, signer XDR, AuthPayload values, delegated entries | hash, payload, signatures, signers |
| Readiness | none | Q6 |

An optional, time-boxed third-family review may expose limitations (Q4). It is
not a launch dependency and does not justify speculative core abstractions.

---

## 4. Wire and behavior

### 4.1 Routes and versioning

Each family mounts the same operation set: `/{family}/auth/{challenge,verify,logout}`,
`/{family}/accounts`, `/{family}/proposals[/{id}[/approve|/executable|/cancel]]`.
For Stellar these are the routes of the Stellar spec, Table 4-2; EVM keeps its
current paths when ported.

The coordinator's initial EVM contract includes the agreed changes listed in
section 9.5. Consumers explicitly adopt that contract and base URL during the
transition; unchanged path names do not promise compatibility with Guardian's
old deployment. After each coordinator family's v1 contract is released, changes
are additive. A subsequent breaking change needs an RFC and a new route prefix.
OpenAPI is generated from the types (section 3.4) and checked in CI.

### 4.2 Status and readiness

- `GET /status`, with alias `GET /`, is liveness: `{status, version, git_commit,
  started_at, uptime_seconds, domains: {...}}`. Each enabled family has a domain
  block. The response uses configuration and cached in-process observations,
  with no synchronous RPC or storage reads (Stellar STATUS-3).
- `GET /ready` reports whether shared dependencies, including storage, permit
  the process to serve requests. The load balancer uses this endpoint. An RPC
  outage for one network does not remove healthy networks from service.
- Each domain reports cached health per configured network, including
  `healthy`, `degraded`, `unavailable` or `unknown`, `last_success_at` and
  `observed_at`. Gate 0 implements `healthy`, `unavailable` and `unknown`
  with `observation_age_ms`; `degraded` (some RPC URLs usable, some not) and
  per-network `rpc_urls_usable` / `rpc_urls_total` were added in feature 004
  (section 10.12). Background probes have bounded timeouts and a configured
  maximum observation age. An identity check passed at startup is not proof of
  current health. A stale observation is `unknown`, never `healthy`.
- A request that needs an unavailable network returns `rpc_unavailable` without
  changing unrelated network health or deleting proposals. Identity mismatches
  make that RPC endpoint unusable. Probe intervals and staleness limits are
  validated configuration, exercised in Gate 0.
- Guardian's Miden fields `environment` and `sessions.max_ttl_seconds` are not
  carried over. This breaks clients that read them and needs Accounts UI
  agreement (section 9.1). Per-family session lifetime remains advertised.

### 4.3 Sessions and login

Core implements the following proposed session model for every family. The
race handling amends Stellar SESS-6, SESS-11 and SESS-16 and requires Q1 agreement:

- **One session per (family, network) per browser**, in its own cookie, with
  `HttpOnly`, `SameSite=Strict`, `Path=/`, `Secure` and the `__Host-` prefix by
  default. Only `SHA-256(token)` is stored.
- **Adding a signer.** Only a verify request that presents the session's cookie
  and carries a proof made with that signer's own key. A proof adds only the
  signer it was made for. Holding a signer never lets another signer join, and
  no other request field can add one (Stellar SESS-7, SESS-16).
- **Acting signer.** Register, create, approve and cancel name the acting signer
  in `signer_id`. Core requires it to be a signer of the session and authorizes
  the request for that signer alone. Signers of a session are never combined to
  pass a check (Stellar AUTHZ-9).
- **Revocation.** Logout without `signer_id` revokes the session; with
  `signer_id` it removes that signer, and revokes the session when none remain.
  There is no per-account revocation.
- **Token rotation.** Adding a new signer replaces the token atomically with
  the signer insertion. The transaction checks the current token, session
  expiry, revocation and signer limit. It does not extend the session lifetime.
  A replaced token cannot authenticate a new request. Re-verifying an existing
  signer leaves the session and token unchanged after transactional validation.
- **Concurrent joins.** Verify creates a session only when no session cookie is
  presented. A presented cookie that is unknown, expired, revoked or replaced
  returns `409 session_changed`, with no `Set-Cookie` and no new session. This
  also applies when the token changes between lookup and commit. It prevents a
  losing join from replacing the browser's cookie with a new single-signer
  session. No replaced token is accepted for authentication.
- **Recovery.** Challenge consumption and session mutation commit together.
  A conflict leaves the challenge unused, subject to its original expiry.
  The client can retry verify after the winning response has installed the
  current cookie. Retries are bounded and use `session_changed`, not arbitrary
  401 responses. When verify keeps returning `session_changed`, the client logs
  out and logs in again. Logout always returns 200 and clears the cookie,
  whatever it holds; it revokes the session, or removes the named signer, only
  when the cookie is still current. A browser that missed a verify or logout
  response, and so holds a token that is no longer current, recovers with an
  ordinary login instead of waiting up to the session lifetime for the
  `HttpOnly` cookie to expire.
- **Cookie ordering.** The browser integration serializes verify and logout
  for each family and network across its tabs. This covers concurrent initial
  logins with no cookie and delayed responses: because logout clears the cookie
  whatever it holds, a logout response delivered after another tab installed a
  newer cookie would clear that cookie, and serialization is what prevents it.
  Node clients apply equivalent ordering in their cookie jar. The SDK
  integration contract and browser tests must demonstrate this before
  multi-signer sessions ship.
- **In-flight authorization.** Reads authorize against the session at their
  authentication check and may complete after a later revocation. Mutations
  recheck the token, expiry, revocation and acting signer inside their database
  transaction (section 5.2). A mutation ordered before rotation may succeed;
  one ordered after rotation fails authentication. Rotation cannot retract an
  already authorized response.
- **Challenges** are single-use and expire after 300 seconds. An unexpired
  challenge is never evicted to make room for another; expired challenges are
  reclaimed. Unexpired challenges are bounded per client address (IPv6 by /64)
  and in total, and a request over a bound gets 429 (Stellar SESS-5, LIM-13).
- **Login message.** Core supplies nonce, times and deployment id; the network
  crate renders the challenge view (section 3.3). Every family's message names
  the deployment id, which closes the Stellar spec's EVM-6, EVM-9 and EVM-11 for
  EVM by construction.

### 4.4 Create and approve semantics

- **Same proposal created twice.** The proposal id binds network, account and
  signed digest. A create whose id already exists returns the stored proposal
  unchanged when the acting signer is a member, and does not store the request's
  signature (Stellar PROP-16). A second signer who built the same proposal
  approves it separately. This is deliberate: create never merges signatures.
- **Approve after deletion or recreation.** Approval binds to an internal
  proposal-instance ID as well as the public proposal ID. If that instance was
  deleted, return `proposal_not_found`. Recreating the same public ID produces
  a new instance; an approval checked against the old snapshot cannot attach
  to it. An intentional retry loads and validates the new instance.
- **Concurrent admission.** Creates for the same account serialize the pending
  limit check with insertion. Returning an existing proposal does not consume
  another slot. No concurrent create can exceed the configured limit.
- **Pause and revocation.** Mutations recheck account pause and session
  authorization at the transaction boundary. Pause and revocation use the same
  locking discipline. A committed pause blocks later mutations; it cannot
  revoke signatures already collected or stop on-chain submission.

### 4.5 Errors

Guardian's `{code, message, meta: {retryable, ...}}` body for every non-2xx,
including extractor rejections, unknown fields (deny unknown fields everywhere)
and 405. Common codes keep Guardian's names (`invalid_input`,
`authentication_failed`, `signer_not_authorized`, `proposal_not_found`,
`rpc_unavailable`, ...). The proposed `session_changed` code is HTTP 409 with
explicit client recovery rules in section 4.3. Gate 0 also needed a code for a
path that is no operation, which the Stellar spec does not define; it uses
`404 not_found` (Q13). A missing or wrong `Content-Type` is `400 invalid_input`,
not the framework's 415. Each network crate registers its
codes with core at startup. The registry is the stable list, and CI checks it
against every client package's code list. A new code is added by PR, reviewed like a wire change.

### 4.6 Lists

The Stellar spec requires an unpaginated list (PROP-22). Q3 proposes a cursor
over `(created_at, proposal_id)` from v1, with `next_cursor: null` while results
fit one page, so that pagination is not a breaking change later.

Built (2026-11-16): `limit` (default 100, at most 500) and `cursor`, with a
default per-account cap of 100 active proposals. Pages count stored rows,
including expired ones not yet removed, so an account within the cap usually
lists in one page but can need two; clients read until `next_cursor` is null.
Cursors are sealed with a key stored in the database.

---

## 5. Storage

### 5.1 Schema

Postgres only; Guardian's filesystem backend is not carried over. The tables
are `accounts`, `proposals`, `proposal_signatures`, `sessions`,
`session_signers` and `challenges`.

- Accounts have a unique `(family, network, address)` identity, settings JSONB
  and pause fields.
- Proposals have a new internal `instance_id` on every insertion and a unique
  `(family, network, account_id, proposal_id)` public identity while present.
  They store facts, snapshot, observation context and indexed expiry columns.
  Exactly one supported expiry form is present. Stored snapshots and facts are
  immutable for that instance.
- Signatures reference `instance_id` with deletion cascade and are unique by
  `(instance_id, signer_id)`. Their deterministic bundle order is defined by
  the family; concurrent arrival order must not decide signature interpretation.
- Session and challenge keys are scoped by family and network. Token hashes
  are unique; plaintext tokens are never persisted. Session rows carry expiry
  and revocation state. Session-signer uniqueness and limits are enforced by
  transactions, not by a prior request-level count.

### 5.2 Atomic units

Do RPC and cryptographic work before opening a write transaction. Then recheck
mutable authorization state and the proposal instance under locks. Transactions
use a consistent lock order: session, account, proposal, challenge. Operations
that need only a subset preserve that order. Pause, logout, signer removal and
session rotation participate in the same discipline as the mutations they gate.
Use an injected clock for tests and current time at the final authorization
check; a long-running request must not reuse its initial expiry decision.

| Operation | Atomic unit |
|---|---|
| Verify and session join | lock and validate the presented session when present; check current token, expiry, revocation and signer count; atomically consume the unexpired challenge and add only its verified signer, rotating the token only for a new signer; commit together. A failed recheck rolls back consumption and returns the specified error without setting a cookie |
| Initial login | only with no presented cookie: consume the challenge and create the session with its signer in one transaction; exactly one request can consume that challenge |
| Logout or signer removal | lock the current session, recheck its token and apply removal or revocation; a token that is no longer current changes no session, and the response clears the browser's cookie (section 4.3) |
| Registration | recheck the acting session; insert under the account identity constraint; on conflict validate existing settings rather than overwrite them or clear pause state |
| Create | recheck session and pause state; serialize admission on the account row; return an authorized existing proposal before enforcing the new-row limit; otherwise check capacity and insert the proposal instance and first signature together |
| Approve | recheck session, pause state and membership of the verified proposal instance; insert against that instance. Unique violation means `proposal_already_signed`; missing instance means `proposal_not_found` |
| Cancel | recheck session, pause and proposer ownership, then delete only the loaded instance with cascading signatures |
| Lazy lifecycle deletion | delete only the observed instance when network policy supplies sufficient evidence; RPC failure or uncertainty preserves it |
| Expiry sweep | leader scans indexed expiry columns per `(family, network)` and deletes bounded batches using the network's validated cutoff. No proposal deserialization or consumption inference from expiry |
| Pause | lock and update the account row so pause is ordered against create, approve and cancel |
| Expired challenge and session reclaim | bounded periodic cleanup by the leader; database expiry checks remain authoritative between runs |

A pending-limit check counts rows conservatively until expired rows are safely
reclaimed; it must never admit over the limit based on an unverified RPC result.
No proposal tombstones are required. Internal instance IDs prevent a deleted
proposal's in-flight work from affecting a recreated proposal.

### 5.3 Test strategy

Pure network validation tests need no database. Core and handler tests use
Postgres in a container with one schema per test. The filesystem backend is not
carried over because the new storage contract requires shared transactions.

Use deterministic barriers to exercise concurrent joins, reversed response
order, logout versus join, expiry during verification, signer-limit boundaries,
challenge reuse, approval versus cancellation and recreation, concurrent creates
at capacity, and pause or revocation versus mutation. Test from separate
connections and server instances. Model session join, rotation and revocation
with TLA+ in Phase 0, and connect its invariants to executable tests.

Local-chain tests exercise RPC formats and actual verification. Controlled RPC
fixtures exercise stale observations, inconsistent fallback answers, unavailable
finality and network-specific outages. Gate 0 covers the critical slice;
production acceptance covers every supported signer kind and operation.

---

## 6. Threat model

### 6.1 What each party can and cannot do

The authorization claim is conditional on correct account contracts,
cryptographic verification and trusted client code:

> A compromised coordinator cannot authorize an action beyond the authority
> granted by valid signatures and enforced by the account contract.

| Adversary | Can | Cannot, under those assumptions |
|---|---|---|
| Compromised coordinator, database or server operator | disclose, hide, delete or delay proposals and signatures; fabricate responses; deny service; submit an action using sufficient approvals it already holds | forge a signature or expand the authority granted by valid signatures |
| Malicious RPC endpoint | fabricate membership and verifier observations; cause improper disclosure or admission at the coordinator; hide consumption; cause premature deletion through false observations | independently forge signer authorization accepted by a correct account contract |
| Malicious proposer | provide facts that disagree with an opaque entry; create proposals within enforced limits; submit actions for which it holds sufficient approvals | obtain another signer's authorization without that signer's valid signature |
| Session thief | read proposals accessible to the session and delete proposals its signers created; reuse valid proposal signatures it can obtain | produce a new valid signature merely by possessing the session token |
| Operator key holder using the operator API | read permitted data and pause accounts | gain proposal-signing authority from an operator permission alone |

Anyone with sufficient valid approvals may submit the authorized action,
including after the coordinator deletes its copy. Deletion and pause do not
revoke signatures on chain. A signature over a proposal digest is not proof
that a fresh signing interaction occurred for a particular HTTP request.

The coordinator is trusted for confidentiality and availability of its stored
data. Chain authorization does not protect that data from a compromised
server. The coordinator uses observed membership for access control, so its RPC
trust assumptions also affect confidentiality.

### 6.2 Client and RPC trust

Clients must derive the intent they display and sign independently of the
coordinator's claimed facts. For Stellar, the acceptance contract includes
APP-1/2 for fact derivation, APP-3 for signature verification, APP-13 for expected
deployment and network identity, APP-14 for V2 account credentials and account
binding, APP-17 for independently maintained verifier recognition, and APP-20
for restrictions on key reuse between signer roles. The remaining normative
client requirements also apply. APP-1/2 alone do not establish the full
security argument. EVM needs equivalent checks for the account, chain,
validator and UserOperation intent it signs.

The client and coordinator must document how they trust chain state. A client
must not treat the coordinator's snapshot as independent evidence of current
membership or readiness. A malicious RPC can still mislead chain-state display
and readiness decisions, even when signatures bind the intended action.

RPC URLs are operator-configured and never client-supplied. Each URL's identity
is checked before use: Stellar `getNetwork` passphrase (NET-6), EVM
`eth_chainId`. These checks detect misconfiguration; a malicious endpoint can
lie about its identity. Ordered fallback improves availability, not trust.
Quorum reads are out of scope for v1 (Q11). Related reads must preserve the
observation consistency rules of section 3.3 across fallback providers.

### 6.3 Finality and deletion evidence

Each configured network has an explicit consumption-finality policy. A family
must define the evidence required for irreversible coordinator deletion and
which observations are insufficient. It may not silently fall back to a weaker
policy when an RPC cannot serve the required read.

- Stellar uses closed-ledger observations under its consensus assumptions.
  Identity, freshness and consistency checks still apply to the RPC answer.
  Expiry and nonce consumption are separate reasons for deletion.
- EVM consumption deletion defaults to a verified read at the chain's
  `finalized` block. `safe` is not an interchangeable spelling for finalized;
  Ethereum gives the two different guarantees
  ([Ethereum Foundation explanation](https://blog.ethereum.org/2021/11/29/how-the-merge-impacts-app-layer)).
  Each supported EVM chain must document what its chosen finality mechanism
  means. A chain without a usable finalized read needs an explicitly reviewed
  policy before consumption-based deletion is enabled.
- Unsupported finality reads, stale observations, inconsistent snapshots and
  RPC failures preserve the proposal. They report an error or degraded network
  health rather than a false terminal result. Ordinary retention expiry still
  follows the separate expiry policy.

Store the observation context with snapshots and retain non-sensitive deletion
reason and chain-position diagnostics. Tests cover reorgs before finality,
missing finality support and inconsistent RPC fallback. Guardian's current EVM
latest-block consumption reads are changed as part of the port.

---

## 7. Operator surface

- **Login.** Reuse Guardian's dashboard challenge / verify / session / allowlist
  flow with a pluggable verifier: Ed25519 operator keys in the coordinator
  instead of Falcon. The challenge/session pattern remains recognizable, but
  key encoding, proof verification and coordinator response types need explicit
  operator-client and smoke-example compatibility checks.
- **Permissions.** Carry over Guardian's vocabulary where it applies:
  `dashboard:read`, `accounts:pause`, `stats:refresh` **[READ]**
  `crates/server/src/dashboard/permissions.rs`. `policies:write` is omitted.
  `accounts:freeze` is not a recognized baseline permission and is not added.
- **Pause only** (Q2). Guardian's "release" is Miden-specific: a Miden account
  leaves a Guardian through an on-chain switch. A coordinated smart account has
  no on-chain pointer to the coordinator, so there is nothing to release.
- **Deregistration** is out of scope for v1, as in the Stellar spec §11, so
  account rows persist until a later version adds it.
- **Key ceremony.** Each operator generates an Ed25519 key; public keys go into
  the coordinator's allowlist through deployment configuration, reviewed like
  any infrastructure change. No overlap with Guardian's Falcon keys is needed:
  they are different services.
- **Dashboard.** Accounts, proposals and sessions per family. No delta views.

---

## 8. Observability

- Metrics carry only bounded labels: `family`, `network`, `operation` (route
  template), `outcome`, and where needed `method` (RPC method), `status`,
  `limit`, `kind`, `reason` and `action`; never account, signer, proposal or
  session ids, addresses or URLs (amended by feature 007, section 10.15).
- RPC latency and error counters per network and RPC method; fallback counts;
  identity-check failures.
- Lifecycle deletions by reason (expired, consumed, cancelled), sweep runs and
  sizes; network-health observation age and rejected deletion evidence.
- Never log payloads, entries, signatures, proofs, tokens or RPC URLs (Stellar
  OBS-1).

---

## 9. Impact and cutover

### 9.1 Re-targeting the Stellar spec

The Stellar spec is written against Guardian. The following mappings and
amendments require Accounts UI agreement before Phase 0. This draft does not claim that agreement has already occurred:

| Stellar spec reference | Coordinator meaning |
|---|---|
| SCOPE-1, SCOPE-4, SC-3: separation from Miden and EVM domains, `unsupported_for_network` | separation between families in one coordinator; Miden absent |
| SCOPE-2: enabled "for example as a build-time feature" | Cargo feature per family plus configuration |
| STATUS-1, STATUS-4: keep every existing field | section 4.2; **breaking**: `environment` and `sessions.max_ttl_seconds` dropped |
| SESS-12, SESS-13, SESS-15: "same as EVM" storage, revocation, `GUARDIAN_CORS_ALLOWED_ORIGINS` | the core's guarantees (sections 4.3, 5.2); env vars per Q7 |
| SESS-6, SESS-11, SESS-16: consume order, stale-token verify and logout | proposed amendment: atomic consumption with session mutation; `session_changed` instead of creating a session on a stale-token verify; a stale-token logout clears the cookie like a logout without one (SESS-11); recovery by logout and login, and cross-tab ordering (Q1) |
| AUTHZ-7: `GUARDIAN_ACCOUNT_PAUSED`, `GUARDIAN_ACCOUNT_RELEASED` | pause only, code name kept (Q2) |
| ERR-1, ERR-4, ERR-5: existing error model and code list with drift check | section 4.5, including proposed `session_changed` and matching client recovery |
| LIM-15, LIM-17: `GUARDIAN_MAX_REQUEST_BYTES`, per-IP rate limiting | core body limit and rate limiter |
| PROP-17: `pending_proposals_limit`; SIG-8: approval after deletion | transactional capacity check and instance-bound approval, sections 4.4 and 5.2 |
| PROP-22: no pagination | Q3 |
| ERR-1: JSON for every non-2xx, but no code for an unknown path | proposed `404 not_found` (Q13) |
| DATA-1, DATA-5, DATA-6: kind discriminators, filesystem backend, `NetworkConfig::Stellar`, proto | not applicable: own schema, Postgres only, no proto |
| CLIENT-8, CLIENT-13: Guardian TS client's code spelling, server code list | section 4.5 |
| SC-7, §0.1: `examples/evm-smoke-web`, Guardian speckit paths | coordinator repo equivalents |
| §10: requests for Guardian's EVM domain | done in the EVM port (phase 2) |

The byte-level reference, supported signer kinds and cryptographic vectors are
retained. Update the normative requirements and affected acceptance scenarios
for every agreed amendment before implementation. Chain-read consistency,
network health, session behavior, pagination and concurrency semantics must be
checked against that revised baseline; they are not assumed unchanged.

### 9.2 EVM cutover

Establish EVM production usage during Gate 0 (Q10), including deployments,
client versions, operators and stored proposal expirations. Assign a transition
owner before planning the port. If usage cannot be established, do not assume
there are no consumers. If no consumers exist, ship and validate the new EVM
adapter and client before removing the old implementation through a release
that announces the removal.

For existing consumers, use a drain with no proposal migration:

1. Before cutover, inventory existing proposal expirations. Guardian at
   `07623a22` rejects zero TTL but has no upper bound in
   `NormalizedEvmProposalInput::new` (`crates/server/src/evm/proposal.rs`). The
   UI's 604,800-second default and the proposed EVM-7 maximum of 608,400 seconds
   do not bound already stored proposals. A new configured cap can constrain
   new creates, but it cannot retroactively shorten existing records.
2. Deploy client support for both EVM services before changing the write
   destination. Discover proposals on both, attach their originating service to
   client records and route get, approve, executable and cancel back to that
   origin. Public proposal IDs alone do not identify the service, and records
   with the same ID from different services must not be silently merged.
3. At cutover, direct new creates to the coordinator and disable new creates on
   Guardian EVM. Users authenticate separately and register accounts on the new
   service. Sessions are not migrated. Verify that no old create remains in
   flight before taking the final inventory used to schedule shutdown.
4. Keep Guardian EVM available for existing proposals. Derive the shutdown
   deadline from the stored expiration inventory and remaining active records.
   Unusually long or invalid expirations require an explicit plan with affected
   consumers, such as retaining the old service or agreed deletion. There is no
   unconditional eight-day deadline and no silent TTL rewrite.
5. Disable the old service only after the transition owner verifies that no
   active old proposals remain and clients no longer need its endpoints.
   Record the shutdown date and communicate the removal release. Remove EVM
   routes, feature wiring and SDK dependencies with targeted validation. Treat
   database cleanup as a separate reviewed operation; preserve Miden records.

Rollback changes where new proposals are created. Until the old service is
retired, it can resume creates, but clients must still discover and finish
proposals already created on the coordinator. Preserve both services' data and
origin routing. If one service is unavailable, report those proposals as
unavailable rather than recreate or copy their approvals automatically. After
old-service retirement, recovery proceeds on the coordinator. Rehearse rollback
before the cutover.

### 9.3 Continuous tests

EVM shows that keeping a domain in the repo doesn't keep it working. Release
gates, for every family:

- acceptance scenarios in CI against a local chain (for Stellar, the
  `stellar/quickstart` profile with scenarios AS-1 to AS-24);
- live-network runs (Stellar testnet, EVM testnets) on a schedule and before
  release candidates, not on every PR;
- revised session and storage concurrency tests from section 5.3, with browser
  cookie-ordering tests and Node cookie-jar tests;
- per-network outage isolation, snapshot consistency and finality tests;
- EVM transition tests for dual-service discovery, service-origin routing,
  same-ID proposals on both services and rollback preserving both inventories.

### 9.4 Guardian until the cutover

EVM in Guardian is frozen for features. We propose fixing the three defects of
section 1.3 now (Q8), so they are not ported as baseline behavior: skip
non-member proposals in list instead of failing, append approvals with
compare-and-swap (`update_delta_proposal_if_status`, which the Miden path already
uses), and correct the smoke mock's `getSigners` signature. Miden Guardian is
otherwise unaffected.

### 9.5 Accounts UI and package impact

Before the EVM port, Accounts UI uses Guardian for EVM and the coordinator for
Stellar. During the EVM drain it uses both EVM services as well. A shared TS
`client-core` package may hold demonstrated common transport, error and cookie
behavior; network proof generation and response validation remain explicit.

- Add the Stellar client, its package README, generated OpenAPI and a browser
  smoke example alongside each implemented flow.
- Update `packages/guardian-evm-client` and `examples/evm-smoke-web` for the EVM
  port, including deployment-bound login, multi-signer sessions, TTL limits and
  agreed executable behavior. Preserving route paths does not imply wire or
  behavior compatibility. Publish the breaking-change and transition contract
  before cutover.
- Adapt `packages/guardian-operator-client` or introduce an explicitly scoped
  coordinator operator client. Validate Ed25519 login, permission parsing,
  account shapes and pause through the matching operator smoke example.
- The Miden base clients and multisig SDKs do not gain Stellar APIs. If shared
  Guardian code changes during extraction or EVM removal, run the affected
  server and upstream client tests and the required Miden example smokes.
- Update the revised Stellar requirements, package READMEs, deployment and
  operator documentation. In Guardian, check `spec/components.md`,
  `spec/api.md`, `docs/DASHBOARD.md`, `docs/PRODUCTION.md` and generated OpenAPI
  when removing EVM or changing shared behavior.

---

## 10. Delivery plan

### 10.1 Scope and ownership before implementation

During Gate 0, confirm the product boundary with Accounts UI and resolve Q1,
Q2 and Q3 against the normative Stellar requirements. Establish EVM usage (Q10)
and assign named owners for the coordinator, review, operational support and
cross-repository security fixes (Q12). Resolve whether an audit is a launch
requirement early enough to include its lead time (Q9).

These decisions remain proposed until the responsible teams record agreement.
Unresolved spec changes prevent dependent production implementation; they do
not prevent isolated prototype work that tests the alternatives.

### 10.2 Gate 0: one-week executable prototype

Begin with a minimal coordinator skeleton. Copy only Guardian components
required by the slice, recording source commits and adaptation cost. Do not
copy the entire server and rely on deleting all Miden assumptions afterward.
The prototype must demonstrate:

1. Startup and operation with no Miden node configuration or dependency.
2. A Stellar path through challenge, login, registration, create, approve and
   bundle retrieval. One supported signer kind is enough for this gate.
3. Proposal and signature persistence across restart in Postgres, including two
   concurrent approvals without lost signatures.
4. A minimal EVM adapter exercising the same orchestration and persistence.
   Controlled fixtures cover deterministic races; local-chain integration
   exercises actual RPC responses and signature verification for the selected
   Stellar and EVM paths.
5. A concurrent session-join test, including reversed responses, that cannot
   overwrite the winning browser cookie with a new single-signer session.
6. Both family routers and generated OpenAPI. Capture the client contract
   changes exposed by the prototype.
7. Independent network health: a Stellar RPC outage preserves EVM readiness and
   vice versa; storage failure affects shared readiness. Show observation ages
   and failure behavior without deleting proposals on failed reads.

The report links runnable commands and results, lists incomplete criteria,
records interface changes and identifies copied modules with owners. It compares
D with F using measured adaptation and maintenance work; line counts are
supporting evidence only. It also revises the estimates and records whether
prototype code is suitable to retain.

At the end of the week, stop the prototype time box and review the evidence.
Missing criteria require a scoped follow-up or a narrower design. Do not accept
the interface merely because it compiles, and do not silently extend the gate
while reporting it as complete. The repository and interface decisions are
accepted only after the necessary evidence and ownership exist.

Gate 0 ran from 2026-10-22 and finished the same day; the results are in
section 10.5.

### 10.3 Production implementation and release gates

Implement complete flows with server behavior, TS client support, documentation
and acceptance tests together:

1. Authentication and sessions, including browser and Node cookie ordering.
2. Registration, proposal creation, approval and bundle retrieval, including
   all supported signer kinds and capacity limits.
3. Expiry, consumption checks, cancellation and cleanup under the declared
   finality and transaction rules.
4. Operator login, account visibility, pause, deployment and observability.

Build shared core functionality as those flows require it. Core and Stellar
estimates below are work allocations, not a requirement to build the entire
core before integrating the first family. The second reviewer examines session
and signature work as it lands. Review and remediation are not deferred to the
end of Phase 1.

Stellar launch requires the revised acceptance scenarios on a local chain,
testnet validation, Accounts UI integration and operational checks for restart,
cleanup, degraded RPCs and database recovery. It also requires the audit outcome
if Q9 makes an audit mandatory. The production EVM port begins after Stellar
launch; the minimal Gate 0 adapter does not imply production EVM readiness.

### 10.4 Planning estimates

Assume one engineer assisted by implementation tools, a five-day work week and
a second reviewer available about one day a week. No implementation parallelism
is assumed. These ranges are provisional planning allowances, not P50/P80
forecasts or committed delivery dates. External reviews, approvals and audits
can add elapsed time beyond the engineering estimate.

Gate 0 built its whole slice in one day instead of five, so writing code is not
the constraint. The revised allowances keep most of the time for review rounds,
the conformance gaps of section 10.5, the spec decisions and testnet
validation.

| Work allocation | Revision 3 | Revised after Gate 0 | What remains |
|---|---|---|---|
| Gate 0 | 1 week | done (1 day) | section 10.5 |
| 0. Core to production | 2.5 to 3.5 weeks | 1.5 to 2.5 weeks | the conformance gaps of section 10.5; operator login and pause API; rate limits (LIM-17); expiry sweep (LIFE-6) and `expiry_cutoff`; `ReadContext`; pagination (Q3); Postgres TLS; metrics; CI; deployment; session TLA+ model |
| 1. Stellar | 6.5 to 7 weeks | 4 to 5.5 weeks | WebAuthn, delegated signers and SEP-53; NET-6 recheck and NET-14; TypeScript client with cookie ordering; remaining acceptance scenarios; testnet; review rounds |
| 2. EVM port | 1.5 to 2.5 weeks, unvalidated | server and client parity done (section 10.7); 0.5 to 1 week left | review, browser smoke example, transition support and cutover (section 9.2) |

The sequential total to Stellar launch is 1.5 + 4 = 5.5 working weeks at the
lower allowance and 2.5 + 5.5 = 8 at the upper. The EVM drain duration is
separate from engineering effort and follows the inventory in section 9.2.

### 10.5 Gate 0 results

All seven criteria of section 10.2 were met on 2026-10-22 **[RAN]**, in one day
of the five-day box, by one engineer driving AI-assisted implementation. This
section is the Gate 0 report; the prototype's separate `GATE0.md`, which held
the day plan, the module inventory and the interface-change log, was removed
on 2026-12-01 once its content was here and in sections 2.3, 3.3, 10.4 and
10.6 (it remains in the repository's history).

| # | Criterion | Result |
|---|---|---|
| 1 | No Miden dependency | met: no Miden crate in the dependency graph; the whole slice runs without Miden configuration |
| 2 | Stellar path | met for Ed25519 signers against the pinned contracts on a local network: login, registration with rules read from chain, create, duplicate create, approve, bundle, list filtering, cancel, expiry |
| 3 | Persistence and concurrent approvals | met: three concurrent approvals from different signers all stored, two from one signer store exactly one (5 rounds); a second app instance on the same database returns every signature. The restart is in-process, not a killed process |
| 4 | Minimal EVM adapter | met: EIP-712 login naming the deployment, registration through the validator, concurrent approvals, restart, bundle, and execution detected through the EntryPoint nonce, on Anvil with mock contracts |
| 5 | Concurrent session join | met at the server: one join wins and rotates the token, the other gets `409 session_changed` with no `Set-Cookie`; its challenge stays usable (10 rounds). Browser and Node cookie ordering are not covered |
| 6 | Routers and OpenAPI | met: both families' documents generated from types and checked for staleness; client contract changes recorded |
| 7 | Network health | met: pausing either network's node leaves the other healthy and serving; `/ready` stays up; failed reads return `rpc_unavailable` and delete nothing; unreachable storage makes `/ready` 503. `degraded` added in feature 004 (section 10.12) |

Evidence, as named tests in the prototype: `cargo tree --workspace | grep -ci
miden` gives 0 (1); `scripts/test-e2e.sh` (2, 4);
`concurrent_approvals_keep_every_signature_and_survive_restart` and, since
feature 007, `a_killed_coordinator_loses_nothing_it_acknowledged` (3);
`concurrent_joins_never_replace_the_winning_cookie` (5); `gen-openapi --check`
and the `openapi` test (6);
`an_outage_of_one_network_leaves_the_other_serving_and_deletes_nothing` (7).

Validation: 54 unit, vector and OpenAPI tests; 7 schema checks; 4 local-network
tests; 12 end-to-end tests; clippy with warnings denied and rustfmt clean.

**Conformance gaps against this RFC.** At Gate 0 exit the prototype was weaker
than sections 4.3, 5.2 and 6.3 require in these places. A focused Phase 0 on
2026-10-22 closed all of them except the EVM finality read and the per-status
error mapping (section 10.6):

- Mutations (create, approve, cancel) check the session before their database
  transaction, not inside it, so a revocation can race them (section 4.3,
  "In-flight authorization").
- Verify consumes the challenge before locking the session, which differs from
  the lock order of section 5.2 (session, account, proposal, challenge).
- A repeated registration overwrites the stored settings instead of validating
  them (section 5.2, Registration).
- Create does not serialize admission on the account row, because no pending
  limit is implemented yet (sections 4.4 and 5.2).
- Core derives an account's address from its account id instead of reading it
  from the account row.
- The EVM adapter reads EntryPoint nonces at the latest block, not the finalized
  one (section 6.3), skips the module-installed check, and makes one RPC call
  per proposal when observing lifecycle.
- Error codes are listed per OpenAPI document, not per HTTP status.

**Not built:** the operator surface (WebAuthn signers, CI and delegated
signers with SEP-53 login were added on 2026-11-09, sections 10.9 and 10.10);
the Stellar TypeScript client; LIM-17 rate limits; the LIFE-6 sweep; pagination;
the pending-proposal limit; NET-6 rechecks and NET-14; `degraded` health;
Postgres TLS; metrics; deployment; testnet runs.

**Copied modules and owners.** `PROVENANCE.md` records every copied file with
its Guardian source path, commit and change. No owners are assigned (Q12).

**Recommendations.** Accept Decision 1b. Decide 1c on ownership and visibility
(Q5, Q12). Keep the prototype as the base for Phase 0 and fix the conformance
gaps first. Assign the second reviewer before more code is written; at Gate 0's
pace, unreviewed code accumulates faster than it can be reviewed.

### 10.6 Focused Phase 0: concurrency and authorization

Done on 2026-10-22 **[RAN]**, against the conformance gaps of section 10.5.
Each item names its test in the prototype.

- Create, approve, cancel and registration lock the session row inside their
  transaction and require the acting signer to still be in it; a revoked,
  rotated or signer-less session gets `authentication_failed` (section 4.3;
  `mutations_recheck_the_session_inside_their_transaction`).
- Verify locks the presented session before consuming the challenge; every
  transaction takes session, account and proposal locks in that order (section
  5.2). 60 mixed concurrent joins and mutations, repeated four times, produced
  no deadlock or storage error (`mixed_concurrent_joins_and_mutations_never_deadlock`).
- Registration validates existing settings instead of overwriting them and
  returns `409 account_settings_conflict` on a difference (Q14;
  `registration_validates_settings_and_keeps_pause`).
- Create locks the account row, returns an existing proposal before counting,
  and enforces an optional per-account limit; 12 concurrent creates against a
  limit of 3 created exactly 3 (`concurrent_creates_never_exceed_the_limit`).
- An approval cannot attach to a deleted and recreated proposal
  (`an_approval_cannot_attach_to_a_recreated_instance`).
- A TLA+ model of session join, rotation and revocation (`models/session-auth`)
  passes with the implemented design. Three broken variants each fail their
  invariant: skipping the in-transaction recheck, creating a session on a
  stale cookie, and consuming a refused join's challenge. Checking the signer
  limit against a count read before the transaction does not break the limit,
  because token rotation already makes the second of two joins fail with
  `session_changed`.

An independent review then found three defects in this work, each reproduced
and fixed with a regression test: a lagging Stellar RPC could make a proposal
look reset and get it deleted (now hidden but kept, Q15;
`lifecycle_matches_the_spec_except_recorded_deviations`); login checked expiry
against a time taken before the proof check (the clock is now read inside the
transaction after its locks; `a_challenge_that_expires_during_verification_is_refused`);
and the global challenge cap was checked under a per-client lock (now one
global lock; `the_global_challenge_cap_holds_across_clients`).

Still open from section 10.5: per-status error codes in OpenAPI.

### 10.7 EVM brought to Guardian parity early

Decision 2 put the production EVM port after Stellar launch. Because the
Gate 0 adapter already ran on the shared core, the server side was brought to
Guardian's behavior on 2026-10-22 **[RAN]**, ahead of plan, without changing
the transition rules of section 9.2:

- the validator's `isModuleInstalled` check at registration and create
  (`400 evm_validator_not_installed`);
- signer and threshold reads with Guardian's validation (no signers, a zero
  threshold or one above the signer count are rejected), shown in registration
  and proposals;
- uint256 nonces with their 192-bit EntryPoint key;
- execution detected at the finalized block (section 6.3), which Guardian does
  not do; create refuses a nonce already used at the latest block;
- executable returns every signature, following Q6's proposed answer.

A TypeScript client (`packages/evm-client`, adapted from Guardian's
`guardian-evm-client`) checks the EIP-712 challenge against the expected
deployment, chain and wallet before signing, validates every response, keeps a
Node cookie jar, and exposes `message` and `meta` on errors (EVM-10). Its
integration test signs with viem, an independent EIP-712 implementation, against
the server on Anvil. Not done: a browser smoke example, EVM usage discovery
(Q10) and the cutover itself. Section 10.17 records the later comparison with
Guardian and the run against the deployed contracts.

After the port, the two families' client-visible shapes were aligned so one
client type covers the common part: every proposal and bundle has `proposal_id`,
`account_id`, `network`, `account_address`, `payload`, `proposer` and
`signatures[{signer_id, kind, value, signed_at}]`, with family fields on top;
`value` keeps each family's encoding. Every domain's status block has
`deployment_id`, `session_ttl_seconds`, `networks[{name, ...}]` and `health`.
The signer-limit error is the common `session_signer_limit`, except that Stellar
keeps its spec's `stellar_session_signer_limit` (Q16).

 The model covers one session and
one browser; cookie ordering across tabs remains client work.

### 10.8 Review of the published prototype (2026-11-09)

A review of the published prototype against the Stellar spec found two
problems; both are fixed **[RAN]**.

**A stale cookie locked a browser out.** A browser that missed a verify or
logout response kept a token that was no longer current. Verify refused it with
`session_changed`, and so did logout, which never cleared it; the client cannot
delete an `HttpOnly` cookie, so the browser was locked out of that network until
the cookie expired, up to the 8-hour session lifetime. The "explicit reset" that
section 4.3 relied on was never defined. Logout now always returns 200 and
clears the cookie, and changes a session only when the cookie is still current
(section 4.3). The TypeScript client logs out and logs in once when verify
returns `session_changed`. Tests: `a_browser_left_with_a_stale_cookie_recovers_by_logging_out`
(end to end) and the client's `session recovery` tests.

**Most vector cases did not run.** The tests ran about 180 of the spec's 422
vector cases, and the summary's "passes the test vectors" read as all of them.
Every case for a built feature now runs: 262 cases in the Stellar crate's
vector tests, and the spec's logout and session-join cases against Postgres
(`crates/core/tests/postgres_session_vectors.rs`). The other 160 are listed in
the vector test's `NOT_RUN` table, each with a reason: WebAuthn signers (52) and
delegated signers (58) are not built, 44 are checks the client makes (digests,
AuthPayload assembly, challenge checks, entry decoding), and 6 are evidence
recorded by the vector generator. A coverage test fails when a case neither
runs nor is listed, when a listed prefix matches nothing, or when a group's case
count changes, so a regenerated vector file cannot drop or add cases silently.
To run the new cases offline, the access rules (acting signer, membership,
proposer) moved into pure functions in `network-api`, and Stellar's
create-request checks, rule reading, account code check and passphrase check
became pure functions the async flows call. No new defect was found by the
added cases.

### 10.9 WebAuthn (passkey) signers (2026-11-09)

Feature 001 (`speckit/features/001-stellar-webauthn-signers/`) adds passkey
signers to the Stellar family for login, session joins, create and approve
**[RAN]**. All passkey checks are in one pure module (`crates/stellar/src/webauthn.rs`):
strict XDR decoding of the assertion, strict client-data parsing, the challenge
compared as a string, flag checks, low-S and range checks, and P-256
verification over the WebAuthn prehash (spec SIG-4). The login and approval
paths dispatch to it; core and storage do not change. One interface change:
`Network::decode_login_proof` now receives the request's network, so the
LIM-3 size limit (`webauthn_sig_data_max_bytes`, default 4,096) is per network.

Evidence:

- the 50 offline WebAuthn vector cases and the passkey session join run; 315
  of the 422 vector cases now run, and the 107 not run are delegated-signer
  work (58), client work (44) and generator evidence (5);
- the generator's recorded crosscheck against the deployed verifiers replays
  offline: for all 58 results the argument hash and the coordinator's verdict
  match the recording, so no accepted approval is one the chain refuses (SIG-10)
  and no accepted login proof is one the verifier accepts as an authorization
  (AUTH-10);
- the local deployment of the verifier refuses both recorded login-proof
  probes with `Error(Contract, #3114)`, and returns `true` for the recorded
  positive control;
- on the local network, an Ed25519 key and a passkey collect a proposal on an
  account with a threshold policy of 2; a submission with one signature is
  applied and fails, and the submission with both executes. The test-only
  submission harness builds the V2 entry, the auth digest and the AuthPayload in
  host order, each checked against the spec's vectors;
- 16 end-to-end tests cover login, refusals, approvals, create, the PROP-16 and
  PROP-13 cases, the AS-5.4 swap attempt and session joins.

Found during the work: the account contract canonicalizes signer keys through
the verifier at construction, so an `unsupported` signer cannot be created on
chain with the pinned verifiers; the AS-14 case is produced by running the
coordinator with an allowlist that lacks the WebAuthn hash. Client data is
parsed as SIG-4 requires, including deeply nested members other than `type` and
`challenge`, which are skipped. A manual testnet workflow
(`.github/workflows/testnet-stellar.yml`, renamed in section 10.10) runs the SC-006 scenarios; it has not
run yet and needs the `STELLAR_TESTNET_SOURCE_SECRET` repository secret.

### 10.10 Delegated (G-address) signers (2026-11-09)

Feature 002 (`speckit/features/002-stellar-delegated-signers/`) adds classic
Stellar accounts as signers **[RAN]**:
- SEP-53 login, with the classic account read after the proof and before the
  session limit;
- registration by a delegated signer;
- delegated authorization entries as the proposer's first signature and as
  approvals, with every check of SIG-5 to SIG-7;
- `delegated_auth_entry_xdr` in the bundle.

All entry checks are in one pure module, `crates/stellar/src/delegated.rs`. The
async flows only read the chain, and core and storage do not change.

Evidence:

- Vectors: all 58 delegated-related cases run, including the app's golden
  preimage. 373 of the 422 cases now run; the 49 not run are client work (44),
  generator evidence (4) and the NET-14 archival read the coordinator does not
  make (1).
- Worked examples: both of §7.10's V1 and V2 worked examples are reproduced byte
  for byte, by the pure module and by the test harness's entry builder.
- On the local network:
  - an Ed25519 key and a wallet co-sign a transfer on an account with no
    policies (AS-8); submitting without the wallet's entry traps on chain, and
    submitting with both entries executes;
  - reusing the consumed delegated nonce is refused with the wallet's `G…`
    address;
  - a wallet-only account executes with a V2 entry (AS-9);
  - the genuine AS-14 case runs, with a `Delegated(C…)` signer shown as
    `unsupported`.
- Refusal classes, each shown to write nothing:
  - a bad SEP-53 proof;
  - the multi-key account;
  - an RPC failure at sign-in (the challenge stays usable);
  - a full session joined by a missing account (the account error is reported,
    not the limit);
  - entry structure, signature, expiration and nonce failures;
  - a wallet account changed or merged after sign-in;
  - the pause gate, which comes after the entry checks.

Recorded deviation: at create, the delegated classic account and nonce are read
in a separate call after the signature check, rather than batched into the
verifier-instance call that Table 6-2 and CHAIN-11 suggest (a SHOULD). This
keeps PROP-19's error order exact at the cost of one call.

The testnet workflow (`.github/workflows/testnet-stellar.yml`, renamed from
`testnet-webauthn.yml`) now also runs the delegated scenarios, with
friendbot-funded wallets created per run. It has not run yet.

### 10.11 Stellar TypeScript client (feature 003)

`packages/stellar-client` implements the client API of the Accounts UI spec
(CLIENT-1 to CLIENT-14) for the Stellar family:

- `GuardianStellarClient` with login per CLIENT-6, the proposal operations, and
  validation of every request and response;
- the byte-exact helpers (account, signer and proposal ids, the session message,
  the SEP-53 hash, the WebAuthn challenge, sig data and DER conversion).

Its one runtime dependency is `@noble/hashes`. It uses no Stellar SDK objects.
The request, cookie-jar, error-parsing and lock code moved into a private
package, `packages/client-core`, that both TypeScript clients bundle into their
builds. The EVM client keeps its names and behavior.

Decisions:

- On `session_changed` the client throws and does not retry (CLIENT-10). The app
  recovers with logout and login, the explicit reset of section 4.3. The EVM
  client was aligned after feature 006: it throws too, and takes the same
  per-network lock (`guardian-coordinator:evm:<chain>`).
- The auth digest, the `AuthPayload` and delegated entries stay with the app
  (APP-7, APP-14, APP-19). The client ships only the signer interface, no
  wallet or passkey implementations.
- Verify and logout run one at a time per family and network across tabs, under
  the Web Lock `guardian-coordinator:stellar:<network>`. The lock covers only
  those requests, never the signer prompt. Without the Web Locks API, ordering
  holds within one page.

Evidence:

- Vectors: the 11 `signin/client-` cases run in the client's tests, and the Rust
  coverage test checks that the TypeScript test exists. 384 of the 422 cases now
  run; the 38 not run are app submission work (33), generator evidence (4) and
  the NET-14 archival read (1). The client's test support also reproduces all 12
  `auth_digests/` cases and the §7.10 V2 entry.
- Local network, from Node: login with all three kinds into one session. One
  proposal on an account with an Ed25519 key, a passkey and a wallet collects all
  three signatures. The bundle has the right shape. Cancel removes the proposal.
- Chromium: two tabs logging in at once end with both signers in one session in
  20 of 20 runs; without the lock the first run already loses a signer. A logout
  racing a login leaves both tabs seeing the same session. A virtual
  authenticator's passkey, with the browser's own client data and DER
  signatures, logs in and approves.

### 10.12 RPC endpoint identity and health (feature 004)

- Each RPC URL's identity (Stellar `getNetwork` passphrase, EVM `eth_chainId`) is
  checked before its first read and rechecked by the background probe at
  `GUARDIAN_RPC_IDENTITY_RECHECK_SECS` (default and maximum one hour, NET-6). A
  URL found serving another network is skipped until a recheck passes; a check
  that fails for a transport reason marks nothing and is retried. Requests never
  wait for a recheck. The rules live once in `network-api` (`EndpointIdentity`)
  and both RPC clients use them.
- The probe reads every URL concurrently, each within its own time budget, so
  one hung URL makes a network `degraded`, not `unavailable`. Status adds
  `rpc_urls_usable` and `rpc_urls_total`; no URL appears in status or logs. The
  HTTP client libraries' events are dropped by a filter that `RUST_LOG` cannot
  override, because they name hosts. A matching verdict older than two hours
  (every recheck failed for transport reasons) is checked again before use.
- NET-14: at startup the coordinator reads `CONFIG_SETTING_STATE_ARCHIVAL` for
  each Stellar network (one 30 s budget) and refuses to start when the maximum
  proposal lifetime exceeds `maxEntryTTL`; a failed read starts with a warning.
  The probe re-reads it hourly and logs an error if a network upgrade lowered it.
  `M = maxEntryTTL` is accepted: the host allows `E ≤ A + maxEntryTTL − 1` for an
  applying ledger `A ≥ L + 1`.
- Evidence: unit tests of the endpoint rules; stub-server tests for both RPC
  clients (mismatch never read, recovery, transport retry, a hung URL, no URL in
  logs); e2e tests through an RPC proxy on the local networks; the
  `live/state-archival-settings` vector (385 of 422 cases now run).

### 10.13 Rate limits and background sweeps (feature 005)

- Per-address limits on every family route (a burst per address and route
  template, a sustained rate per address) run before the body is read; the
  LIM-17 limits run before any chain read: verify per (address, family,
  network, signer id) after the signer id is parsed and before the challenge is
  consumed; register per session and per (account, address); create and
  approve per session. No limit is keyed by a signer or account alone (SEC-15).
  Limits are per instance, divided by `GUARDIAN_MAX_REPLICAS`, as in Guardian.
- A background sweep per (family, network), hourly by default, deletes expired
  proposals with their signatures in batches of 500, using a new
  `Network::expiry_cutoff`: the latest ledger for Stellar (`E ≤ L`), the clock
  for EVM. A failed cutoff read deletes nothing. A session-level advisory lock on
  a dedicated connection keeps one instance per network. The 720-ledger reset
  rule only hides proposals (Q15), so the sweep does not delete them either.
  A separate task, under its own lock, deletes expired challenges and expired or
  revoked sessions.
- Evidence: unit tests of the limiter and keys; e2e tests of each LIM-17 limit
  (a refused verify leaves the challenge open); Postgres tests of the sweep
  (identity filter, failed cutoff, a held lock, batches, sessions and
  challenges).

### 10.14 Operator login and account pause (feature 006)

- Operators log in with Ed25519 keys listed in a JSON allowlist
  (`GUARDIAN_OPERATOR_ALLOWLIST_PATH`): a 300-second single-use challenge whose
  text starts with `Guardian Coordinator Operator Login v1` and names the
  purpose and deployment, so no signer proof can serve as an operator proof or
  the reverse. Challenges are stored only for listed keys, bounded per client
  address and in total, and at eight per (key, address) the oldest is replaced,
  so another address can neither evict an operator's challenge nor fill the
  store with random keys. Filling the total with listed keys needs about 157
  distinct client addresses, which the ingress requirement (section 10.13)
  keeps from being spoofed.
- The allowlist is read on every operator call; a key no longer listed revokes
  all of its sessions on its next call, and an unreadable file refuses everyone.
  Permissions are `dashboard:read` and `accounts:pause` (`stats:refresh` is not
  needed: there are no cached statistics).
- Pause and unpause run under `FOR UPDATE` on the account row, which create
  (`FOR UPDATE`), approve and cancel (`FOR SHARE`) also lock, so a committed pause
  orders every later mutation; the first pause wins; each call writes an
  `operator_actions` row in the same transaction. The existing pause gate stays
  the only place that refuses mutations.
- Operator routes are mounted outside CORS, refuse unlisted `Origin` headers, and
  share the per-address rate limits; operator verify has its own per-key limit.
- Evidence: unit tests (message, allowlist, cursor, origins); Postgres tests
  (challenge bounds and eviction, single-use login, first-writer pause, audit,
  pause waiting on a held row); e2e on the local network (login refusals, proof
  separation, revocation on removal, broken allowlist, permissions, origins,
  pause and unpause of a Stellar account, cursor pages). EVM pause is not run end
  to end because the fixture has one EVM account shared by parallel tests; the
  gate is family-neutral.

### 10.15 Platform readiness (feature 007)

- Postgres TLS follows libpq `sslmode` as Guardian does (`disable`, `require`,
  `verify-ca`, `verify-full` with `sslrootcert`); every other form that could
  silently downgrade is refused at startup. Migrations, the pool and the sweep's
  dedicated connection share one connector (ported from Guardian, see
  `PROVENANCE.md`).
- Every request is bounded (`GUARDIAN_REQUEST_TIMEOUT_SECS`, default 30) and
  answers `504 request_timeout`, retryable with an unknown outcome; statements
  time out two seconds earlier. A timed-out handler keeps running to its end, so
  no transaction is cut off with its connection. A handler that panics answers
  `500 internal_error` with the common body, and a path parameter that cannot
  be decoded answers `400 invalid_input`. The timeout answer of a public route
  carries the CORS headers. SIGTERM flips `/ready` to 503
  for a readiness delay, then closes the listener, drains in-flight requests for
  `GUARDIAN_SHUTDOWN_GRACE_SECS` and exits.
- Prometheus metrics on a separate listener, behind a bearer token unless bound to
  loopback,
  with the labels of section 8: HTTP requests, latency and in-flight by
  operation; RPC calls, latency, fallbacks and identity mismatches; network
  health, usable URLs and observation age; rate-limit refusals; sweep runs and
  deletions; proposal deletions by reason; refused lifecycle reads; pool
  connections; operator actions.
- A pinned two-stage image (non-root, `libpq5`, CA certificates) and a workflow
  that smoke-tests it on pull requests and pushes it to a private GHCR package.
- Evidence: TLS tests against a TLS Postgres for every mode on both connection
  paths; a metrics e2e test that checks every name and that no label carries an
  identifier; an image smoke test including the SIGTERM drain; a restart test
  that kills the server binary ten times at random points under 20 concurrent
  writers, checks the storage invariants after each kill, reads back every
  acknowledged proposal, and checks that a request held at the RPC during
  SIGTERM completes while `/ready` reports 503.
- The publish job rebuilds the image from the same commit with the build cache
  rather than pushing the smoke-tested image, so the pushed image is not
  byte-identical to the tested one. Accepted for Gate 0; a release process would
  promote the tested digest.

### 10.16 Stellar acceptance scenarios on the local profile (feature 008)

- The Stellar spec's SC-1 asks for every scenario of its section 9.2 on the
  local profile in CI. `crates/server/tests/acceptance_map.rs` now lists the 59
  numbered steps of AS-1 to AS-24 with the test that covers each, and fails
  when a step has no test or a row names a test that no longer exists.
- Twenty-eight steps had no local end-to-end test, or only a partial one; they
  are in `crates/server/tests/stellar_acceptance.rs`. The ones that change chain state
  (nested call, consumed nonce, failed submission, signer removed and added
  after create) deploy their own smart account from a source account funded
  through Friendbot, and sign the account's entry with the rule's keys outside
  the coordinator.
- The scenarios exposed two conformance defects, both fixed:
  - a session token of one network presented in another network's cookie
    answered `authentication_failed`; it now answers
    `403 stellar_session_network_mismatch` after the acting-signer check
    (SESS-8, AUTHZ-8 step 4). EVM keeps `authentication_failed`;
  - `/status` listed a family with an empty network list; a family with no
    configured network is no longer in `domains` (STATUS-2).
- `crates/server/tests/stellar_round_trips.rs` counts RPC calls per operation
  against the spec's Table 6-2 (SC-4). Every operation is within it except
  create by a delegated proposer, which makes one `getLedgerEntries` more
  (section 10.10).
- The end-to-end helper that makes auth digests produced only 256 distinct
  values on a microsecond clock, so tests sharing a database could meet on one
  proposal; it now produces unique digests.
- Not done: a testnet run (the runner now also lists the scenarios that deploy
  their own accounts, and has never run), the smoke example (SC-7) and latency
  measurement (SC-6).

### 10.17 EVM compared with Guardian and run against the deployed contracts (2026-11-12)

- An independent comparison of `crates/evm` with Guardian's EVM module found
  the login digest, signature recovery, the five contract calls and their
  decoding, nonce handling, the proposal id, membership and approval rules
  equivalent or stricter. One logic gap was closed: a create for an id whose
  stored proposal had expired returned the expired proposal; it is now deleted
  in the create transaction and a new one stored, as Guardian does, and expired
  proposals no longer count against the per-account limit. The signer limit is
  1024, as in Guardian (it was 64).
- The spec's EVM requests (EVM-1 to EVM-11) are met. `domains.evm.networks` is
  now ordered by chain id, and the EVM client has a README checked against its
  exports (EVM-10).
- `scripts/test-evm-real.sh` runs the flow against the contracts the Accounts
  UI deploys (OpenAccount factory, `ERC7579MultisigValidator`, EntryPoint
  v0.9) on a local fork of Sepolia: an account is created through the factory,
  registration reads the real module, signers and threshold, a proposal for a
  real user operation hash collects two signatures, one signature alone is
  refused by the EntryPoint (`AA24`), the bundle executes through
  `handleOps`, and the coordinator drops the proposal once the block is final.
  The account's nonce key is the validator address, so the key is wider than
  64 bits. The script needs a Sepolia RPC and is not in CI.
- Open: a setting for the block tag used for finality on chains without
  `finalized`, skipping an RPC URL that timed out, an operator reset for an
  account whose validator changed, and multicall for lifecycle reads.

## 11. Future convergence with Guardian (non-goal)

A merge back into Guardian is not planned: the interface is designed for
coordinators, and Miden custody doesn't fit it. If both repositories keep
carrying the same infrastructure fixes, extract those modules (rate limiting,
body limits, client IP, error envelope, operator login) into versioned crates
both depend on. Decide this from how often fixes are duplicated, not up front.

---

## 12. Open questions

**Resolve before dependent production implementation (none were resolved during Gate 0; they need people, not code):**

| # | Question | Proposed answer | Needs |
|---|---|---|---|
| Q1 | Accept the session-race amendments to SESS-6, SESS-11 and SESS-16? | keep multi-signer sessions; use `session_changed` without cookie replacement on a stale-token verify; logout always clears the cookie; atomic challenge consumption and mutation; serialize browser verify and logout across tabs and test recovery by logout and login | Accounts UI, session reviewer |
| Q2 | Pause only, keeping `GUARDIAN_ACCOUNT_PAUSED`? | yes; pause orders coordinator mutations but does not revoke approvals or prevent on-chain submission | Accounts UI, operators |
| Q3 | List pagination from v1, against PROP-22? | cursor over `(created_at, proposal_id)` with `next_cursor`; amend client and acceptance requirements | Accounts UI |
| Q10 | Is Guardian EVM used in production, by which clients and deployments? | establish during Gate 0; inspect stored expirations with operators; unknown usage is not evidence of no users | Accounts UI, product, operators |
| Q12 | Who owns the coordinator and copied-module security fixes? | assign named maintainers, reviewer and operational owner; record both-product applicability and resolution for each security fix. Gate 0: copied files changed 3 times in 3 months in Guardian, once for a security fix (section 2.3). Still unassigned | leads |

**Resolve at Gate 0 exit:**

| # | Question | Proposed answer | Needs |
|---|---|---|---|
| Q5 | Repository placement, name and visibility? | Gate 0 found no technical difference between D and F (section 2.3); decide on ownership, visibility and history. A separate repository remains preferred for independent ownership | leads, maintainers |
| Q13 | Add `404 not_found` for paths that are no operation? | yes; the Stellar spec requires JSON for every non-2xx but defines no code for this case (section 4.5) | Accounts UI |
| Q15 | Hide but keep, instead of deleting, a proposal whose creation ledger is more than 720 above the latest ledger? | yes; a lagging RPC produces the same observation as a network reset, and RFC 6.3 preserves on uncertainty. LIFE-13 and the vector `expiry/lifecycle-ledger-reset` say delete | Accounts UI |
| Q16 | Replace `stellar_session_signer_limit` with the common `session_signer_limit`? | yes; the limit is a core session rule, and EVM already uses the common code | Accounts UI |
| Q14 | Add `409 account_settings_conflict` for a registration whose settings differ from the stored ones? | yes; REG-7 makes registration idempotent but does not say what a differing second registration does (section 10.6) | Accounts UI |

**Time-box or resolve before the relevant release:**

| # | Question | Proposed answer | Needs |
|---|---|---|---|
| Q4 | Would a third-family paper exercise expose an important limitation? | optionally spend at most half a day on Solana or another likely next family; record limitations without changing the core for hypothetical requirements; not a Stellar launch gate | product, implementer |
| Q6 | Remove EVM's executable threshold check? | proposed removal is consistent with Decision 0, but requires explicit client acceptance and a documented behavior change before the port; returning signatures alone does not establish client compatibility | Accounts UI |
| Q7 | Environment variable prefix? | retain `GUARDIAN_` for genuinely shared settings; document coordinator-only settings and defaults before deployment | operators |
| Q8 | Fix existing EVM defects in Guardian now? | yes, as separate bounded fixes with regression tests; do not couple them to completing the coordinator | team |
| Q9 | Is an external audit required before production, and what is its scope? | make the requirement and booking decision during Gate 0; any required audit result is a launch gate | security, leads |
| Q11 | Quorum reads across RPC providers? | out of scope for v1; explicitly retain the RPC trust assumptions, consistency checks and uncertainty behavior in section 6 | security |

---

## 13. Risks

| Risk | Mitigation |
|---|---|
| The interface fits only Stellar | exercise real Stellar and EVM paths in Gate 0; keep family-specific behavior outside shared handlers; postpone speculative third-family abstractions |
| ~~Gate 0 cannot finish in one week~~ | did not occur: Gate 0 finished in one day (section 10.5) |
| Unreviewed code accumulates faster than it can be reviewed | assign the second reviewer before Phase 0 code; fix the section 10.5 conformance gaps before new features; keep each flow reviewable on its own |
| Copied infrastructure needs more adaptation than expected | copy only what the slice requires; measure retained work and revise repository choice and estimates |
| Infrastructure fixes diverge | named owners and source provenance for copied modules; track security-fix applicability and resolution for both products |
| A session race loses browser access to joined signers | explicit stale-token conflict, atomic mutation, cross-tab ordering, response-order tests and session model checking |
| Delete and recreate races attach work to a different proposal | immutable proposal instances and instance-bound approvals and lifecycle deletion |
| A single RPC outage removes all networks from service | shared readiness separated from cached per-network health; outage-isolation tests |
| RPC observations cause premature deletion | per-network finality policy, observation consistency checks and preservation on uncertainty; malicious RPC remains a declared trust risk |
| EVM consumers or long-lived proposals make the transition longer | discover usage during Gate 0; dual-service clients; shutdown based on actual inventory; rollback retains both inventories |
| Stellar protocol upgrades invalidate vectors or supported formats | track the spec's protocol and library pins; regenerate vectors with Accounts UI and verify both client and server before upgrading |
| The normative Stellar spec is private | Appendix C summarizes it; agree on vendoring the revised requirements before treating the public RFC as sufficient implementation input |
| Audit or reviewer availability delays launch | resolve review ownership and audit requirements during Gate 0; record external lead time separately from engineering effort |

---

## Appendix A: Claim tags

**[RAN]** records the original author's command-based evidence dated
2026-10-22. Gate 0 claims tagged **[RAN]** were produced by the prototype's test
scripts on 2026-10-22 and are reproducible from its repository; they have not
been independently reproduced. **[READ]** records inspection of the cited source at `07623a22`.
**[INFERRED]** means reasoned, not directly verified. Historical counts and
command claims are retained from revision 2 and were not all rerun for revision
3. New design requirements are proposals, not claims of implemented behavior.
Linked external documentation supports the Cargo and Ethereum distinctions.

## Appendix B: Phase 1 estimate detail (revision 3, superseded)

The allowances below are kept for reference. Section 10.4 replaces them with
the post-Gate 0 estimate.

| Work package | Engineer effort |
|---|---|
| Config, strkey, signer and account ids, strict XDR/base64/hex decoding, Stellar error codes | 3 days |
| Soroban RPC client: passphrase check, ordered fallback, batching, view simulation, ledger keys, rule decoding | 4 days |
| Proofs and signatures: Ed25519 strict, WebAuthn P-256, SEP-53, delegated entries V1/V2 | 4 days |
| Registration, create, approve, lifecycle on the core | 4 days |
| TS client with response validation, Node cookie jar, helpers, vectors | 3 days |
| OpenAPI, docs, operator dashboard views | 2 days |
| Local Stellar network in CI, AS-1 to AS-24, smoke example | 1.5 weeks |
| Review and fix rounds | 1 week |
| **Total** | **32.5 days = 6.5 five-day working weeks** |

The total is 20 days + 7.5 days + 5 days. Review and fix rounds include the
implementer's remediation time; the second reviewer's availability is a separate
assumption. These inherited task allowances require re-estimation against the
revision 3 scope at Gate 0, particularly session integration and RPC consistency.

## Appendix C: Stellar requirements, public summary

The existing Accounts UI spec asks for the behavior below. Proposed coordinator
amendments are listed in section 9.1 and require agreement before replacing the
existing requirements:

- **Operations**: status; challenge, verify, logout; register account; create,
  list, get, approve, executable, cancel proposals. HTTP only.
- **Networks**: only operator-configured networks (name, passphrase, ordered RPC
  URLs, verifier code-hash allowlists, maximum proposal lifetime in ledgers); no
  RPC URL or passphrase from clients; each RPC URL's passphrase checked before use.
- **Signers**: Ed25519 and WebAuthn (P-256) signers checked by allowlisted
  verifier contracts, recognized by code hash; classic `G…` accounts whose
  master key alone can approve, signing with SEP-53 for login and with a separate
  authorization entry for approval. Every other signer is `unsupported`.
- **Proposals**: the client states the facts (account, context rule, entry nonce,
  expiration ledger, auth digest) and sends the unsigned entry and payload, both
  kept opaque. Guardian reads the named rule from chain, snapshots its signers,
  verifies every signature against the digest, and returns every collected
  signature with what the client needs to assemble the call. No readiness check.
- **Lifecycle**: expired at or after the expiration ledger; consumed when the
  entry's nonce ledger entry exists; deleted lazily and by an hourly sweep;
  cancel deletes only the coordinator's copy.
- **Sessions**: one per network per browser, several signers each; proofs
  domain-separated from approvals in both directions; deployment id in every
  login message.
- **Testing**: test vectors for every byte-level computation; 24 acceptance
  scenarios on a local network and on testnet.

## Appendix D: Revision history

### Revision 5 changes

| Trigger | Change |
|---|---|
| A stale cookie locked a browser out; "explicit reset" undefined | logout always clears the cookie (sections 4.3 and 5.2, SESS amendment row, Q1); client recovery by logout and login; section 10.8 |
| Most vector cases did not run | every case for a built feature runs, the rest are listed with reasons, and a coverage test pins the file (section 10.8) |
| Prototype published | header points at the private repository |
| WebAuthn signers built (feature 001) | section 10.9; `decode_login_proof` receives the network; not-built list updated |
| CI added | `.github/workflows/ci.yml` runs every suite; not-built list updated |
| Delegated signers built (feature 002) | section 10.10 with the CHAIN-11 SHOULD deviation; testnet workflow renamed; not-built list updated |
| Stellar TypeScript client built (feature 003) | section 10.11; shared client core; cross-tab ordering tested in Chromium |
| Prototype's `GATE0.md` removed (2026-12-01) | section 10.5 is the Gate 0 report, with each criterion's evidence test; section 10.6 names the tests behind each Phase 0 fix |

### Revision 4 changes

| Trigger | Change |
|---|---|
| Gate 0 completed | executive summary, section 10.2 and new section 10.5 with results, conformance gaps, what is not built and recommendations |
| Interface built and exercised | section 3.3 replaced with the as-built design and its deviations from the revision 3 sketch; section 3.4 wiring updated; `ReadContext` and `expiry_cutoff` recorded as not yet built |
| EVM adapter found two interface gaps | `admit` receives stored settings; `register` receives the request (section 3.3) |
| D versus F measured | section 2.3 evidence; Decision 1c and Q5 updated: decide on ownership and visibility |
| Decision 1b evidence | proposed for acceptance (section 2) |
| Unknown paths had no error code | proposed `404 not_found` (sections 4.5 and 9.1, Q13) |
| Focused Phase 0 | section 10.6: conformance gaps closed except EVM finality and per-status codes; session TLA+ model; Q14 |
| Review of Phase 0 | three defects fixed (section 10.6); Q15 |
| EVM parity early | section 10.7; Decision 2 note |
| Family alignment | common proposal, bundle and status skeleton (section 10.7); Q16 |
| Health states partly built | section 4.2 notes `degraded` is not built |
| Estimates | section 10.4 revised: 5.5 to 8 weeks to Stellar launch; Appendix B marked superseded |
| Review capacity | new risk: unreviewed code outpacing review |

### Revision 3 changes

| Review point | Change |
|---|---|
| Service separation bundled with repository commitment | separate service retained; repository and exact interface provisional until Gate 0 |
| Workspace constraints overstated | distinguish optional version inheritance from shared lockfile; evaluate an independent workspace in the same repository |
| Gate 0 measured compilation and copied lines | require executable Stellar and EVM slices, persistence, concurrency, generated OpenAPI and outage isolation |
| Core designed ahead of demonstrated needs | deliver complete flows; optional third-family review is time-boxed and not a launch gate |
| Concurrent joins can replace the cookie with a new single-signer session | propose `session_changed`, atomic challenge consumption and mutation, cross-tab ordering and explicit recovery; amend the source requirements |
| Storage table omitted capacity and recreation races | serialized admission limits, immutable internal instance IDs and transactional authorization checks |
| One network outage fails process readiness | separate shared readiness from cached per-network health and freshness |
| Finalized and safe treated interchangeably | explicit per-network deletion policy and observation context; preserve on uncertainty |
| Threat model promised no movement of funds | bound the claim to authority granted by valid signatures; document confidentiality, replay and client obligations |
| EVM drain assumed a maximum TTL already existed | inventory stored expirations; dual-service origin routing; conditional shutdown and rollback preserving both inventories |
| Estimate summed to five weeks incorrectly | 32.5 days of Stellar work, 10 to 11.5 weeks of sequential planning allowance; remove statistical confidence labels |
| Ownership and adoption discovered late | require owners and EVM usage discovery in Gate 0; set audit lead-time decision early |

### Revision 2 changes from revision 1

This table records the historical revision 2 changes. The revision 3 decisions
above and the current sections supersede conflicting earlier choices.


| Review point | Change |
|---|---|
| Decision 1 bundled three decisions; Option E (same-workspace binary) missing | Decisions 1a, 1b, 1c (section 2); Option E added and argued against (section 2.3) |
| Fork-and-delete cost unmeasured | Gate 0 (section 10); seeded copy instead of a git fork (section 2.2) |
| Trait unusable for a multi-family binary; untyped returns | monomorphized routers with a closed list and a `FamilyRuntime` adapter (section 3.4); typed associated types with `ToSchema` (section 3.3) |
| Registration needs a request body and per-account settings | `RegisterRequest`, `AccountSettings` |
| Challenge format differs per family | `challenge_view`; core keeps nonce, times and deployment id |
| `admit_proposal` did too much | split into `admit_facts`, `read_snapshot`, `verify_signature` |
| `lifecycle` and `sweep_expired` overlapped | `liveness` for lazy checks; sweep by SQL over indexed expiry columns plus `chain_head` |
| Membership needs a typed view | `SnapshotView` |
| Error registration, config validation, timeouts missing | `NetworkError`, `from_config`, `ReadBudget` |
| Multi-signer acting signer unclear | acting `signer_id` per request (sections 3.2, 4.3) |
| Session hard parts unnamed; rotation race | section 4.3; race is Q1. A read-only grace window is not adopted: the Stellar spec forbids replaced tokens (SESS-16) |
| "Challenges never evicted" ambiguous | "never evicted before expiry; expired ones reclaimed" |
| Concurrent identical creates | section 4.4: by design, create never merges signatures |
| Approve vs delete race | section 4.4 and the atomic-unit table (section 5.2) |
| No cutover plan | section 9.2 (drain, sessions not migrated, operator keys, rollback, dated removal) |
| No threat model | section 6, including RPC trust and finality |
| Operator login one sentence | section 7: reuse the dashboard flow, permission vocabulary, key ceremony |
| Release semantics, deregistration | pause only; deregistration out of scope (section 7) |
| Status readiness, API versioning, observability | sections 4.1, 4.2, 8 |
| Estimates inconsistent, OpenAPI unmentioned, reviewer assumption | P50 / P80, corrected Appendix B, OpenAPI included, second reviewer stated (section 10) |
| Test strategy for Postgres-only | section 5.3 |
| Terminology drift, "coordinator" vs `coordination/` | glossary |
| §4.6 simulation wording | Decision 0 wording |
| Baseline was an unmerged branch; 27 vs 26 files | re-pinned to `main` at `07623a22`; counts recomputed there (97 of 200 files import Miden on `main`) |
| Private Stellar spec | Appendix C; risk row |
| Blocking open questions | Q1 to Q4 blocking before Phase 0 |
| Owner and date for EVM removal (section 6.3 of revision 1) | dated removal, no named owner (section 9.2 step 4) |
