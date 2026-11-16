# Guardian Coordinator: a separate service for EVM and Stellar multisig proposals

**Status:** proposal for review · **Date:** 2026-10-23 · **Full design:** [RFC 0003, revision 4](0003-guardian-coordinator.md)

## In one paragraph

The Accounts UI wants Guardian to coordinate multisig proposals for Stellar
smart accounts, the way it already does for EVM. We propose a separate service,
the **Guardian Coordinator**, with one shared core and a module for each chain
family. Guardian would remain focused on Miden. A prototype runs Stellar and
EVM flows on local networks through the same core. We are asking for agreement
on this service boundary and architecture, plus decisions on repository
placement and maintenance ownership.

## Why not just add Stellar to Guardian?

Guardian is really two products in one server:

- **Miden custody:** Guardian holds account state and its history, and signs
  acknowledgements. This is most of the code.
- **EVM coordination:** Guardian only collects and checks signatures for a
  proposal and reads chain state. It stores sessions and proposals, but does
  not hold account state or write to a chain.

Stellar is the second kind. Adding it the way EVM was added would make the
coordination part bigger while keeping it tied to Miden. Today the server won't
start without a Miden node, even for EVM-only use, and EVM proposals are stored
in Miden-shaped tables. EVM has received little feature maintenance since it
landed, and review found a broken smoke test and a race that can lose
signatures. Separating the service removes the Miden dependency. Maintenance
ownership and acceptance tests are still needed to keep it working.

## What we propose

One service, one shared core, one Rust module (crate) per chain family. The
intended division of responsibility is:

- **The core** handles login sessions, proposal and signature storage, errors,
  rate limits, health and API documentation. It deletes proposals when
  chain-specific checks establish expiry or execution.
- **Each chain family** (Stellar, EVM, later others) plugs in only what is
  specific to it: how signers prove who they are, how signatures are checked,
  and how to read the chain.
- **The coordinator never** builds, signs or submits a transaction, never
  interprets the proposal payload, and never decides whether "enough people
  signed". The chain enforces that when the transaction is submitted.

Clients construct transactions, validate what users are asked to sign,
determine whether enough signatures have been collected, and submit to the
chain. Accounts UI must agree to these responsibilities, including the removal
of Guardian EVM's existing readiness check.

Clients see a common API structure, with family-specific fields:

| | Same for every chain | Different per chain |
|---|---|---|
| Routes | `/{family}/auth/...`, `/{family}/accounts`, `/{family}/proposals/...` | `family` is `stellar` or `evm` |
| Login | challenge, sign, get a session; one session can hold several signers | what you sign: a text message for Stellar, EIP-712 for EVM |
| Proposals | create, list, get, approve, get all signatures, cancel | the fields that describe the transaction |
| Errors | one `{code, message, meta}` format and shared error codes | additional family-specific codes |

## What we already know (from the prototype)

We built a prototype in its own repository to test the idea before asking for a
decision. In about two days of AI-assisted work:

- **Stellar flows run** on a local Stellar network running the real
  account contracts, for Ed25519, passkey and wallet signers: login, registering an account,
  creating and approving proposals, getting the signatures for submission,
  cancel and expiry. Every Accounts UI test vector case for a built feature
  runs in the tests (385 of 422, with passkey and wallet signers, the
  TypeScript client and the archival-settings check added); the other 37 are
  submission steps the app performs and evidence recorded by the vector
  generator.
  Each is listed with its reason.
- **EVM flows run** through the same core, with a TypeScript client tested
  against a local EVM chain using mock contracts. Adding EVM needed two small,
  general changes to the shared interface and no chain-specific code in the
  core. The flow has since been run against the deployed OpenAccount factory,
  ERC7579MultisigValidator and EntryPoint v0.9 on a local Sepolia fork
  (`scripts/test-evm-real.sh`, commit `e5aa10c`).
- **Concurrency tests cover** preserving simultaneous approvals, competing
  joins to an existing session, and mutations racing with revocation. A formal
  model (TLA+) checks selected session rules. The Stellar TypeScript client
  orders logins and logouts across browser tabs; in Chromium, two tabs logging
  in at once kept both signers in 20 of 20 runs.
- **Outage tests show** that when one network's RPC is unavailable, the other
  keeps serving and failed reads do not delete proposals.

These results support the architecture. Production review and validation remain.

## Repository choice and operating costs

The first prototype slice copied about 8% of its Rust code from Guardian,
including HTTP middleware, secret wrappers and migration infrastructure. The
EVM TypeScript client was later adapted from Guardian too. Each copy needs an
owner who tracks and applies relevant Guardian security fixes.

A separate service also needs its own deployment and release process. It can
live in a separate repository or in an independent workspace inside Guardian's
repository. The prototype found no dependency conflicts that favor either
option. A separate repository is preferred for independent ownership and
access, but that choice remains open.

## Plan and estimate

The RFC currently allows **5.5 to 8 working weeks to Stellar launch**, including
implementation, review and testnet validation. This assumes one engineer using
implementation tools and a second reviewer available about one day a week.
The sequential allocations are:

| Step | Planning allowance |
|---|---|
| Shared core ready for production: operator tools, limits, cleanup, RPC consistency, deployment and review | 1.5 to 2.5 weeks |
| Stellar ready for production: passkey and wallet signers, TypeScript client, remaining tests, testnet and review | a further 4 to 5.5 weeks |
| EVM transition after Stellar launch: remaining review, browser example and migration support | a further 0.5 to 1 week of engineering; migration timing depends on current users and outstanding proposals |

These are the RFC's planning allowances, not delivery commitments. External
approvals and any required audit add time. Existing EVM users must be identified
before setting a migration date. Guardian's EVM service stays available through
the transition.

## Decisions we need

- Agree on the separate service and shared core with one module per family.
- Agree with Accounts UI on client responsibilities and the API changes.
- Choose repository placement and name the maintainers, including an owner for
  copied security fixes.
- Commit reviewer time and decide whether an external audit is required.
