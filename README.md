# Guardian Coordinator

Collects and verifies signatures for smart-account proposals on several chain
families (Stellar first, EVM later), reads chain state, and never writes to a
chain. Design: [RFC 0003](docs/rfcs/0003-guardian-coordinator.md). Current work:
[Gate 0](GATE0.md).

## Run

```bash
cargo run -p coordinator-server
curl localhost:3100/status
```

`GUARDIAN_HTTP_ADDR` sets the listen address (default `127.0.0.1:3100`).

## Validate

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
scripts/check-schema.sh        # schema constraints; needs Docker and psql
scripts/test-postgres.sh       # storage tests against Postgres
scripts/test-stellar-local.sh  # RPC client against a local Stellar network
scripts/test-e2e.sh            # HTTP flows against Postgres, local Stellar and Anvil
models/session-auth/check.sh   # TLA+ model of session join, rotation and revocation
scripts/test-evm-client.sh     # EVM TypeScript client against the server on Anvil
scripts/test-stellar-client.sh # Stellar TypeScript client against the server on local Stellar, in Node and Chromium
npm ci && npm run typecheck && npm run build && npm test   # TypeScript packages (npm workspace at the root)
scripts/test-testnet-stellar.sh   # passkey and delegated scenarios on Stellar testnet; needs STELLAR_TESTNET_SOURCE_SECRET
```

CI (`.github/workflows/ci.yml`) runs all of these except the testnet script on
every pull request and push to `main`, with the Stellar CLI, Foundry, the quickstart image and
tla2tools pinned to the versions used locally. The testnet script runs from
the manual `Testnet Stellar` workflow.

Running the server needs `GUARDIAN_DATABASE_URL` and `GUARDIAN_DEPLOYMENT_ID`;
`GUARDIAN_STELLAR_CONFIG` and `GUARDIAN_EVM_CONFIG` point at JSON files of
Stellar networks and EVM chains, and
`GUARDIAN_INSECURE_COOKIES=true` drops `Secure` for local HTTP.
`GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT` limits active proposals per account
(no limit when unset).

## Layout

| Path | Contents |
|---|---|
| `crates/core` | chain-neutral HTTP server, sessions, proposal store, lifecycle, errors, status |
| `crates/network-api` | the network interface shared by core and the network crates |
| `crates/stellar` | Stellar (Soroban) family |
| `crates/evm` | EVM family |
| `crates/server` | the `guardian-coordinator` binary |
| `packages/client-core` | request, cookie, error and lock code shared by the TypeScript clients; bundled into each, never published |
| `packages/evm-client` | TypeScript client for the EVM family |
| `packages/stellar-client` | TypeScript client for the Stellar family |
| `speckit/` | constitution and feature specs |
| `PROVENANCE.md` | code copied from Guardian |
