# Configuration reference

Every environment variable the server reads. An invalid value stops startup
with a message naming the variable, except where the table says otherwise.
`crates/server/tests/configuration_doc.rs` fails when the code reads a
`GUARDIAN_*` variable this page does not list, or this page lists one the code
no longer reads. The AWS stack (`infra/`) sets most of these itself; see
`DEPLOY.md`, What the stack sets.

## Dev and prod

`GUARDIAN_ENV=prod` changes one default (the log format) and otherwise
refuses to start with settings unsafe in production, listing every problem at
once (`crates/server/src/stage.rs`). The variables below are the ones it
treats differently; every other variable has the same default and range in
both stages, as the tables further down give them. The AWS stack runs dev
with `GUARDIAN_ENV=dev` and staging and prod with `GUARDIAN_ENV=prod`.

| Setting | `dev` (or unset) | `prod` | AWS stack (staging, prod) |
|---|---|---|---|
| `GUARDIAN_LOG_FORMAT` | default `text` | default `json` | not set: `json` |
| `GUARDIAN_DATABASE_URL` | any accepted `sslmode`; none connects without TLS and warns | `sslmode=verify-full` with `sslrootcert` required | from the database module's secret, `verify-full` |
| Storage encryption (`GUARDIAN_STORAGE_ENCRYPTION_KEY`, `_KEY_FILE`, `_KEY_SECRET_ID`) | optional; off without a key source | one key source required | `_KEY_SECRET_ID` |
| Networks (`GUARDIAN_STELLAR_CONFIG`, `GUARDIAN_EVM_CONFIG`) | optional; with neither, the server serves no family | at least one network required | files under `/etc/guardian/config` |
| `GUARDIAN_MAX_REPLICAS` | default 1 | required, set explicitly | `capacity.max` |
| `GUARDIAN_RATE_LIMIT_ENABLED` | default `true`; `false` allowed | `false` refused | cannot be turned off outside dev |
| Each `GUARDIAN_RATE_*` limit | defaults as below | same defaults, and none may be below `GUARDIAN_MAX_REPLICAS` | defaults, or `extra_environment`; none below `capacity.max` |
| `GUARDIAN_INSECURE_COOKIES` | `true` allowed (local HTTP) | refused | cannot be set |
| `GUARDIAN_CORS_ALLOWED_ORIGINS` | any origin except `*` | https origins only | `cors_allowed_origins` |
| `GUARDIAN_OPERATOR_ORIGINS` | http or https origins (no wildcard, no `null`) | https origins only | `operators` |

## Required

| Variable | Meaning |
|---|---|
| `GUARDIAN_DATABASE_URL` | Postgres URL. `sslmode` is `disable`, `require`, `verify-ca` or `verify-full` (the last two with `sslrootcert=<file>`); no `sslmode` connects without TLS and warns. `allow`, `prefer`, `sslrootcert=system`, client certificates, multi-host, `host`/`port` query parameters and keyword/value strings are refused, and so are the libpq variables that would change only the migration connection (README) |
| `GUARDIAN_DEPLOYMENT_ID` | Binds sessions and signed challenges to this deployment: 1 to 64 lowercase letters, digits, dots and dashes, starting with a letter or digit. Never reuse one across stages |

## Stage and process

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_ENV` | `dev` | `prod` turns on the production checks (README) and JSON logs; `dev` or unset turns them off; anything else is an error |
| `GUARDIAN_HTTP_ADDR` | `127.0.0.1:3100` (the image: `0.0.0.0:3100`) | API listener |
| `GUARDIAN_LOG_FORMAT` | `text` (`json` under `GUARDIAN_ENV=prod`) | `text` or `json`; blank means the default |
| `RUST_LOG` | `info` | `tracing` filter directives; invalid directives stop startup. HTTP-client and AWS SDK targets are dropped whatever it says |
| `GUARDIAN_SHUTDOWN_READY_DELAY_SECS` | 5 (0 to 60) | After SIGTERM, `/ready` answers 503 this long before the listener closes |
| `GUARDIAN_SHUTDOWN_GRACE_SECS` | 20 (1 to 300) | Then in-flight requests get this long; after it the process exits with status 1. The platform's stop timeout must exceed both together |
| `GUARDIAN_REQUEST_TIMEOUT_SECS` | 30 (5 to 300) | A request still running is answered `504 request_timeout`; the database statement timeout and the pool wait are 2 seconds less |
| `GUARDIAN_MAX_REQUEST_BYTES` | 1048576 (1024 to 16777216) | Largest request body; any other value stops startup |
| `GUARDIAN_CORS_ALLOWED_ORIGINS` | unset: any origin, without credentials | Comma-separated browser origins allowed to call the API with credentials (cookies); when unset, browsers may call from any origin but send no cookies. `*` is refused; https only under `GUARDIAN_ENV=prod` |
| `GUARDIAN_INSECURE_COOKIES` | unset | Exactly `true` drops `Secure` from cookies, for local HTTP only; any other value is ignored (cookies stay secure); refused under `GUARDIAN_ENV=prod` |

## Sessions

Shared by both families; any value outside its range stops startup.

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_SESSION_TTL_SECS` | 28800 (300 to 28800) | Signer session lifetime, reported in `/status` (Stellar SESS-9) |
| `GUARDIAN_MAX_SIGNERS_PER_SESSION` | 16 (1 to 64) | Signers one session can hold (LIM-6) |
| `GUARDIAN_MAX_OPEN_CHALLENGES_PER_CLIENT` | 64 (at least 1) | Unconsumed, unexpired login challenges per client address, IPv6 by /64 (LIM-13) |
| `GUARDIAN_MAX_OPEN_CHALLENGES_TOTAL` | 100000 (at least the per-client limit) | Unconsumed, unexpired login challenges in total (LIM-13) |

## Networks

A family is served when its variable names a file listing at least one
network; unset, the family is off (no routes, no prober, no sweeper, no
`/status` block). The file must name a network: an empty list stops startup,
and so does the variable of a family the binary was built without (Cargo
features `stellar` and `evm`, both in the released image; see
`docs/ADDING_A_NETWORK.md`). Startup logs `network families` with what is
compiled and what is served.

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_STELLAR_CONFIG` | none | Path of the Stellar networks JSON file. Each network lists `account_wasm_hashes`: the account contract code registration may read rules from (the OpenZeppelin smart account; the spec's fixture is `1b5f4534...785a`). Optional per network: `max_proposal_lifetime_ledgers` (121680), `payload_max_bytes` (262144, LIM-1), `auth_entry_max_bytes` (65536, LIM-2), `webauthn_sig_data_max_bytes` (4096), `delegated_entry_max_bytes` (2048), `rpc_timeout_ms` (10000, 100 to 60000, LIM-16) |
| `GUARDIAN_EVM_CONFIG` | none | Path of the EVM chains JSON file |
| `GUARDIAN_RPC_IDENTITY_RECHECK_SECS` | 3600 (at most 3600) | How often each RPC URL's network identity is checked again |

## Database and storage

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_DB_POOL_MAX_SIZE` | 16 (1 to 256) | Pooled connections per process; each process also opens one per sweeper (three) and one for migrations at startup |
| `GUARDIAN_SWEEP_INTERVAL_SECS` | 3600 (60 to 86400) | How often expired proposals, challenges and sessions are deleted |
| `GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT` | 100 (1 to 10000) | Active proposals one account may hold; a create at the cap first removes executed and expired ones. Lists are paged (`limit`, default 100), and clients read until `next_cursor` is null |
| `GUARDIAN_STORAGE_ENCRYPTION_KEY` | none | Base64 of a 32-byte key; one of the three key sources |
| `GUARDIAN_STORAGE_ENCRYPTION_KEY_ID` | `k1` | Key id of `GUARDIAN_STORAGE_ENCRYPTION_KEY`; an error without it |
| `GUARDIAN_STORAGE_ENCRYPTION_KEY_FILE` | none | Owner-only (`0600`) key document `{"active": "<kid>", "keys": {"<kid>": "<base64>"}}`, which allows rotation |
| `GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID` | none | The same document in AWS Secrets Manager, read once at startup with the default AWS credentials |

Set at most one key source. Encryption is off without one, refused under
`GUARDIAN_ENV=prod`, and cannot be added to a database that already holds
plaintext rows (README, Storage encryption).

## Rate limits

Per process, divided by `GUARDIAN_MAX_REPLICAS` (never below one each).

| Variable | Default | Limit |
|---|---|---|
| `GUARDIAN_RATE_LIMIT_ENABLED` | `true` | `false` turns every limit off; refused under `GUARDIAN_ENV=prod` |
| `GUARDIAN_MAX_REPLICAS` | 1 | The most processes that can run at once; required under `GUARDIAN_ENV=prod`, where no limit may be below it |
| `GUARDIAN_RATE_BURST_PER_SEC` | 200 | Per client address and route, per second |
| `GUARDIAN_RATE_PER_MIN` | 5000 | Per client address, per minute |
| `GUARDIAN_RATE_VERIFY_PER_MIN` | 10 | Login verifications per address, network and signer |
| `GUARDIAN_RATE_REGISTER_PER_MIN` | 10 | Registrations per session, and per account and address |
| `GUARDIAN_RATE_REGISTER_PER_ADDRESS_PER_MIN` | 30 | Registrations per client address, whatever the session or account |
| `GUARDIAN_RATE_PROPOSAL_WRITES_PER_MIN` | 60 | Proposal creates and approvals per session |

## Operators

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_OPERATOR_ALLOWLIST_PATH` | none (operator API off) | Allowlist JSON file, read on every operator call (README) |
| `GUARDIAN_OPERATOR_ORIGINS` | none | Comma-separated browser origins allowed on operator routes; https only under `GUARDIAN_ENV=prod` |
| `GUARDIAN_OPERATOR_SESSION_TTL_SECS` | 28800 (300 to 28800) | Operator session lifetime |

## Metrics

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_METRICS_ENABLED` | `false` | Serve Prometheus metrics on their own listener |
| `GUARDIAN_METRICS_ADDR` | `127.0.0.1:9464` (the image: `0.0.0.0:9464`) | Metrics listener |
| `GUARDIAN_METRICS_PATH` | `/metrics` | Metrics path |
| `GUARDIAN_METRICS_BEARER_TOKEN` | none | At least 16 characters; required when the address is not loopback |

## Build

| Variable | Meaning |
|---|---|
| `GUARDIAN_GIT_COMMIT` | Build-time (Docker build argument): the commit `/status` and the image label report |

## AWS SDK

With `GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID`, the standard AWS variables
apply (`AWS_REGION`, credentials from the ECS task role or the usual chain).
