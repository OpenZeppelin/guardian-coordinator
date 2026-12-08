# Guardian Coordinator

Collects and verifies signatures for smart-account proposals on several chain
families (Stellar and EVM today). It reads chain state and never writes to a
chain.

Each family has a server, a TypeScript client, qualification against the
released image and Docker Compose examples. Design, principles and threat
model: [docs/DESIGN.md](docs/DESIGN.md).

## Quick start

With Docker, from a ready-made stack ([examples/](examples/README.md)):

```bash
cd examples/stellar          # or evm, all-families, scaling, production
cp .env.example .env         # then fill it in
docker compose up -d
curl localhost:3100/status
```

From source, you need a Postgres. Shared code comes from
[guardian-commons](https://github.com/OpenZeppelin/guardian-commons) as git
dependencies pinned to the commit in `COMMONS_REF`
([CONTRIBUTING.md](CONTRIBUTING.md#guardian-commons-and-commons_ref)):

```bash
GUARDIAN_DATABASE_URL='postgres://postgres:postgres@localhost:5432/postgres?sslmode=disable' \
GUARDIAN_DEPLOYMENT_ID=local-dev \
GUARDIAN_INSECURE_COOKIES=true \
GUARDIAN_STELLAR_CONFIG=examples/stellar/stellar.config.json \
cargo run -p coordinator-server
```

The server listens on `127.0.0.1:3100` (`GUARDIAN_HTTP_ADDR`). Every setting
is in [docs/CONFIGURATION.md](docs/CONFIGURATION.md).

## Checks

| Command | Covers | Needs |
|---|---|---|
| `cargo test --workspace` | Unit and in-process tests | |
| `cargo clippy --workspace --all-targets -- -D warnings` | Lints | |
| `cargo fmt --all -- --check` | Formatting | |
| `scripts/check-commons-pins.sh` | `COMMONS_REF`, `Cargo.toml` and `Cargo.lock` name the same guardian-commons commit | |
| `npm ci && npm run typecheck && npm run build && npm test` | TypeScript packages (npm workspace at the root) | Node |
| `scripts/check-schema.sh` | Schema constraints | Docker, psql |
| `scripts/test-postgres.sh` | Storage against Postgres | Docker, psql |
| `scripts/test-stellar-local.sh` | RPC client against a local Stellar network | Docker, Stellar CLI |
| `scripts/test-e2e.sh` | HTTP flows against Postgres, local Stellar and Anvil | Docker, psql, Stellar CLI, Foundry |
| `scripts/test-evm-client.sh` | EVM client against the server on Anvil | Docker, psql, Foundry, Node |
| `scripts/test-stellar-client.sh` | Stellar client against the server on local Stellar, in Node and Chromium | Docker, psql, Stellar CLI, Node |
| `scripts/test-image.sh` | The Docker image against Postgres | Docker, psql |
| `models/session-auth/check.sh` | TLA+ model of session join, rotation and revocation | Java, tla2tools |
| `models/proposal-lifecycle/check.sh` | TLA+ model of proposal create, approve, cancel, deletion and pause | Java, tla2tools |
| `scripts/test-testnet-stellar.sh` | Passkey and delegated scenarios on Stellar testnet | `STELLAR_TESTNET_SOURCE_SECRET` |
| `scripts/test-evm-real.sh` | OpenZeppelin account contracts on a local Sepolia fork | Foundry, a Sepolia RPC (`EVM_SEPOLIA_RPC_URL`, public by default) |

CI (`.github/workflows/ci.yml`) runs all of these on every pull request and
push to `main`, except the last two, with the Stellar CLI, Foundry, the
quickstart image and tla2tools pinned to the versions used locally. The
testnet script runs from the manual `Testnet Stellar` workflow.

`crates/server/tests/acceptance_map.rs` maps every step of the Stellar spec's
acceptance scenarios (AS-1 to AS-24) to the test that covers it; `cargo test`
fails when a step has no test.

## Other tools

- **Qualification** checks the shipped image rather than the code:
  `qualification/stack/run.sh --profile deterministic`, or
  `--profile live --network evm-sepolia-fork|stellar-testnet`. It builds the
  image, drives the scenarios through the TypeScript clients, restarts it and
  writes a report. See [docs/QUALIFICATION.md](docs/QUALIFICATION.md).
- **Browser smoke test**: `scripts/smoke-web.sh` starts local Stellar, Anvil,
  Postgres and the coordinator, and serves a page (`examples/smoke-web/`) that
  logs in, registers, creates, approves, lists and cancels proposals for both
  families, and executes Stellar bundles on the local chain. With
  `--remote <url>` it drives a coordinator that already runs on Stellar
  testnet (Stellar sections only).
- **Load test**: `scripts/load-local.sh [--users N] [--duration S] [--warmup S]`;
  see [Load test](#load-test).
- **Dashboards**: `scripts/observability-local.sh up` starts Prometheus and
  Grafana with the coordinator dashboard at http://127.0.0.1:3001;
  `LOAD_OBSERVE=1 scripts/load-local.sh` exposes the load test's metrics to it.

### Load test

A release build against a fresh Postgres and the Anvil fixture, with rate
limits off. Virtual users each run create, approve, executable, cancel and
list through the TypeScript client (`loadtest/run.ts`). Requests per second,
p50/p95/p99 and error codes go to `target/loadtest/`; it exits 1 when over 1%
of requests fail.

Every user works on the same account, so writes serialise on it: it measures
one very busy account, with client, server, database and chain on one
machine. Use it to compare builds, not to size production. On an Apple M5
laptop (10 cores):

| Run | Lifecycles per second | p95 |
|---|---|---|
| 15 s, 5 users | about 123 | |
| 60 s, 50 users | about 174 (870 requests per second) | reads 39 to 58 ms, create and approve 141 to 150 ms |

Pointing it at another deployment (`COORDINATOR_URL`) needs that deployment's
rate limits off, which `GUARDIAN_ENV=prod` refuses, so only dev stacks.

## The image

Built from `Dockerfile` (`docker build -t guardian-coordinator .`). It runs as
uid 10001, listens on `0.0.0.0:3100`, and serves metrics on `0.0.0.0:9464`
when they are enabled (which then needs a bearer token). The `Image` workflow
builds it on every pull request and, on pushes, publishes
`ghcr.io/openzeppelin/guardian-coordinator` tagged with the commit, the git
tag and `main`, each with a signed build-provenance attestation
(`gh attestation verify oci://ghcr.io/openzeppelin/guardian-coordinator:<tag> -R OpenZeppelin/guardian-coordinator`).

## Documentation

| Document | Read it for |
|---|---|
| [DESIGN.md](docs/DESIGN.md) | What the coordinator is, its principles, architecture and threat model |
| [CONFIGURATION.md](docs/CONFIGURATION.md) | Every setting: production checks, rate limits, operators, encryption, metrics |
| [OPERATING.md](docs/OPERATING.md) | Running it in production: the image, what a deployment needs, monitoring, procedures |
| [STELLAR_CODE_HASHES.md](docs/STELLAR_CODE_HASHES.md) | Listing a new Stellar account or verifier release |
| [RELEASING.md](docs/RELEASING.md) | Images, variants, releases, the npm clients, repository secrets |
| [TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) | Startup and request errors |
| [QUALIFICATION.md](docs/QUALIFICATION.md) | Qualifying an image |
| [ADDING_A_NETWORK.md](docs/ADDING_A_NETWORK.md) | Adding a chain family |
| [CHANGELOG.md](CHANGELOG.md) | Wire contract and client changes per release |
| [openapi/](docs/openapi) | The HTTP API, signer and operator |

## Layout

| Path | Contents |
|---|---|
| `crates/core` | Chain-neutral HTTP server, sessions, proposal store, lifecycle, errors, status |
| `crates/network-api` | The network interface shared by core and the network crates |
| `crates/stellar` | Stellar (Soroban) family |
| `crates/evm` | EVM family |
| `crates/server` | The `guardian-coordinator` binary |
| `packages/client-core` | Request, cookie, error and lock code shared by the TypeScript clients; bundled into each, never published |
| `packages/evm-client` | TypeScript client for the EVM family |
| `packages/stellar-client` | TypeScript client for the Stellar family |
| `examples/` | Docker Compose stacks; see [examples/README.md](examples/README.md) |
| `qualification/` | Scenarios that qualify the image |
| `loadtest/` | The load test |
| `models/` | TLA+ models |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and the [Code of Conduct](CODE_OF_CONDUCT.md).
