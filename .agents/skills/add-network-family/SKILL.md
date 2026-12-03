---
name: add-network-family
description: Add a new chain family (for example Solana) to the coordinator, or check how far such work has got - the family crate, the Cargo feature, server wiring, every hand-kept family list, the AWS stack, the image, CI, clients and qualification. Use when asked to add or prototype a network family, to assess whether a chain fits the coordinator, or to review a diff that adds one.
---

# Add a network family

`docs/ADDING_A_NETWORK.md` is the source of truth: how families are packaged,
the rule for a family crate, the full checklist and the known limits. Read it
first and follow its checklist in order; this skill adds the working method.

## Before writing code: does the chain fit?

Check the "Known limits of the shared model" section against the chain:

- proposal expiry is a ledger number or a Unix time in milliseconds
  (`Expiry` in `crates/network-api/src/proposals.rs`);
- signers and accounts are strings the family defines;
- one database and one set of migrations, in core.

If the chain needs something else (proposals that never expire, another
clock, data the `Network` or `Proposals` traits cannot express), stop and
write it up: it changes network-api, core and a migration, and needs a
decision. A half-day paper exercise with the chain first is cheap and finds
most limits.

## Build order

1. The crate: `crates/<family>` with `Network`, `Proposals` and `Family`
   implemented, depending on `coordinator-network-api` only. Copy the shape
   of `crates/evm` (smaller) rather than `crates/stellar`.
2. Server wiring and the feature (checklist steps 2 to 4).
3. Run `cargo test -p coordinator-server --test family_lists --test
   family_dependencies`: the failures name every hand-kept list still missing
   the family (image script, Dockerfile, smoke test loop, CI matrix, npm
   publish workflow, `compile_error!`). Fix until both pass.
4. The rest of checklist steps 5 to 14 (operations, tests, clients and
   qualification) that step 3 did not already cover.

## Checks

Use `coordinator-validation-matrix`, plus:

- the new family alone:
  `cargo clippy -p coordinator-server --no-default-features --features <family> --all-targets -- -D warnings`
  and `cargo test` with the same flags;
- `FAMILIES=<family> scripts/test-image.sh` and the default
  `scripts/test-image.sh`;
- the AWS stack in guardian-workflows (`guardian-coordinator/infra`): its
  `terraform test` and `scripts/check-coordinator.sh main` once this lands.

## Guardrails

- Never let the family crate import core or another family;
  `family_dependencies.rs` enforces it.
- A family is served only when its config variable names a file with at
  least one network; keep that behavior.
- Mainnet deploys only the image with every family in `KNOWN_FAMILIES`
  (the deploy in guardian-workflows). Adding one means mainnet needs an
  image with it.
