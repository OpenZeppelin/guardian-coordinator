---
name: coordinator-validation-matrix
description: Choose and run the smallest set of checks that proves a guardian-coordinator change works - cargo, single-family builds, the end-to-end suite, Postgres scripts, OpenAPI, TypeScript clients, Terraform, the image smoke test, the TLA+ model and qualification. Use before claiming a coordinator change is done, before a commit, or when asked which tests to run for a diff.
---

# Coordinator validation matrix

Pick checks by what the diff touches, run them, and report what ran and what
was skipped with the reason. Start narrow; widen when a check fails or the
change crosses layers. Every row except `scripts/test-evm-real.sh` runs in a
workflow under `.github/workflows/` (`ci.yml`; the image smoke test in
`image.yml`; qualification in `qualification.yml`; testnet in
`testnet-stellar.yml`), so a skipped row is a CI surprise later.

## Always (any Rust change)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`cargo test --workspace` needs no services. It covers unit and vector tests,
the committed OpenAPI documents, `configuration_doc.rs` (every `GUARDIAN_*`
variable documented in `docs/CONFIGURATION.md`), `acceptance_map.rs` (renaming
an acceptance test breaks it), `family_lists.rs` and `family_dependencies.rs`.

## By what changed

| Diff touches | Add |
|---|---|
| `crates/server`, `crates/network-api`, a family crate | Each family alone: `cargo clippy -p coordinator-server --no-default-features --features stellar --all-targets -- -D warnings`, then `cargo test` with the same flags; repeat with `evm` |
| Handlers, stores, sessions, families, startup (anything a request reaches) | `scripts/test-e2e.sh` (Docker: local Stellar, Anvil and Postgres; about 5 minutes). Arguments filter tests by name; cargo options go in `CARGO_TEST_ARGS`, for example `CARGO_TEST_ARGS=--no-fail-fast scripts/test-e2e.sh` |
| Migrations, schema, store SQL, Postgres TLS | `scripts/check-schema.sh`, `scripts/test-postgres.sh`, `scripts/test-postgres-tls.sh` |
| Request or response shapes, error codes | `cargo run -q -p coordinator-server --bin gen-openapi -- --check` (drop `--check` to regenerate `docs/openapi/`), then the TypeScript rows; follow `coordinator-contract-change` |
| `examples/smoke-web/`, or client behavior in a browser | `scripts/smoke-web.sh --check` (both flows in headless Chromium) |
| `packages/` (TypeScript clients) | `npm ci`, `npm run typecheck`, `npm run build`, `npm test`; against a server: `scripts/test-evm-client.sh`, `scripts/test-stellar-client.sh` (Chromium via Playwright) |
| Soroban RPC client (`crates/stellar/src/rpc.rs`) | `scripts/test-stellar-local.sh` |
| `infra/` | `terraform -chdir=infra fmt -check -recursive`, `terraform -chdir=infra init -backend=false -input=false -lockfile=readonly` (as CI; never commit a rewritten `.terraform.lock.hcl` by accident), `terraform -chdir=infra validate`, `terraform -chdir=infra test` |
| `Dockerfile`, startup or shutdown, family packaging, `scripts/test-image.sh` | `scripts/test-image.sh` (builds the image); `FAMILIES=stellar` or `FAMILIES=evm` for a variant |
| Session login, join, logout, revocation rules | `models/session-auth/check.sh` (TLA+, needs Java) |
| Proposal create, approve, cancel, deletion, sweep, pause | `models/proposal-lifecycle/check.sh` (TLA+, needs Java; skill `verify-proposal-lifecycle`) |
| Business rules (who may approve, cancel, create) | Qualification (the `run-coordinator-qualification` skill) and the negative controls: `qualification/controls/run.sh [control]` (`docs/QUALIFICATION.md`, Negative controls) |
| Behavior against deployed contracts | `scripts/test-evm-real.sh` (Sepolia fork; optional `EVM_SEPOLIA_RPC_URL`, a public RPC by default), `scripts/test-testnet-stellar.sh` (needs funded testnet secrets) |
| `.github/workflows/` | No local runner: parse the YAML, read GitHub's semantics for any new expression or event, and say the change is untested until a real run |
| `../guardian-commons` | Its own checks there, then `scripts/bump-commons.sh <sha>` in its own commit (CONTRIBUTING.md, Changing shared code) |
| `COMMONS_REF`, commons pins in `Cargo.toml` or `infra/` | `scripts/check-commons-pins.sh` |

## Before a release or a deploy

`qualification/stack/run.sh --profile deterministic` against the image, with
the claim `full` (the `run-coordinator-qualification` skill).

## Guardrails

- A single-family build compiles only suites without
  `#![cfg(all(feature = "stellar", feature = "evm"))]`; that is expected.
- `scripts/test-e2e.sh` starts the local chains if they are not running;
  Docker must be up.
- Run long suites in the background and wait for their completion instead of
  polling.
- Report failures with their output; never call a skipped check passing.

## Output

Ordered commands, why each is included, results, and what was skipped and why.
