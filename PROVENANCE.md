# Provenance of code copied from Guardian

Code copied from [Guardian](https://github.com/OpenZeppelin/guardian) stays under
Guardian's license, AGPL-3.0 (`LICENSE`, copied from Guardian at `c8621dc5`).
Each row records where a file came from and how it changed, so that security
fixes in Guardian can be checked against the copy.

The secret wrappers, the Postgres TLS policy and the storage encryption
primitives live in
[guardian-commons](https://github.com/OpenZeppelin/guardian-commons)
(`guardian-secret`, `guardian-pg-tls`, `guardian-storage-encryption`); their
provenance is recorded there.

| File here | Guardian source | Guardian commit | Change |
|---|---|---|---|
| `LICENSE` | `LICENSE` | `c8621dc5` | none |
| `SECURITY.md` | `SECURITY.md` | `75435797` | advisory link and project name changed to guardian-coordinator |
| `CODEOWNERS` | `CODEOWNERS` | `75435797` | none |
| `.github/dependabot.yml` | `.github/dependabot.yml` | `75435797` | docker-compose dropped; npm, terraform (`infra/`) and the local checkout action added; note on the guardian-commons path dependencies |
| `crates/server/src/stage.rs` | `crates/server/src/config/stage.rs` | `75435797` | same `GUARDIAN_ENV=prod` switch and JSON log default; an unknown value is an error instead of dev; the production checks are the coordinator's own (database TLS, cookies, rate limits and replicas, networks, storage encryption, https origins) and all reasons are reported at once |
| `crates/server/src/lib.rs` (`pool_size_from`) | `crates/server/src/builder/storage.rs` (`resolve_pool_size`) | `75435797` | same variable `GUARDIAN_DB_POOL_MAX_SIZE`; default 16 in every stage (Guardian uses 32 in prod); 1 to 256 |
| `crates/core/src/metrics.rs` (process collector) | `crates/server/src/metrics/router.rs` (`metrics_process::Collector`) | `75435797` | collected on the 15-second refresh instead of on scrape |
| `.specify/scripts/bash/check-prerequisites.sh`, `common.sh`, `create-new-feature.sh`, `setup-plan.sh` | same paths | `c8621dc5` | none |
| `.specify/scripts/bash/update-agent-context.sh` | same path | `c8621dc5` | project description, commands and working rules rewritten for the coordinator |
| `.specify/templates/{spec,plan,tasks}-template.md` | same paths (untracked in Guardian, from a local checkout) | n/a | none |
| `speckit/constitution.md`, `.specify/memory/constitution.md` | `speckit/constitution.md` | `c8621dc5` | rewritten for the coordinator; structure and governance kept |
| `speckit/README.md` | `speckit/README.md` | `c8621dc5` | adapted |
| `crates/core/src/middleware/body_limit.rs` | `crates/server/src/middleware/body_limit.rs` | `c8621dc5` | none |
| `crates/core/src/middleware/client_ip.rs` | `crates/server/src/middleware/client_ip.rs` | `c8621dc5` | tonic `TcpConnectInfo` fallback removed (HTTP only); `extract_client_ip` made `pub`; an unreadable `X-Forwarded-For` now falls back to the connection address, not to `X-Real-IP`; tests added |
| `crates/core/src/storage/tls.rs` (`Connector` only) | `crates/server/src/storage/postgres.rs` (`establish_tls_connection`) | `ef350b2d` | renamed to `Connector`; the TLS policy it calls lives in `guardian-pg-tls` |
| `crates/core/src/limits/window.rs` | `crates/server/src/middleware/rate_limit.rs` (fixed-window logic: `RateLimitEntry`, `burst_allows`, `sustained_allows`, cleanup) | `c8621dc5` | rewritten as one generic fixed-window limiter per key, with the remaining window as `retry_after`; no gRPC, metrics, `Stage` or Miden keys |
| `crates/core/src/middleware/cors.rs` | `crates/server/src/middleware/cors.rs` | `c8621dc5` | allowed methods reduced to GET, POST, OPTIONS; Miden request-signing headers (`x-pubkey`, `x-signature`, `x-timestamp`, `x-auth-format`) removed, only `content-type` allowed; test adjusted |
| `crates/core/src/error.rs`, `crates/network-api/src/error.rs` | `crates/server/src/error.rs` (envelope and `IntoResponse` only) | `c8621dc5` | rewritten: `WireError` trait and `CommonError` (the shared codes) in `network-api`, so network crates need not depend on core; `ApiError` and `IntoResponse` in core; open `meta` map; code registry with exhaustiveness test; Miden codes and gRPC conversion dropped |
| `crates/core/src/storage/mod.rs` (`run_migrations`) | `crates/server/src/storage/postgres.rs` (`run_migrations`, `MIGRATION_ADVISORY_LOCK_KEY`) | `c8621dc5` | own advisory lock key; takes a `CredentialUrl` and logs only scheme and host; the pool connects through `storage/tls.rs` with the `guardian-pg-tls` policy (verify-full in prod) |

| `crates/evm/tests/contracts/src/Mocks.sol` | `.agents/skills/smoke-test-evm-proposal-support/scripts/deploy-smoke-module.sh` (inline mock contracts) | `c8621dc5` | rewritten: validator takes any signer list; `getSigners` uses `uint64` like the real validator (Guardian's mock declares `uint256`) |

| `packages/evm-client/src/*` | `packages/guardian-evm-client/src/*` (MIT) | `c8621dc5` | rewritten for the coordinator contract: same method set and Node cookie handling, new request and response shapes, a signer interface instead of a wallet provider, response validation, challenge checks before signing, `message` and `meta` on errors |

## Copied from the Accounts UI

| File here | Source | Commit | Change |
|---|---|---|---|
| `crates/stellar/tests/contracts/*.wasm` (account, verifiers, policies, factory) | `openzeppelin-accounts-ui` `apps/accounts-ui/contracts/stellar-artifacts/` | `f5411598` | none; every SHA-256 matches the spec's Table 7-1 |
| `crates/stellar/tests/contracts/nested-transfer.wasm` (the test contract of the spec's AS-10) | `openzeppelin-accounts-ui` `apps/accounts-ui/e2e/stellar/contracts/nested-transfer.wasm` (private repository) | `9f0d4561` (2026-10-20) | none; SHA-256 `d0410591fba2d7add29062fc36e18e4095163ca4b8202269619a7ec4d83e3241`, as the spec's §0.2 states |
| `crates/stellar/tests/vectors/guardian-stellar-test-vectors.json` | `openzeppelin-accounts-ui` `docs/specs/guardian-stellar-test-vectors.json` (private repository) | `afdb83b0` (2026-10-20) | none; replaced whole when the Accounts UI team regenerates it (their spec §0.2) |
| `crates/core/src/storage/encryption.rs` (key env reading, Postgres marker store) | `crates/server/src/builder/storage.rs` (`StorageKeySource`), `crates/server/src/storage/postgres.rs` (`MarkerStore` impl) | `33226e66` | rewritten for the coordinator's tables; same env names; source selection and the Secrets Manager source (`GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID`) come from guardian-commons `KeySource`; column-level sealing with coordinator AAD instead of Guardian's storage decorator |
