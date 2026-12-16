# Operating the coordinator

Running the coordinator in production, on any platform: what the image
provides, what a deployment must give it, what to monitor and how to act on
it. Every setting is in `CONFIGURATION.md`; startup and request errors are in
`TROUBLESHOOTING.md`; `examples/production/` is a complete single-host stack
that follows this page.

OpenZeppelin runs hosted instances on AWS; their infrastructure and runbook
are maintained privately and rely only on what this page describes.

## The image

`ghcr.io/openzeppelin/guardian-coordinator`, `linux/amd64`, built and
published by `.github/workflows/image.yml` (`RELEASING.md`).

| | |
|---|---|
| Tags | `vX.Y.Z` (a release), `sha-<full commit>` and `main` (each push to `main`), `latest` (the newest release). A variant with fewer families adds them as a suffix: `v1.2.0-stellar`, `sha-<commit>-stellar` |
| Provenance | Every published digest carries a signed build-provenance attestation from `image.yml`, on a `v*` tag or on `main`, naming the commit it was built from |
| Families | The label `io.openzeppelin.guardian-coordinator.families` (for example `stellar,evm`) lists the families compiled in; a configuration for any other family stops startup |
| Process | Runs as user `10001:10001`, needs no writable root file system, listens on `0.0.0.0:3100` (API) and, with metrics on, `0.0.0.0:9464` |
| Database | Applies its migrations at startup, before serving |
| `GET /status` | `version` (the release), `git_commit` (the commit built), each family's networks and their health |
| `GET /ready` | 200 while the server can serve (its database pool answers), 503 otherwise and during shutdown |
| Shutdown | On SIGTERM, `/ready` answers 503 for `GUARDIAN_SHUTDOWN_READY_DELAY_SECS`, then in-flight requests get `GUARDIAN_SHUTDOWN_GRACE_SECS`; the platform's stop timeout must exceed both together |

Deploy by digest or by a release tag, never `latest`. To check an image
before deploying it:

```bash
gh attestation verify oci://ghcr.io/openzeppelin/guardian-coordinator@<digest> \
  --repo OpenZeppelin/guardian-coordinator \
  --cert-identity-regex '^https://github\.com/OpenZeppelin/guardian-coordinator/\.github/workflows/image\.yml@refs/(heads/main|tags/v[0-9]+\.[0-9]+\.[0-9]+)$'
```

The image with every family is the one releases name and qualification
(`QUALIFICATION.md`) covers; run variants outside production.

## What production needs

`GUARDIAN_ENV=prod` refuses to start with settings unsafe in production and
lists every problem at once (`CONFIGURATION.md`, Dev and prod). Beyond what
it checks:

- **Postgres with TLS, backups and point-in-time recovery.** The server
  connects with `sslmode=verify-full`. All state is in the database; the
  tasks are stateless.
- **The storage key in a secret store**, with an offline copy of every key
  id ever active: losing it makes every encrypted row unreadable
  (`CONFIGURATION.md`, Storage encryption).
- **Only a proxy or load balancer can reach the server.** Rate limits key on
  the client address, taken from the rightmost `X-Forwarded-For` entry, the
  one the nearest proxy adds; a client reaching the server directly could set
  it. Behind a CDN, let only the CDN reach the load balancer. Behind
  Cloudflare, `GUARDIAN_CLIENT_IP_HEADER=cf-connecting-ip` takes the client
  from `CF-Connecting-IP`; behind any other CDN every user shares the CDN's
  few addresses, so raise the per-address limits or keep the CDN out of the
  API path (`CONFIGURATION.md`, Rate limits).
- **A host name on the same site as the browser apps.** Session cookies are
  `SameSite=Strict`: the API host must be same-site with every browser
  client origin (for example `coordinator.example.com` and
  `app.example.com`) and with any operator console origin in
  `GUARDIAN_OPERATOR_ORIGINS`. `GUARDIAN_ENV=prod` refuses to start without
  `GUARDIAN_CORS_ALLOWED_ORIGINS`: list the browser client origins, or, with
  none, the coordinator's own public origin.
- **Egress to every RPC URL**, on its port.
- **Enough database connections.** Each replica holds up to
  `GUARDIAN_DB_POOL_MAX_SIZE` (default 16) pooled connections, plus one per
  sweeper (one for sessions and one per served family) and one for
  migrations at startup, and a rolling deployment briefly runs twice the
  replicas. Size `max_connections` for that peak plus superuser headroom.
- **`GUARDIAN_MAX_REPLICAS`** set to the most replicas that can run. Rate
  limits are kept per replica and divided by it, so every limit must be at
  least that; the default verify and register limits are 10 per minute, so
  above 10 replicas raise them.

## Monitoring

Enable metrics (`CONFIGURATION.md`, Metrics) and keep the listener private:
loopback for a sidecar collector, or a bearer token. The server logs one JSON
object per line under `GUARDIAN_ENV=prod`; RPC URLs, which often carry
provider keys, appear in logs only by their index in the configuration.

Alert on these. The thresholds are the ones OpenZeppelin's deployment uses;
each signal is explained below.

| Signal | Source | Alert when |
|---|---|---|
| Not ready | `GET /ready` (your load balancer's health check) | any replica fails it for a few minutes |
| Server errors | `coordinator_http_requests_total{status=~"5.."}`; `ERROR` log lines | the 5xx rate rises, or any `internal_error` |
| Latency | `coordinator_http_request_duration_seconds`, `coordinator_rpc_call_duration_seconds` | p99 rises |
| Heartbeat missing | `coordinator_build_info` (constant 1, refreshed every 15 s) | more than half of a replica's samples are missing for 10 minutes: the alerts below are blind for it |
| Network unavailable | `coordinator_network_health{status="unavailable"}` | a configured network has had no usable RPC URL for 10 minutes |
| RPC identity mismatch | `coordinator_rpc_identity_mismatches_total` | it increases |
| RPC failures | `coordinator_rpc_calls_total` by `outcome` | over 25% of calls fail for 15 minutes, counting `transport`, `timeout`, `http_status`, `rpc_error` and `invalid_body` (not `refused`) |
| Database pool waiting | `coordinator_db_pool_waiting` | above 0 for 5 minutes |
| Sweeps failing | `coordinator_sweep_runs_total{outcome="failed"}` | three failures within three sweep intervals (fewer when the interval is long) |
| Database resources | your database's CPU, free storage and memory | as for any Postgres |

### Not ready, or server errors

`/ready` fails when the database pool cannot hand out a connection.

1. Did a replica stop? Its last log lines name the reason. Startup failures
   name the setting: a `GUARDIAN_ENV=prod` refusal lists every unsafe
   setting; a storage-encryption refusal means the key document and the
   database's marker disagree. Never "fix" that by removing the key.
2. Is the database reachable and healthy (CPU, memory, connections)?
3. Group the `ERROR` lines by `message`. `storage_error` or `request_timeout`
   codes: the database is slow or the pool is exhausted (see Database pool
   waiting). `internal_error`: a panic, whose line is in the log.
4. 5xx at the load balancer without 5xx from the server: no replica was
   ready, or the load balancer's idle timeout cut a request (keep
   `GUARDIAN_REQUEST_TIMEOUT_SECS` below it).

### Latency

Compare HTTP and RPC latency. RPC up means a provider; HTTP up with RPC flat
means the database or CPU: add replicas (and raise `GUARDIAN_MAX_REPLICAS`
and the rate limits with them) or give each more CPU.

### Heartbeat missing

The metrics collection for a replica stopped, so every alert on coordinator
metrics is blind for it. Check the collector, then replace the replica. If
the server's own refresh stopped (the heartbeat and the health and pool
gauges leave the scrape after 60 seconds), its log shows a panic: replace it
and file a bug.

### Network unavailable

A configured network has had no usable RPC URL; its accounts cannot
register, propose or approve.

1. `GET /status`: per network `status`, `rpc_urls_usable` and the
   observation age.
2. Log warnings from that network; "RPC URL failed repeatedly" names a URL
   by its index in the configuration.
3. Provider outage: add or swap an RPC URL in the network's configuration
   file (Changing the configuration, below).

### RPC identity mismatch

An RPC URL answered for a different network (chain id, network passphrase or
genesis) than configured. The coordinator stopped using it, so this is not an
outage, but the URL is wrong or the provider is misbehaving. Treat a URL that
changes networks without a configuration change as hostile: remove it.

### RPC failures

`transport`, `timeout` and `http_status` point at the provider or egress;
`rpc_error` and `invalid_body` (also an answer of the wrong shape) at a
provider returning errors or a node out of sync. Add or swap URLs. `refused`
(an EVM call that reverted, ran out of gas or returned over 1 MiB, or a
Stellar ledger-entry or simulation answer over 8 MiB) is a contract's answer
or cannot be blamed on the URL, and is not a failure.

A URL whose calls to one RPC method fail 3 times in a row (a timeout that had
less than half the RPC timeout because the request's own deadline was near, a
contract's revert, or a wrong-network answer does not count) is tried last for
that method for 30 seconds, so those reads go to the other URLs first
(`coordinator_rpc_breaker_opened_total`, and an "RPC URL failed repeatedly"
warning). A call to that method that answers puts it back: the health
probe's `eth_blockNumber` or `getLatestLedger` restores only that method,
and other methods (`eth_call`, `getLedgerEntries`, `simulateTransaction`)
wait for a read's trial after the 30 seconds. With one URL per network there
is nothing to skip to, so configure at least two from different providers.

### Database pool waiting

Requests waited for a database connection. Check the database's CPU and its
slow-query log. Add replicas only if the database has connections to spare
(What production needs, above).

### Sweeps failing

Expired proposals, challenges or sessions are not being deleted. The log says
`proposal sweep failed` (with the reason; "the expiry cutoff could not be
read" means that network's RPC is down) or `session sweep failed` (a
database error). Nothing is lost while it lasts; the tables grow.

### Database resources

Check what grows: `proposals` (sweeps failing?) and `operator_actions`, which
is append-only and never swept; archive and prune rows older than your
retention window. For CPU and memory, find the top statements before
resizing.

## Procedures

### Changing the configuration

The server reads its configuration (variables and the network and operator
files) once at startup. A change reaches a replica when it is replaced, so
roll every replica after changing a value. Until then:

- an RPC URL or API key change is not in effect: revoke an old provider key
  only after every replica runs the new file;
- a removed operator keeps access: for an urgent removal, replace every
  replica at once and watch it complete.

Stellar code hashes have their own procedure (`STELLAR_CODE_HASHES.md`).

### Rotating the storage key

An older replica cannot open rows written under a key id it does not have,
so rotate in two rollouts:

1. Add the new key to `keys`, keep `active` unchanged, and replace every
   replica.
2. Once every replica has the new document, set `active` to the new key id
   and replace them again.

Never remove an old key while rows still use it. Keep every key id ever
active, offline.

### Backups and restore

The database is the only state. Besides its backups, a restore needs:

- **the storage key document**, with every key id the rows use: encrypted
  rows are ciphertext without it;
- **the configuration files** (networks, operator allowlist), kept where you
  author them.

To restore: stop the replicas (no writes), restore the database to a time
before the damage, point the server at it, and start. On start the server
checks the database's storage-encryption marker against the key document and
refuses a mismatch. Practise it before you need it.
