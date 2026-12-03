# Deploying the coordinator

The coordinator ships as a container image
(`ghcr.io/openzeppelin/guardian-coordinator`) configured entirely by
environment variables (`CONFIGURATION.md`). Any platform that runs a container
next to Postgres can host it; `examples/production/` lists what a production
deployment needs.

OpenZeppelin runs it on AWS: ECS Fargate behind an HTTPS load balancer,
Postgres on RDS, secrets in Secrets Manager, alarms to Slack or email, behind
Cloudflare. That stack is Terraform over the `guardian-commons` modules and
lives in the private repository `OpenZeppelin/guardian-workflows`, under
`guardian-coordinator/`, with its environments, the roles a deploy uses, and
the certificate and DNS records. Its Terraform is applied by hand. This
repository only rolls out images: `.github/workflows/aws-deploy.yml`.

## Rolling out an image

Run `aws-deploy.yml` (Actions, AWS Deploy) with an environment and a version:

- `v1.2.3`: a release, for any environment;
- `sha-<full commit>`: an image from `main`, on testnet only.

The workflow:

1. resolves the version to a digest and verifies that digest's
   build-provenance attestation: signed by `image.yml` on the release tag (or
   on `main` for a `sha-` version), for the commit the version names;
2. checks the image's families label against the families the environment
   serves (variable `FAMILIES`), and on mainnet that the image has every
   family;
3. waits for the environment's protection rules (reviewers on mainnet);
4. through GitHub OIDC, assumes the environment's role in the root account,
   then the deploy role in the product account;
5. copies the image into the stack's ECR repository, tagged
   `sha256-<digest>` (tags there are immutable);
6. registers a revision of the task definition the service runs, with only
   the `server` container's image changed, and waits until the service is
   stable (the circuit breaker rolls a failing deployment back);
7. checks that `/status` on the public URL reports the commit (and, for a
   release, the version), and that `/ready` answers.

It never runs Terraform. A release that needs infrastructure (a new setting,
secret or permission) says so in its `CHANGELOG.md` entry ("Requires an
infrastructure apply"); the stack is applied first, with the image the
service runs, and the image rolled out after.

**Rollback.** Run the workflow with the previous version, or run the
`aws ecs update-service` command its summary prints, which names the task
definition that ran before.

Each GitHub environment (`testnet`, `mainnet`) allows deployments from `main`
only and defines `AWS_REGION`, `STACK_NAME`, `ROLE_FOR_OIDC`,
`ROLE_TO_ASSUME`, `FAMILIES` and `PUBLIC_URL`; the stack's first deployment
(guardian-workflows `guardian-coordinator/README.md`) creates the roles and
gives their values.

## Releases

Every image the `Image` workflow publishes (pushes to `main` and `v*` tags)
carries a signed build-provenance attestation, plus BuildKit's SBOM and full
provenance. Release images (a `v*` tag, or a variant built by hand from one)
wait for approval in the GitHub environment `release`, which the npm publish
shares; images from `main` are not gated. A release is a `vX.Y.Z` tag on a
commit on `main`, matching the workspace version in `Cargo.toml` (which
`/status` reports); the workflow then creates the GitHub release with the image
digest and the pinned guardian-commons commit. Before tagging, move the
`Unreleased` entries of `CHANGELOG.md` under the new version, and mark any
that need an infrastructure apply.

Mainnet deploys releases only, which `aws-deploy.yml` enforces. Protect `v*`
tags with a GitHub tag ruleset (who may create them, no updates or
deletions).

The same `v*` tag also starts `publish-npm.yml`, which publishes each
TypeScript client whose `package.json` version is not on npm yet (trusted
publishing with provenance; clients keep their own versions, so bump a
client's version to release it). A manual run publishes selected clients and
is a dry run by default.

## Images and families

Pushes and tags build the image with every family. A variant with only some
families is built by running the `Image` workflow by hand with `families`
(for example `stellar`), from `main` or a release tag. It is smoke-tested,
attested like any other image, and tagged with its families as a suffix:
`v1.2.0-stellar`, `main-stellar`, `sha-<commit>-stellar`. A variant never
takes `latest`, and a release variant is built once: a second run for the same
tag and families is refused. The run's summary gives the digest. The GitHub
release names only the image with every family, and qualification
(`docs/QUALIFICATION.md`) runs against that image, not against variants.
A hand run that names every family is skipped: pushes publish that image.
Start one hand run per ref at a time: GitHub keeps one queued run per ref and
cancels an older queued one. Update tooling may read `v1.2.0-stellar` as a
semver prerelease; pin variants by digest.

Each image carries the label `io.openzeppelin.guardian-coordinator.families`.
`aws-deploy.yml` reads it from the attested image and refuses an image without
it, or one that lacks a family the environment serves (the server would refuse
that family's configuration at startup anyway). The stack's own plan checks
the same label. `aws-deploy.yml` rolls out the versions above, so variants are
deployed by the stack's hand apply, outside mainnet: mainnet runs only the
image with every family, the one qualification covers.

Upgrading from an image built before families were optional: a configuration
file that lists no network now stops startup. Stop serving the family
instead.

`scripts/test-image.sh` with `FAMILIES=stellar` builds and checks a variant
locally.

Whether a family gets its own release line (its own tags and cadence) is not
decided yet.

## Rotating the storage key

The server reads the key document (`GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID`)
once at startup, and an older task cannot open rows written under a key id it
does not have. Rotate in two steps:

1. Add the new key to `keys`, keep `active` unchanged, and replace every task
   (on ECS, `aws ecs update-service --force-new-deployment`). Nothing in the
   task definition changes: it names the key secret, not a version of it.
2. Once every task has the new document, set `active` to the new key id and
   replace the tasks again.

Never remove an old key while rows still use it.

## Metrics, logs and alarms

The server logs JSON (`GUARDIAN_LOG_FORMAT=json`) and serves Prometheus metrics
on `127.0.0.1:9464`, reachable only inside the task. On AWS a collector sidecar
scrapes it every minute and publishes the declared metrics to CloudWatch under
`Guardian/<name>`. A dashboard named `<name>` shows requests, latency, RPC
outcomes per network, network health, the database pool, rate limiting and the
load balancer.

Alarms, to the stack's Slack channel or email (`RUNBOOK.md` covers each):

- from the commons alerting module: no or unhealthy targets, 5xx rate and
  count, p99 latency, CPU, memory, error log lines, database CPU, storage and
  memory, and `metrics-missing` (more than half of one task's
  `coordinator_build_info` samples missing for 10 minutes: alarms below are
  blind for that task);
- `network-unavailable`: a configured network had no usable RPC URL for 10
  minutes;
- `rpc-identity-mismatch`: an RPC URL served another network;
- `rpc-failure-rate`: over 25% of RPC calls failed for 15 minutes;
- `db-pool-waiting`: requests waited for a database connection for 5 minutes;
- `sweep-failed`: three sweeps failed within three sweep intervals (at least
  3 hours, at most a day), including runs where a network's clock could not
  be read.

## Capacity

Each task holds up to `GUARDIAN_DB_POOL_MAX_SIZE` (default 16) pooled
connections, plus one per sweeper (one for sessions and one per served
family) and one for migrations at startup, and a rolling deployment briefly
runs twice the maximum task count. Size the database's `max_connections` for
that peak plus superuser headroom. Outside dev every rate limit must be at
least `GUARDIAN_MAX_REPLICAS` (the server divides them by it); the default
verify and register limits are 10 per minute, so above 10 tasks raise them.
The egress rules must allow the port of every chain RPC URL.

## Behind a CDN or a WAF

Behind a CDN, let only the CDN reach the load balancer; otherwise the CDN can
be bypassed. Rate limits key on the client address, which the server takes
from the rightmost `X-Forwarded-For` entry, the one the load balancer adds.
Behind a CDN that entry is the CDN's edge address, so every user shares a
handful of addresses and limits. Behind Cloudflare,
`GUARDIAN_CLIENT_IP_HEADER=cf-connecting-ip` takes the client from
`CF-Connecting-IP`; with any other CDN, raise the per-address limits or keep
the CDN out of the API path (CONFIGURATION.md, Rate limits).

## Host name and cookies

Session cookies are `SameSite=Strict`, so the API host name must be same-site
with every browser client origin (for example `coordinator.example.com` and
`app.example.com`) and with any web operator console origin in
`GUARDIAN_OPERATOR_ORIGINS`.
