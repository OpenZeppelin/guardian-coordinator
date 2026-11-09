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
(no limit when unset). `GUARDIAN_RPC_IDENTITY_RECHECK_SECS` (default 3600, at
most 3600) sets how often each RPC URL's network identity is checked again; a
URL that serves another network is not used until it serves the configured one.
The server refuses to start when a Stellar network's maximum proposal lifetime
exceeds the network's `maxEntryTTL`. Events of the HTTP client libraries (`hyper`,
`hyper_util`, `reqwest`, `h2`, `rustls`) are always dropped, whatever `RUST_LOG`
says, because they can name RPC hosts.

Rate limits, per instance, divided by `GUARDIAN_MAX_REPLICAS` (default 1):
`GUARDIAN_RATE_BURST_PER_SEC` (default 200, per client address and route),
`GUARDIAN_RATE_PER_MIN` (5,000, per client address),
`GUARDIAN_RATE_VERIFY_PER_MIN` (10, per address, network and signer),
`GUARDIAN_RATE_REGISTER_PER_MIN` (10, per session and per account and address)
and `GUARDIAN_RATE_PROPOSAL_WRITES_PER_MIN` (60 creates and approvals per
session); `GUARDIAN_RATE_LIMIT_ENABLED=false` turns them off. The client address
is the rightmost `X-Forwarded-For` entry, then `X-Real-IP`, then the connection
address, so the server must be reachable only through a load balancer that sets
these headers. A CDN in front of the load balancer makes its own address the
rightmost entry; then every user shares the CDN's few addresses, so configure the
CDN to forward the client address. List, get, executable and cancel have only the
per-address limits. `GUARDIAN_SWEEP_INTERVAL_SECS` (default 3600, at least 60)
sets how often expired proposals, challenges and sessions are deleted.

Operators (pause and account listing, RFC 0003 section 7) are enabled by
`GUARDIAN_OPERATOR_ALLOWLIST_PATH`, a JSON file
`{"operators": [{"public_key": "<Ed25519 hex>", "label": "alice", "permissions": ["dashboard:read", "accounts:pause"]}]}`.
The file is read on every operator call, so removing a key ends its sessions on
its next call; a file that cannot be read refuses every operator call. Replace
it by atomic rename. `GUARDIAN_OPERATOR_SESSION_TTL_SECS` (300 to 28800, default
28800) sets the session lifetime. Operator routes send no CORS headers and refuse
any request whose `Origin` is not listed in `GUARDIAN_OPERATOR_ORIGINS` (comma
separated, empty by default). Browsers send `Origin` even on same-origin POSTs,
so a web operator console must have its origin listed, even when it is served
from the coordinator's own host; command-line tools send no `Origin`.
The pause reason is returned to signers in `GUARDIAN_ACCOUNT_PAUSED`, so it must
not contain incident details. Pauses, unpauses, logins, logouts, permission
denials and revocations are recorded in the `operator_actions` table; pruning it
is an operator database task. The API is in `docs/openapi/openapi-operator.json`.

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
