# Production

This stack runs the coordinator with `GUARDIAN_ENV=prod`, which refuses
to start with any setting unsafe in production and lists every problem at
once. It follows each production recommendation:

| Recommendation | How the stack does it |
|---|---|
| A pinned image | `COORDINATOR_IMAGE` must be set; use a release tag or digest, never `latest` |
| TLS to the database, verified | `sslmode=verify-full` with the CA at `/etc/guardian/tls/ca.pem`; `gen-certs.sh` makes a CA and certificate for the bundled Postgres |
| Storage encryption at rest | `GUARDIAN_STORAGE_ENCRYPTION_KEY` (on AWS, `GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID`); set before the first start |
| HTTPS in front, server not exposed | Caddy terminates TLS on 443 and is the only way in; cookies are `Secure` |
| Rate limits keyed on the real client | Caddy sets `X-Forwarded-For` to the client it sees and trusts no incoming one; `GUARDIAN_MAX_REPLICAS` is set |
| Explicit browser origins | `GUARDIAN_CORS_ALLOWED_ORIGINS`, required and https only; the stack's own origin when no browser app calls it |
| Protected metrics | `GUARDIAN_METRICS_BEARER_TOKEN`; published on the host's loopback only |
| A deployment id per deployment | `GUARDIAN_DEPLOYMENT_ID` is the public host name |
| A clean shutdown | `stop_grace_period` exceeds the ready delay plus the grace period |
| Least privilege | Read-only root file system, no capabilities, `no-new-privileges` |
| Secrets out of the repository | `.env` is git-ignored and owner-only. Its values reach the container as environment variables, which `docker inspect` shows; see What it does not give you |

## Run

The image must be pinned: pull a release, or build one from the repository
root with `docker build -t guardian-coordinator:local .`
and set `COORDINATOR_IMAGE=guardian-coordinator:local`.

Run `gen-certs.sh` before the first `docker compose up`: started without the
files, Docker creates root-owned directories in their place.

```sh
cp .env.example .env && chmod 600 .env    # fill in every <...> value
./gen-certs.sh
docker compose up -d
docker compose logs coordinator           # a refused setting is listed here
curl -sk https://localhost/ready           # -k: Caddy's local CA for localhost
```

With other host ports (`COORDINATOR_HTTPS_PORT`), use the https port
directly (`https://localhost:8443`): Caddy's redirect from http names the
default port. Put that port in `GUARDIAN_CORS_ALLOWED_ORIGINS` too
(`https://localhost:8443`).

With `COORDINATOR_DOMAIN=localhost` Caddy issues its own certificate, which
browsers and clients do not trust until you trust Caddy's root
(`docker compose cp proxy:/data/caddy/pki/authorities/local/root.crt .`). A public domain whose
DNS points at the host gets a Let's Encrypt certificate instead.

## What it does not give you

Real production also needs:

- **Your networks.** `stellar.config.json` and `evm.config.json` serve
  Stellar testnet and Sepolia through public, rate-limited RPCs. Replace them
  with the networks you serve (mainnet) and provider RPC URLs, and set
  `COORDINATOR_DOMAIN` and `GUARDIAN_DEPLOYMENT_ID` to the public host name
  and `GUARDIAN_CORS_ALLOWED_ORIGINS` to the https origins of your browser
  apps, or with none to the coordinator's own (`https://<host name>`, with
  the port when it is not 443).
- **Certificate renewal.** `gen-certs.sh` certificates last 365 days; after
  that the database connection fails. Renew before then, or use a managed
  database with its provider's CA. Keep `certs/ca.key` off the host once the
  certificates exist.

- **A managed database** with backups, point-in-time recovery and failover.
  Point `GUARDIAN_DATABASE_URL` at it, mount its CA as `certs/ca.pem`, and
  remove the `postgres` service.
- **More than one host.** For several replicas, combine this file with the
  proxy of [`../scaling`](../scaling), or run the image on your orchestrator with the same
  environment; set `GUARDIAN_MAX_REPLICAS` to the most that can run.
- **Alerting** on `/ready`, the error rate and the metrics
  ([`docs/OPERATING.md`](../../docs/OPERATING.md), Monitoring).
- **Key custody.** The storage key and the database password in `.env` sit
  on the host and are visible to anyone who can run `docker inspect`. On AWS
  keep the key in Secrets Manager (`GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID`);
  elsewhere a key file (`GUARDIAN_STORAGE_ENCRYPTION_KEY_FILE`, owner-only and
  readable by the container's user 10001) keeps it out of the environment.
  Keep a copy offline: losing it loses the stored proposals.

[`docs/OPERATING.md`](../../docs/OPERATING.md) covers each of these for any
platform.
