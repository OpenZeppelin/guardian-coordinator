# Contributing

Thanks for helping. This page covers setting up, choosing the checks for a
change, and what a pull request needs. Security issues do not go here: report
them privately as `SECURITY.md` describes. Everyone taking part follows the
[Code of Conduct](CODE_OF_CONDUCT.md).

## Set up

The coordinator builds against [guardian-commons](https://github.com/OpenZeppelin/guardian-commons)
(shared crates, Terraform modules and the qualification harness), checked out
next to this repository at the commit `COMMONS_REF` names:

```bash
git clone https://github.com/OpenZeppelin/guardian-coordinator
git clone https://github.com/OpenZeppelin/guardian-commons
git -C guardian-commons checkout "$(cat guardian-coordinator/COMMONS_REF)"
cd guardian-coordinator
```

Tools:

| Tool | For |
|---|---|
| Rust (the version in `rust-toolchain.toml`; rustup installs it) | everything |
| Node 22.18 or newer, then `npm ci` at the root | TypeScript clients, smoke page, qualification |
| Docker | Postgres, local Stellar and Anvil in the integration scripts, the image |
| Stellar CLI and Foundry (`anvil`) | `scripts/test-e2e.sh`, `scripts/smoke-web.sh` and the client scripts |
| Terraform 1.12 or newer | `infra/` |
| Java | only the TLA+ models (`models/*/check.sh`) |

Then:

```bash
cargo test --workspace        # no services needed
cargo run -p coordinator-server
```

`docs/CONFIGURATION.md` lists every setting; `scripts/smoke-web.sh` starts a
complete local stack with a browser page for trying flows by hand.

## guardian-commons and `COMMONS_REF`

`COMMONS_REF` holds one full commit SHA of guardian-commons. Every build that
ships uses that commit:

- the Cargo workspace takes the commons crates from `../guardian-commons` by
  path, and `infra/` takes its Terraform modules from there;
- CI, qualification and the image workflow check out exactly that commit
  (`.github/actions/checkout-commons`, which refuses anything but a full SHA),
  and the image's build summary records it;
- a deploy (guardian-workflows) runs this commit's `infra/` with the modules at
  the same commons commit (`docs/DEPLOY.md`).

A local `cargo` build uses whatever `../guardian-commons` holds. The test,
smoke and image scripts run `scripts/check-commons.sh` first, which warns when
the checkout is at another commit or has uncommitted changes
(`COMMONS_STRICT=1` makes it fail instead). Run it by hand before trusting a
plain `cargo test`.

### Changing shared code

1. Change guardian-commons, run its own checks and push the commit to its
   `main`. CI here fetches the commit by SHA from GitHub, so an unpushed or
   branch-only commit breaks every workflow.
2. While you work, build this repository against your commons checkout; the
   scripts' warning is expected until the bump.
3. Bump in its own commit: write the full SHA to `COMMONS_REF`, subject
   `chore: bump guardian-commons to <short sha>`, and list the commons commits
   it brings in the body (`git -C ../guardian-commons log --oneline <old>..<new>`).
4. Run the checks the commons change touches (crates: the Rust suites;
   Terraform modules: `terraform validate` in `infra/`; the qualification
   harness: a qualification run). The full CI runs on the bump, since it
   changes the image and what a deploy applies.

Dependabot cannot see the commons crates while they are path dependencies, so
their dependency updates arrive only through a bump.

### When guardian-commons is public

Cargo moves to git dependencies with `rev = "<sha>"` (then `Cargo.lock`
records the commit and Dependabot sees the crates) and `infra/` to module
sources with `?ref=<sha>`. `COMMONS_REF` then stays only for what still needs
a checkout (the qualification harness and the local observability stack),
with a CI check that it, `Cargo.toml` and `infra/` name the same commit; if
nothing needs a checkout any more, it goes.

## Where things are

| Path | What |
|---|---|
| `crates/core` | HTTP server, sessions, proposal store, lifecycle, errors |
| `crates/network-api` | the interface a chain family implements |
| `crates/stellar`, `crates/evm` | the families, each behind a Cargo feature |
| `crates/server` | the binary, and the end-to-end tests in `crates/server/tests` |
| `packages/` | TypeScript clients |
| `qualification/` | qualification of the built image through the clients |
| `infra/` | the service's Terraform stack (environments live elsewhere) |
| `docs/` | design (`DESIGN.md`), configuration, OpenAPI, runbook |

Adding a chain family: `docs/ADDING_A_NETWORK.md`.

## Checks

Every pull request runs these in CI; run them before pushing:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

`cargo test --workspace` also fails when the committed OpenAPI documents are
stale, when a `GUARDIAN_*` variable is missing from `docs/CONFIGURATION.md`,
or when a Stellar acceptance scenario loses its test.

A change to dependencies (`Cargo.lock`, `package-lock.json`, any
`Cargo.toml` or `package.json`) also runs the dependency scan, which runs
daily as well:

```bash
cargo deny check                       # RustSec advisories, licenses, sources (deny.toml)
npm audit --omit=dev --audit-level=low # the clients' runtime dependencies
npm audit --audit-level=moderate       # build and test tooling
```

An advisory that does not reach this service is accepted in `deny.toml` with
the reason; otherwise update the dependency.

Coverage is measured on `main` (unit tests and the end-to-end suite together)
and reported by Codecov; it does not gate pull requests. Locally:
`cargo llvm-cov --workspace --html` for the unit tests alone.

Add the rows that match your change:

| Change touches | Also run |
|---|---|
| `crates/server`, `crates/network-api` or a family | each family alone: `cargo clippy -p coordinator-server --no-default-features --features stellar --all-targets -- -D warnings` and `cargo test` with the same flags, then with `evm` |
| anything a request reaches (handlers, stores, sessions, families, startup) | `scripts/test-e2e.sh` (about 5 minutes; arguments filter tests by name) |
| migrations, store SQL, Postgres TLS | `scripts/check-schema.sh`, `scripts/test-postgres.sh`, `scripts/test-postgres-tls.sh` |
| request or response shapes, error codes | `cargo run -q -p coordinator-server --bin gen-openapi` to regenerate `docs/openapi/`, the TypeScript checks below, and an entry in `CHANGELOG.md` |
| `packages/` | `npm run typecheck && npm run build && npm test`; against a server: `scripts/test-evm-client.sh`, `scripts/test-stellar-client.sh` |
| `examples/smoke-web/` | `scripts/smoke-web.sh --check` |
| `infra/` | `terraform -chdir=infra fmt -check -recursive`, `init -backend=false`, `validate`, `test` |
| `Dockerfile`, startup, shutdown | `scripts/test-image.sh` |
| login, join, logout rules | `models/session-auth/check.sh` |
| proposal create, approve, cancel, deletion, sweep or pause | `models/proposal-lifecycle/check.sh` (the `verify-proposal-lifecycle` skill) |
| who may create, approve, cancel or read | qualification and its negative controls (`docs/QUALIFICATION.md`) |

## Rules worth knowing

- **The coordinator never writes to a chain.** It reads chain state and hands
  out signatures; apps submit transactions.
- **Fail closed.** An unreadable chain value is an error (`rpc_unavailable`
  or `rpc_validation_failed`), never a default.
- **The wire contract is shared with clients.** A change to a route, field,
  status or error code updates the server, both TypeScript clients, the
  OpenAPI documents, tests, the client READMEs and `CHANGELOG.md` together.
  Where it departs from the Stellar requirements spec, it is listed in
  `docs/DESIGN.md` (Deviations) and marked in
  `crates/server/tests/acceptance_map.rs`.
- **Families stay separate.** Shared code lives in `core` and `network-api`;
  a family does not depend on another (`family_dependencies.rs` checks it).
- **Few dependencies.** Add one only when it earns its place; the smoke page
  and the clients' runtime have none beyond what they already use.
- **A shared-code change** goes to guardian-commons first; then bump
  `COMMONS_REF` here in its own commit (see "guardian-commons and
  `COMMONS_REF`" above).

## Pull requests

- Keep a pull request to one change; say what it changes, why, and which
  checks you ran (and which you skipped, with the reason).
- Commit subjects use a type prefix: `feat:`, `fix:`, `docs:`, `test:`,
  `refactor:`, `chore:`.
- New behavior comes with a test that fails without it.
- CODEOWNERS review every pull request.

Before a first pull request can be merged, its author signs the
[OpenZeppelin Contributor License Agreement](https://github.com/OpenZeppelin/cla-assistant/blob/main/openzeppelin_2025_cla.md):
the CLA check comments on the pull request with the sentence to post.
Contributions are licensed under the repository's license, AGPL-3.0-only
(`LICENSE`).
