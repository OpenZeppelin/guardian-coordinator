# Qualification

Qualification checks the shipped image, not the code in a test process: it
builds the image (or pulls a published one), runs it against a real Postgres
and real networks, drives the manifest's scenarios through the TypeScript
clients the way an integrator would, restarts the server and checks that what
was stored is still there, and writes a report with a verdict.

The rules that turn results into a verdict, the manifest format, the vitest
runner, the report CLI and the stack helpers are shared with the other
Guardian projects and live in
[guardian-commons](https://github.com/OpenZeppelin/guardian-commons)
(`packages/qualification`, `qualification/stack/lib`; see its
`qualification/README.md`). This repository holds the coordinator's scenarios,
actions and stack.

The Rust end-to-end suite (`scripts/test-e2e.sh`) stays the fast check of the
API with the server in the test process. Qualification is the slower check of
the artifact.

## Profiles

| Profile | Networks | External dependency | Run |
|---|---|---|---|
| `deterministic` | `stellar-local` (quickstart), `evm-anvil` | none | `qualification/stack/run.sh --profile deterministic` |
| `live` | `evm-sepolia-fork` (Anvil forking public Sepolia, the deployed OpenZeppelin account contracts) | a public Sepolia RPC | `qualification/stack/run.sh --profile live --network evm-sepolia-fork` |
| `live` | `stellar-testnet` | Stellar testnet and a funded source key | `STELLAR_TESTNET_SOURCE_SECRET=S... qualification/stack/run.sh --profile live --network stellar-testnet` |

A testnet source key costs nothing:
`stellar keys generate qual --network testnet --fund && export STELLAR_TESTNET_SOURCE_SECRET="$(stellar keys secret qual)"`.

## Setting up

- `guardian-commons` cloned next to this repository at `COMMONS_REF` (or
  `GUARDIAN_COMMONS_DIR` pointing at it), with `npm ci` run in
  `packages/qualification`.
- Docker, Node 22.18 or newer, `npm ci` at the root of this repository and
  `npm ci --prefix qualification/driver` (the driver is not in the root
  workspace, so building the clients does not need guardian-commons).
- The `stellar` CLI for the Stellar networks, Foundry (`anvil`, `cast`) for the
  EVM ones, as for `scripts/test-e2e.sh`.

Check the manifest without starting anything:

```bash
node ../guardian-commons/packages/qualification/bin/guardian-qualification.ts validate --manifest qualification/manifest
```

## Running

```bash
qualification/stack/run.sh --profile deterministic
qualification/stack/run.sh --profile deterministic --scenario det-evm-proposal-flow   # filtered: claims nothing
qualification/stack/run.sh --profile deterministic --image-tag main                  # a published image
```

`run.sh` builds the image with the revision label (`<commit>`, or
`<commit>-dirty` for a tree with uncommitted changes), builds the clients,
starts the networks, a Postgres with a random password and the image on free
ports, runs one driver leg per network, restarts the server when post-restart
scenarios are selected, runs those, and writes everything to
`qualification/stack/runs/<run-id>/`: one JSON file per leg, the server log
(secrets redacted) and `run-result.json`.

## Reading the result

| Exit | Meaning |
|---|---|
| 0 | No product or setup failure |
| 1 | Product failure |
| 2 | Setup failure (missing secret, image without a revision, a server that never became ready) |
| 3 | The environment took every scenario; nothing about the product was learned |
| 4 | Usage error |

A zero exit does not mean full coverage. `qualification_claim` in the report
does: `full` when every required scenario passed on every network of the run,
`partial` otherwise (the report lists `unmet_required`), `none` for a filtered
run. Failures carry a classification: `product`, `environment` (the network
failed mid-scenario; does not fail the run but costs `full`) or `setup`. A
network that never came up reports its scenarios as `environment_blocked`.
Every report lists `not_covered`, the surfaces no scenario proves yet.

## Business rules

The `det-*-rules` scenarios hold the image to the rules an integrator relies
on, mostly by trying what the rule forbids and requiring the documented
refusal:

| Scenario | Rules |
|---|---|
| `det-evm-approval-rules`, `det-stellar-approval-rules` | only members of the proposal's signer snapshot approve, read and list it; an approval must verify against the approver's own key over the proposal's hash or digest; each signer approves once (the proposer signed at creation); a caller acts only as a signer of its own session; only the proposer cancels; creating the same proposal twice returns the first |
| `det-evm-creation-rules`, `det-stellar-creation-rules` | the proposer is a member with a valid signature; the account is registered; an EVM lifetime is 1 to 608400 seconds and the payload at most 256 KiB (checked past the client's own validation, as a hostile caller would send it); a Stellar proposal expires within the network's maximum lifetime |
| `det-evm-expiry-rules` | an expired proposal is unreadable and unlisted, and its id can be proposed again without the old approvals |
| `det-evm-proposal-flow`, `det-stellar-proposal-flow` | the happy paths, including threshold-many approvals, the executable bundle and logout |
| `det-storage-encryption`, `det-storage-encryption-after-restart` | sensitive account and proposal columns are stored as AES-256-GCM envelopes with an encryption marker and decrypt across a server restart |
| `det-operator-pause-audit`, `det-operator-after-restart` | operator allowlist, RBAC and Origin enforcement, pause/unpause gating signer mutations while reads continue, and operator session and audit persistence across a server restart |

## Negative controls

A suite that has never failed is not known to detect anything.
`qualification/controls/` holds one patch per business rule that breaks it on
purpose, and `qualification/controls/run.sh` proves the suite catches each:
it applies the patch to a throwaway copy of the source, builds that image,
runs the scenario named in `controls.toml` against it, and requires a
`failed` / `product` verdict whose reason names the broken rule. Nothing is
applied to this tree and no fault switch ships in the product.

```bash
qualification/controls/run.sh                         # all controls, about two minutes each
qualification/controls/run.sh cancel-by-any-member    # one
```

Each line of the output is `DETECTED`, `MISSED` (the suite does not catch that
defect: add or sharpen a scenario), `STALE` (the patch no longer applies:
regenerate it against the current code) or `NOT RUN`. When a rule is enforced
in two places, as proposer-only cancel is (the handler and the store's
transaction), its patch removes both: removing one is not a defect.

When adding a business-rule scenario, add the control that proves it: make the
smallest edit that breaks the rule, save it as a unified diff with `a/` and `b/`
paths in `qualification/controls/<name>.patch`, and add a `[[control]]` entry.

## Adding a scenario

1. Add a `[[scenario]]` to `qualification/manifest/scenarios.toml`: an id
   (`det-` or `live-` prefix), the profile, `sdk = "typescript"`, the networks
   it applies to, the actions, a step budget, and whether it is required. A
   scenario that must survive a restart is a second scenario with
   `phase = "post-restart"` and `restart_of` naming the first; the first saves
   what the second reads with `state.save` and `state.load`.
2. Implement each new action in `qualification/driver/src/actions/` and list it
   in `qualification/driver/src/driver.spec.ts`. An action passes by
   returning; it fails by throwing. Throw `setupFailure`, `environmentBlocked`
   or `skipped` from `@openzeppelin/guardian-qualification` when that is the
   truth; anything else is classified as the product's failure unless it is a
   transport error to an external service.
3. Run the scenario alone with `--scenario <id>`, then the whole profile.

## CI

`.github/workflows/qualification.yml` runs the deterministic profile on pull
requests and pushes to `main`, the live profile nightly, and the negative
controls weekly; each can also be dispatched by hand. Each checks out
guardian-commons next to this repository at `COMMONS_REF`.
