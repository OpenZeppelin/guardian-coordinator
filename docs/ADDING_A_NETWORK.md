# Adding a network family

A family is one kind of chain (Stellar, EVM; later perhaps Solana). Each one
is a crate under `crates/`, a Cargo feature of the server, and a configuration
file chosen at run time. This page is the checklist for adding one.

## How families are packaged

- **One repository.** Every family lives here, next to the code they share.
  `CODEOWNERS` can name owners per `crates/<family>/`.
- **Cargo feature per family, all on by default.** `cargo build
  --no-default-features --features stellar` builds a Stellar-only binary. A
  build with no family fails to compile.
- **Configuration per family.** A compiled family is served only when its
  configuration variable names a file. A file that names no network is
  refused. A variable set for a family the build does not contain stops
  startup, so it is never silently ignored.
- **One released image, with every family.** Releases, attestations and
  qualification cover that one image. A variant with fewer families can be
  built by hand (`docs/RELEASING.md`, Variants) for dev and staging;
  it is labelled with its families, a deploy refuses a stack serving a family
  it lacks, and prod accepts only the image with every family. A stack
  chooses its families by the configuration files it sets. For isolation between families, run one stack per
  family from the same image: they then share no process, pool, rate limits or
  secrets. Features are for packaging, not a security boundary: leaving a
  family out removes only a few dependencies.
- **An unconfigured family is absent.** It has no routes (its paths answer
  `404 not_found`), no health prober, no sweeper and no `/status` block. The
  startup log line `network families` lists what is compiled and what is
  served.

## The rule for a family crate

A family crate depends on `coordinator-network-api` and on no other crate of
this workspace (`crates/server/tests/family_dependencies.rs` enforces it). It
implements three traits from `network-api`:

- `Network`: sign-in (challenge, proof, signer checks), probes, sweep cutoffs;
- `Proposals`: registration, proposal creation, signatures, liveness;
- `Family`: the configuration variable and file, construction, a startup
  check, and the `/status` block.

If a sign-in proof and an approval can be the same signature over the same
digest (as on EVM), implement `Network::sign_in_digest` and
`Proposals::approval_digest`, so core refuses a create that would make an
approval double as a login (`DESIGN.md`, Sessions and login).

If `Proposals::observe` makes one chain read per group of proposals rather
than per proposal, and the proposer chooses the group (as EVM's nonce key),
set `Admission::observation_key` to the group's key (at most 32 bytes) and
`Proposals::MAX_OBSERVATION_KEYS_PER_ACCOUNT` to the reads one observed page
may make at once. Core then refuses, with `pending_proposals_limit`, a create
that would add a key past it to the account's active proposals, or past half
of it (at least one) to its proposer's, so one member cannot make every list
of an account cost a read per proposal, nor hold every key itself. A create
in a key its proposer already holds is never refused by these limits. A
family whose reads do not depend on what the proposer chooses leaves both
unset.

The traits use associated types, so families are listed at compile time, not
in a runtime registry (`DESIGN.md`, The network interface).

## Checklist

Code:

1. Create `crates/<family>` implementing `Network`, `Proposals` and `Family`;
   add it to the workspace `Cargo.toml`.
2. In `crates/server/Cargo.toml`, add it as an optional dependency, add a
   feature for it, and add the feature to `default`.
3. In `crates/server/src/lib.rs`:
   - add `(<family>, <CONFIG_VAR>)` to `KNOWN_FAMILIES` (ungated, so builds
     without the family refuse its variable);
   - add the feature-gated entry to `compiled_families`, the `AppConfig`
     field, its `load_family` call, its `network_count` term, its
     `prepare::<Family>(...)` call and its `mounting.start(...)` line;
   - add its OpenAPI document to `openapi_documents`, then run
     `cargo run -p coordinator-server --bin gen-openapi` and commit
     `docs/openapi/openapi-<family>.json`;
   - extend the `compile_error!` condition with the new feature.
4. Metrics need no change: `family_router` registers the family's name as the
   `family` label of its HTTP metrics.

Operations:

5. Deployments: a deployment serves the family once it sets the family's
   configuration variable and file. OpenZeppelin's deployment keeps its own
   checklist and checks its families against `KNOWN_FAMILIES` on `main`.
6. `docs/OPERATING.md`: anything an operator must know about the family
   (a monitoring signal, a procedure).
7. `docs/CONFIGURATION.md`: document the variable and its file format
   (`crates/server/tests/configuration_doc.rs` fails until you do).
8. `examples/`: a configuration file for the family in the stacks that
   serve every family.
9. `scripts/image-families.sh`: add the family to `KNOWN`; `Dockerfile`: add
   it to both `ARG FAMILIES` defaults; `scripts/test-image.sh`: configure the
   family when the image has it, check its `/status` block and one challenge,
   and add it to the loop that checks an absent family's configuration is
   refused.

`crates/server/tests/family_lists.rs` fails until every hand-kept list names
the family: `KNOWN_FAMILIES`, the `compile_error!` condition, the image script,
the Dockerfile defaults, the smoke test's loop, the CI matrix and the npm
publish workflow.

Tests and clients:

10. A local chain script (like `scripts/evm-local.sh`) with pinned tooling,
    and the family's end-to-end tests in `crates/server/tests`, run by the
    `networks` CI job.
11. Add the family to the `families` matrix in `.github/workflows/ci.yml`.
12. A TypeScript client in `packages/<family>-client` on `client-core`, with
    a copy of `LICENSE`, its CI, and its entries in
    `.github/workflows/publish-npm.yml` (the tag release list and a manual-run
    input; `family_lists.rs` checks both).
13. Qualification: a driver action in `qualification/driver` and the
    family's setup in `qualification/stack/run.sh`.
14. `CHANGELOG.md` for the new family's routes, and its client's README.

## Known limits of the shared model

Check these before starting; changing them touches `network-api`, core and a
migration, not only the new crate.

- **Proposal expiry** is a ledger number or a Unix time in milliseconds
  (`Expiry` in `crates/network-api/src/proposals.rs`), stored in two columns
  of which exactly one is set, and swept by core. A family whose proposals do
  not expire, or expire on another clock, needs a new variant, a migration
  and a sweeper change.
- **Signers and accounts** are identified by strings the family defines;
  core stores and compares them without parsing.
- **One database** holds every family's rows, with one set of migrations in
  core.

A half-day paper exercise with a likely next family finds further limits
before the first one is built.
