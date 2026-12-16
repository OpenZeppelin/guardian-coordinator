# Configuration reference

Every environment variable the server reads. Values are trimmed of
surrounding whitespace. An invalid value stops startup with a message naming
the variable, except where the table says otherwise; a feature's variables are
read only when the feature is on (the metrics variables with
`GUARDIAN_METRICS_ENABLED`, the operator variables with
`GUARDIAN_OPERATOR_ALLOWLIST_PATH`), so a typo in them is not caught while it
is off. Boolean variables take `true`, `false`, `1`, `0`, `yes`, `no`, `on` or
`off`, in any case.
`crates/server/tests/configuration_doc.rs` fails when the code reads a
`GUARDIAN_*` variable this page does not list, or this page lists one the code
no longer reads. `OPERATING.md` says what a production deployment needs
beyond these.

## Dev and prod

`GUARDIAN_ENV=prod` changes one default (the log format) and otherwise
refuses to start with settings unsafe in production, listing every problem at
once (`crates/server/src/stage.rs`). The variables below are the ones it
treats differently; every other variable has the same default and range in
both stages, as the tables further down give them. Run staging like prod,
with `GUARDIAN_ENV=prod`.

| Setting | `dev` (or unset) | `prod` |
|---|---|---|
| `GUARDIAN_LOG_FORMAT` | default `text` | default `json` |
| `GUARDIAN_DATABASE_URL` | any accepted `sslmode`; `disable` or none connects without TLS and warns | `sslmode=verify-full` with `sslrootcert` required |
| Storage encryption (`GUARDIAN_STORAGE_ENCRYPTION_KEY`, `_KEY_FILE`, `_KEY_SECRET_ID`) | optional; off without a key source | one key source required |
| Networks (`GUARDIAN_STELLAR_CONFIG`, `GUARDIAN_EVM_CONFIG`) | optional; with neither, the server serves no family | at least one network required |
| `GUARDIAN_MAX_REPLICAS` | default 1 | required, set explicitly |
| `GUARDIAN_RATE_LIMIT_ENABLED` | default `true`; `false` allowed | `false` refused |
| Each `GUARDIAN_RATE_*` limit | defaults as below | same defaults, and none may be below `GUARDIAN_MAX_REPLICAS` |
| `GUARDIAN_INSECURE_COOKIES` | `true` allowed (local HTTP) | `true` refused |
| `GUARDIAN_CORS_ALLOWED_ORIGINS` | http or https origins; unset allows any origin without credentials | required, https origins only; a deployment with no browser clients names its own public origin (`https://coordinator.example.com`) |
| `GUARDIAN_OPERATOR_ORIGINS` | http or https origins (no wildcard, no `null`) | https origins only |

## Required

| Variable | Meaning |
|---|---|
| `GUARDIAN_DATABASE_URL` | Postgres URL. `sslmode` is `disable`, `require`, `verify-ca` or `verify-full` (the last two with `sslrootcert=<file>`); `disable` or no `sslmode` connects without TLS and warns. `allow`, `prefer`, `sslrootcert=system`, client certificates, multi-host, `host`/`port` query parameters and keyword/value strings are refused, and so are the libpq variables that would change only the migration connection ([Database and storage](#database-and-storage)) |
| `GUARDIAN_DEPLOYMENT_ID` | Binds sessions and signed challenges to this deployment: 1 to 64 lowercase letters, digits, dots and dashes, starting with a letter or digit. Never reuse one across stages |

## Stage and process

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_ENV` | `dev` | `prod` turns on the production checks ([Dev and prod](#dev-and-prod)) and JSON logs; `dev` or unset turns them off; anything else is an error |
| `GUARDIAN_HTTP_ADDR` | `127.0.0.1:3100` (the image: `0.0.0.0:3100`) | API listener |
| `GUARDIAN_LOG_FORMAT` | `text` (`json` under `GUARDIAN_ENV=prod`) | `text` or `json`; blank means the default |
| `RUST_LOG` | `info` | `tracing` filter directives; invalid directives stop startup. HTTP-client and AWS SDK targets are dropped whatever it says |
| `GUARDIAN_SHUTDOWN_READY_DELAY_SECS` | 5 (0 to 60) | After SIGTERM, `/ready` answers 503 this long before the listener closes |
| `GUARDIAN_SHUTDOWN_GRACE_SECS` | 20 (1 to 300) | Then in-flight requests get this long; after it the process exits with status 1. The platform's stop timeout must exceed both together |
| `GUARDIAN_REQUEST_TIMEOUT_SECS` | 30 (5 to 300) | A request still running is answered `504 request_timeout`; the database statement timeout and the pool wait are 2 seconds less |
| `GUARDIAN_MAX_REQUEST_BYTES` | 1048576 (1024 to 16777216) | Largest request body; any other value stops startup |
| `GUARDIAN_CORS_ALLOWED_ORIGINS` | unset: any origin, without credentials | Comma-separated browser origins allowed to call the API with credentials (cookies); when unset, browsers may call from any origin but send no cookies. Each origin is scheme, host and optional port (`https://app.example.com`; a trailing `/` is dropped); `*`, `null`, paths, queries and userinfo are refused, and so is a value that names no origin. Required under `GUARDIAN_ENV=prod`, and https only: a deployment with no browser clients sets its own public origin. Session cookies are `SameSite=Strict`, so a listed origin keeps a session only when it is on the same site (registrable domain) as the coordinator; an app on another site can call the API but cannot log in |
| `GUARDIAN_CLIENT_IP_HEADER` | unset | Where rate limits and login-challenge bounds take the client address from. Unset: the rightmost `X-Forwarded-For` entry ([Rate limits](#rate-limits)). `cf-connecting-ip`: Cloudflare's `CF-Connecting-IP`, falling back to unset when it is missing or not an address. Only behind Cloudflare, with the load balancer admitting Cloudflare's ranges alone: a client reaching it directly could set the header to any address |
| `GUARDIAN_INSECURE_COOKIES` | `false` | Boolean; `true` drops `Secure` from cookies, for local HTTP only, and is refused under `GUARDIAN_ENV=prod` |

A request answered `504 request_timeout` has an unknown outcome: its handler
keeps running to the end, so its transaction commits or rolls back as a whole.
A handler that panics answers `500 internal_error`. A SIGTERM or SIGINT during
startup (for example while waiting for the migration lock) ends the process at
once with status 0.

Logging comes from `guardian-logging`. JSON logs are one object per line with
event fields at the top level, colour codes appear only on a terminal, and
events of the HTTP client libraries and the AWS SDK are always dropped,
because they can name RPC hosts, secret ids and signed requests.

## Sessions

Shared by both families; any value outside its range stops startup.

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_SESSION_TTL_SECS` | 28800 (300 to 28800) | Signer session lifetime, reported in `/status` (Stellar SESS-9) |
| `GUARDIAN_MAX_SIGNERS_PER_SESSION` | 16 (1 to 64) | Signers one session can hold (LIM-6) |
| `GUARDIAN_MAX_OPEN_CHALLENGES_PER_CLIENT` | 64 (at least 1) | Unconsumed, unexpired login challenges per client address, IPv6 by /64 (LIM-13). After the store refuses a client at this cap, the process refuses that client's challenge requests itself for up to 5 seconds, without a database check, even with rate limiting off; each such `429` still reports the store's retry time (the earliest expiry of the client's open challenges, up to the challenge lifetime) |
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
| `GUARDIAN_STELLAR_CONFIG` | none | Path of the Stellar networks JSON file ([format](#stellar-networks-file)) |
| `GUARDIAN_EVM_CONFIG` | none | Path of the EVM chains JSON file ([format](#evm-chains-file)) |
| `GUARDIAN_RPC_IDENTITY_RECHECK_SECS` | 3600 (15 to 3600; 15 is the health probe interval) | How often each RPC URL's network identity is checked again; a URL that serves another network is not used until it serves the configured one |

An RPC answer larger than 8 MiB (Stellar) or 1 MiB (EVM) counts as a failed
read, and RPC redirects are not followed. The server refuses to start when a
Stellar network's `max_proposal_lifetime_ledgers` exceeds the network's
`maxEntryTTL`. The Stellar login message names no web origin, a recorded risk
(`DESIGN.md`, Known limitations).

## Database and storage

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_DB_POOL_MAX_SIZE` | 16 (1 to 256) | Pooled connections per process; each process also opens one per sweeper (one for sessions and challenges, plus one per served family) and one for migrations at startup |
| `GUARDIAN_SWEEP_INTERVAL_SECS` | 3600 (60 to 86400) | How often expired proposals, challenges and sessions are deleted. The first sweep runs 30 to 90 seconds after start |
| `GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT` | 100 (1 to 10000) | Active proposals one account may hold, and half of it (at least 1) for each proposer, so one signer cannot fill an account the others share (two signers together still can; at a cap of 1 the share is the whole cap, so the first proposer can). The share applies to single-signer accounts too. A Stellar proposal hidden after a network reset (its creation ledger more than 720 above the latest ledger) counts against neither. Every create first deletes the account's expired ones, and a create refused by the cap, the share or the nonce key limits below also removes executed ones, 500 stored proposals at a time, trying again after each 500 that removed any and after the last, until it fits or all were read. Above 500, a cleanup that read several pages and still ended refused pauses the account's next one for 30 seconds. Lists are paged (`limit`, default 100, at most 500), and clients read until `next_cursor` is null. Independently of this setting, an EVM account's active proposals may use at most 8 distinct nonce keys, and one proposer's active proposals at most 4 (fixed limits, so a list request makes at most 8 concurrent `getNonce` reads, a cleanup at most 8 per page of 500 it reads, and one signer cannot hold every key; two signers together still can). A create in a key its proposer already holds is never refused by them; one past them gets the same answer |
| `GUARDIAN_STORAGE_ENCRYPTION_KEY` | none | Base64 of a 32-byte key; one of the three key sources |
| `GUARDIAN_STORAGE_ENCRYPTION_KEY_ID` | `k1` | Key id of `GUARDIAN_STORAGE_ENCRYPTION_KEY`; an error without it |
| `GUARDIAN_STORAGE_ENCRYPTION_KEY_FILE` | none | Owner-only (`0600`) key document `{"active": "<kid>", "keys": {"<kid>": "<base64>"}}`, which allows rotation |
| `GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID` | none | The same document in AWS Secrets Manager, read once at startup with the default AWS credentials |

`sslmode=verify-full` is the production setting. A URL without `sslmode`
connects without TLS (not libpq's `prefer`). The libpq environment variables
that would change only the migration connection are refused at startup:
`PGHOSTADDR`, `PGSSLROOTCERT`, `PGSSLCERT`, `PGSSLKEY`, `PGSSLCRL`,
`PGSSLCRLDIR`, `PGSSLNEGOTIATION`, `PGSERVICE`, `PGSERVICEFILE`, `PGOPTIONS`,
and `PGPORT` when the URL names no port.

Lists (`GET /<family>/proposals`) return pages of up to `limit` proposals
the session can see (default 100, at most 500) with a sealed `next_cursor`.
A page can be short while more follow, because executed and expired
proposals are deleted and left out, and one request reads at most 1000
stored rows; read until `next_cursor` is null, as the clients do.

### Storage encryption

Off unless a key source is set, and required under `GUARDIAN_ENV=prod`. Set
exactly one of `GUARDIAN_STORAGE_ENCRYPTION_KEY` (with an optional
`_KEY_ID`), `_KEY_FILE` or `_KEY_SECRET_ID`; two sources, or a key id without
a key, stop startup. The file and secret forms allow rotation: new writes use
`active`, and older envelopes keep opening by their key id.

With a key, `accounts.settings` and the proposal `facts`, `snapshot` and
`payload` are stored as AES-256-GCM envelopes bound to their row and column;
identity, routing, expiry and signature columns stay plaintext, and so does
`proposals.observation_key`, the nonce key of an EVM proposal's user
operation (the account's count of distinct keys runs in SQL). It is public
on chain once the operation executes, but not for a proposal that is
cancelled or never executes, and for an account whose nonce key embeds its
validator's address (the OpenZeppelin account's does) it discloses that
address, which the encrypted settings otherwise hide. The first
encrypted start writes a marker to `storage_metadata`. Startup then fails if
encryption is turned on for a database that already holds plaintext accounts
or proposals, if an encrypted database starts without a key, or if the key
that initialized it is no longer configured. The variable names match
Guardian's.

## Rate limits

Per process, divided by `GUARDIAN_MAX_REPLICAS` (never below one each).
Every limit and `GUARDIAN_MAX_REPLICAS` is a positive integer; 0 stops
startup.

| Variable | Default | Limit |
|---|---|---|
| `GUARDIAN_RATE_LIMIT_ENABLED` | `true` | `false` turns every limit off; refused under `GUARDIAN_ENV=prod` |
| `GUARDIAN_MAX_REPLICAS` | 1 | The most processes that can run at once; required under `GUARDIAN_ENV=prod`, where no limit may be below it, and at most 64 (the fixed operator challenge limit below) |
| `GUARDIAN_RATE_BURST_PER_SEC` | 200 | Per client address and route, per second |
| `GUARDIAN_RATE_PER_MIN` | 5000 | Per client address, per minute |
| `GUARDIAN_RATE_VERIFY_PER_MIN` | 10 | Login verifications per address, network and signer, counting those whose nonce names an open challenge for that network and signer (operator verify counts every attempt, per address and public key, in a count of its own) |
| `GUARDIAN_RATE_REGISTER_PER_MIN` | 10 | Registrations per session, and per account and address |
| `GUARDIAN_RATE_REGISTER_PER_ADDRESS_PER_MIN` | 30 | Registrations per client address, whatever the session or account |
| `GUARDIAN_RATE_PROPOSAL_WRITES_PER_MIN` | 60 | Proposal creates and approvals per session |
| `GUARDIAN_RATE_PROPOSAL_WRITES_PER_ADDRESS_PER_MIN` | 180 | Proposal creates and approvals per client address, IPv6 by /64, whatever the session (a client with many /64 prefixes gets this many per prefix) |
| (fixed) | 64 per 5 minutes | Operator challenge requests per client address, whatever the key |

List, get, executable and cancel have only the per-address limits.

A registration or proposal write is checked against its session limit (for
registrations, then the account and address limit) before the per-address
limit, so a request refused by a narrower limit uses none of the address's
budget. A request the per-address limit refuses still counts against the
narrower limits, which can stay used up after the address's minute starts
again.

The client address is the rightmost `X-Forwarded-For` entry; with no
`X-Forwarded-For` header, `X-Real-IP`; otherwise the connection address. A
rightmost entry that is not an address is ignored, together with
`X-Real-IP`. So the server must be reachable only through a load balancer
that sets these headers. Behind a CDN the rightmost entry is the CDN's
address and every user shares the CDN's few addresses. Behind Cloudflare, set
`GUARDIAN_CLIENT_IP_HEADER=cf-connecting-ip` and let the load balancer admit
only Cloudflare's ranges (`OPERATING.md`, What production needs).

## Operators

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_OPERATOR_ALLOWLIST_PATH` | none (operator API off) | Allowlist JSON file ([format](#operator-allowlist-file)), read on every operator call |
| `GUARDIAN_OPERATOR_ORIGINS` | none | Comma-separated browser origins allowed on operator routes, in the same form as `GUARDIAN_CORS_ALLOWED_ORIGINS`; https only under `GUARDIAN_ENV=prod` |
| `GUARDIAN_OPERATOR_SESSION_TTL_SECS` | 28800 (300 to 28800) | Operator session lifetime |

The operator API (pause and account listing; `DESIGN.md`, Operators) is in
`openapi/openapi-operator.json`.

- Every operator call checks the allowlist file's metadata and rereads it
  when it changed, so removing a key ends its sessions on its next call. A
  file that cannot be read refuses every operator call. Replace it by atomic
  rename.
- Operator routes send no CORS headers and refuse any request whose `Origin`
  is not in `GUARDIAN_OPERATOR_ORIGINS`. Browsers send `Origin` even on
  same-origin POSTs, so a web console needs its origin listed even when the
  coordinator serves it; command-line tools send none.
- The pause reason is returned to signers in `GUARDIAN_ACCOUNT_PAUSED`, so it
  must not contain incident details.
- Pauses, unpauses, logins, logouts, permission denials and revocations are
  recorded in the `operator_actions` table; pruning it is an operator
  database task.

## Metrics

| Variable | Default | Meaning |
|---|---|---|
| `GUARDIAN_METRICS_ENABLED` | `false` | Serve Prometheus metrics on their own listener |
| `GUARDIAN_METRICS_ADDR` | `127.0.0.1:9464` (the image: `0.0.0.0:9464`) | Metrics listener. In the image, enabling metrics without a bearer token stops startup unless this is set to a loopback address (for a collector in the same task or pod) |
| `GUARDIAN_METRICS_PATH` | `/metrics` | Metrics path: starts with `/` and names a path (`/` alone is refused) |
| `GUARDIAN_METRICS_BEARER_TOKEN` | none | At least 16 characters; required when the address is not loopback |

Metrics are never served on the API port.

- Labels: `family`, `network`, `operation` (the route template, `unmatched`
  for unknown methods), `method` (the RPC method), `outcome`, `status`,
  `limit`, `kind`, `reason` and `action`. No account, signer, proposal,
  session or URL appears in a label.
- `coordinator_build_info` is a constant 1, refreshed every 15 seconds: a
  heartbeat that does not depend on traffic. A gauge not set for 60 seconds
  leaves the scrape, so if the refresh stops, the heartbeat and the health
  and pool gauges disappear instead of freezing.
- Database: `coordinator_db_pool_acquire_duration_seconds{store,outcome}`
  (wait for a pooled connection, `ok` or `failed`),
  `coordinator_storage_operation_duration_seconds{store,operation}` and
  `coordinator_storage_errors_total` (stores `auth`, `session`, `proposals`,
  `operator`).
- `coordinator_sweep_runs_total` counts proposal sweeps per family and
  network, and the session sweep as `family="core", network="auth"`; a
  proposal sweep whose network clock could not be read counts as `failed`.
- The standard `process_*` series (CPU, resident memory, file descriptors,
  threads) come from `metrics-process`, as in Guardian.

## Files

The network and allowlist files are JSON. Unknown fields are refused, so a
misspelled option stops startup instead of being ignored.
Every stack in `examples/` carries ready-to-edit files for Stellar testnet
and Sepolia (`examples/README.md`, Network files).

### Stellar networks file

```json
{"networks": [{
  "name": "stellar-testnet",
  "network_passphrase": "Test SDF Network ; September 2015",
  "rpc_urls": ["https://soroban-testnet.stellar.org"],
  "account_wasm_hashes": ["1b5f4534a76322da2ad7c745f6900857a6802b0ca79850c35a03561df997785a"],
  "ed25519_verifier_wasm_hashes": ["<64 lowercase hex>"],
  "webauthn_verifier_wasm_hashes": ["<64 lowercase hex>"]
}]}
```

| Field | Default | Meaning |
|---|---|---|
| `name` | required | The network name clients send; unique in the file |
| `network_passphrase` | required | Checked against each RPC URL's `getNetwork` |
| `rpc_urls` | required | http or https URLs with a host, tried in order with failover; they may carry an API key and are never logged |
| `account_wasm_hashes` | empty | Account code whose rules registration reads from contract storage, every rule id up to 1000 (the OpenZeppelin smart account; the spec's fixture is `1b5f4534...785a`). Any other Wasm account still registers, read through its views, rule ids 0 to 31. Listed in `/status`. Adding a release: STELLAR_CODE_HASHES.md, Account code hashes |
| `ed25519_verifier_wasm_hashes`, `webauthn_verifier_wasm_hashes` | required, may be empty | Verifier contract code accepted for each signer kind. Adding a release: STELLAR_CODE_HASHES.md, Verifier code hashes |
| `max_proposal_lifetime_ledgers` | 121680 (at least 1) | Furthest a proposal's expiration may lie ahead |
| `payload_max_bytes` | 262144 (at least 1) | LIM-1 |
| `auth_entry_max_bytes` | 65536 (at least 1) | LIM-2 |
| `webauthn_sig_data_max_bytes` | 4096 (at least 1) | LIM-3 |
| `delegated_entry_max_bytes` | 2048 (at least 1) | LIM-4 |
| `rpc_timeout_ms` | 10000 (100 to 60000) | Each RPC request's timeout (LIM-16) |

### EVM chains file

```json
{"chains": [{
  "chain_id": 11155111,
  "rpc_urls": ["https://sepolia.example/v2/<key>"],
  "entrypoint": "0x0000000071727de22e5e9d8baf0edac6f37da032"
}]}
```

| Field | Default | Meaning |
|---|---|---|
| `chain_id` | required, positive | Checked against each RPC URL's `eth_chainId`; unique in the file |
| `rpc_urls` | required | http or https URLs with a host, tried in order; they may carry an API key and are never logged |
| `entrypoint` | required | The ERC-4337 EntryPoint, `0x` and 40 lowercase hex characters |
| `rpc_timeout_ms` | 10000 (100 to 60000) | Each RPC request's timeout |

### Operator allowlist file

```json
{"operators": [
  {"public_key": "<64 lowercase hex>", "label": "alice", "permissions": ["dashboard:read", "accounts:pause"]}
]}
```

| Field | Meaning |
|---|---|
| `public_key` | The operator's Ed25519 public key, 64 lowercase hex characters; listed once |
| `label` | Optional; returned with the operator's session |
| `permissions` | `dashboard:read` (list accounts) and `accounts:pause` (pause and resume); may be empty |

## Build

| Variable | Meaning |
|---|---|
| `GUARDIAN_GIT_COMMIT` | Build-time (Docker build argument): the commit `/status` and the image label report |

## AWS SDK

With `GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID`, the standard AWS variables
apply (`AWS_REGION`, credentials from the ECS task role or the usual chain).
