# Deploying the coordinator

`infra/` is the coordinator's AWS stack: ECS Fargate behind an HTTPS load
balancer, Postgres on RDS, secrets in Secrets Manager, alarms to Slack or
email, and an ECR repository. It is a thin root module over the
`guardian-commons` Terraform modules; their guide
(`guardian-commons/terraform/README.md`) covers state, `bin/tf` and what each
module enforces. Its plan-time checks mirror the server's startup rules, which
is why the stack lives here, versioned with the code.

Where it runs is kept elsewhere. The environments (tfvars, backends, CA
bundles), the AWS deploy roles and the workflows that deploy a commit are in
the private repository `OpenZeppelin/guardian-workflows`, under
`coordinator/`; its README is the operator's guide. A deploy there checks out
this repository at the commit being deployed and `guardian-commons` at that
commit's `COMMONS_REF` (for `bin/tf`), and runs this `infra/` with the
environment's files; `terraform init` takes the commons modules from git at
the same commit. So a deploy runs only module and `bin/tf` code this
repository reviewed, and an image is always deployed with the `infra/` of its
own commit.

`infra/envs/example/` shows what an environment sets. Environments are never
committed here; the deploy refuses a commit that has one under
`infra/envs/<env>/`.

## Running the stack by hand

For a throwaway stack or a first look, without guardian-workflows: create the
state bucket with `guardian-commons/terraform/bin/bootstrap-state`, copy
`infra/envs/example/` to `infra/envs/<env>/` (do not commit it), and:

```bash
../guardian-commons/terraform/bin/tf infra <env> plan
../guardian-commons/terraform/bin/tf infra <env> apply
../guardian-commons/terraform/bin/tf infra <env> output secrets_to_fill
```

## A new environment

1. First apply with `start_service = false`. It creates everything, alarms
   included, but no task runs, and the secrets an operator fills are created
   empty. `no-healthy-targets` is in alarm until the first task serves.

2. Put a value in each secret from `secrets_to_fill`. Values never pass
   through Terraform, so they are not in state. Write each one from a file,
   never on the command line:

   | Secret | Value |
   |---|---|
   | `<name>/stellar` | The `GUARDIAN_STELLAR_CONFIG` document; each network should list `account_wasm_hashes` so OpenZeppelin accounts get every rule read (CONFIGURATION.md) |
   | `<name>/evm` | The `GUARDIAN_EVM_CONFIG` document |
   | `<name>/operators` | The operator allowlist, when `operators` is set |
   | `<name>/storage-encryption-key` | `{"active": "k1", "keys": {"k1": "<base64 of 32 random bytes>"}}` |

   ```bash
   aws secretsmanager put-secret-value --secret-id <name>/stellar \
     --secret-string file://stellar.json
   ```

   Generate the storage key with `openssl rand -base64 32` and keep a copy
   offline: losing it makes every encrypted row unreadable. The secret has
   `prevent_destroy`.

3. Set `start_service = true` and deploy. The plan refuses to start the
   service while the storage key, or every network configuration, has no
   value.

4. After the first healthy deploy, set `gate_deployments_on_alarms = true`, so
   a deployment that raises the 5xx rate is rolled back. Before that the alarm
   has no traffic to judge. Required in practice for prod: every prod plan
   warns until it is on. Dev and staging may leave it off.

## What a deploy needs from the stack

The deploy workflow passes `image` (this stack's ECR repository, pinned by
digest) and `image_families` (the image's families label), and uses the
outputs `ecr_repository_url`, `expected_task_count`, `cluster_name` and
`service_name`. `deploy_role_arns` names the roles that deploy the stack; they
may push to its ECR repository. The roles, their deploy policy and their
permissions boundary are created outside the stack (guardian-workflows
`coordinator/README.md`, One-time setup), so a deploy cannot change its own
permissions. Changing any of these names or meanings is a change to
guardian-workflows too.

A first apply has no state yet, so no ECR repository to mirror an image into:
the deploy then plans without an image, which the stack accepts while
`start_service = false`.

## Releases

Every image the `Image` workflow publishes (pushes to `main` and `v*` tags)
carries a signed build-provenance attestation, plus BuildKit's SBOM and full
provenance. Release images (a `v*` tag, or a variant built by hand from one)
wait for approval in the GitHub environment `release`, which the npm publish
shares; images from `main` are not gated, so testnet follows `main`. A release is a `vX.Y.Z` tag on a
commit on `main`, matching the workspace version in `Cargo.toml` (which
`/status` reports); the workflow then creates the GitHub release with the image
digest and the pinned guardian-commons commit. Before tagging, move the
`Unreleased` entries of `CHANGELOG.md` under the new version.

Prod will deploy release tags only: guardian-workflows adds that rule with the
first prod environment. Protect `v*` tags with a GitHub tag ruleset (who may
create them, no updates or deletions).

On every image published from `main`, the Image workflow asks guardian-workflows
to deploy it to `testnet` (secret `GUARDIAN_WORKFLOWS_DISPATCH_TOKEN`; without
it, testnet is deployed by hand).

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
tag and families is refused. The run's summary gives the digest to deploy. The
GitHub release names only the image with every family, and qualification
(`docs/QUALIFICATION.md`) runs against that image, not against variants.
A hand run that names every family is skipped: pushes publish that image.
Start one hand run per ref at a time: GitHub keeps one queued run per ref and
cancels an older queued one. Update tooling may read `v1.2.0-stellar` as a
semver prerelease; pin variants by digest.

A plan run by hand for prod must pass `-var 'image_families=["stellar","evm"]'`
after reading the image's label; without it the plan is refused.

Variants are for dev and staging. Prod deploys only the image with every
family, the one qualification covers, until variants are qualified too.

Each image carries the label `io.openzeppelin.guardian-coordinator.families`.
The deploy (guardian-workflows) reads it from the attested image, refuses an image
without it, and passes it to Terraform. Terraform refuses a plan whose
`families` include one the image lacks (the server would refuse that family's
configuration at startup anyway) and, in prod, any image but the one with
every family.

Upgrading from an image built before families were optional: a configuration
file that lists no network now stops startup. Remove the family from
`families` instead.

`scripts/test-image.sh` with `FAMILIES=stellar` builds and checks a variant
locally.

Whether a family gets its own release line (its own tags and cadence) is not
decided yet.

## Changing a configuration secret

Put the new value, then deploy. Each task reads the version that was current
when the plan ran, so a changed value reaches the tasks only through a
reviewed plan, which shows the new version id.

## Adding a family or the operator API to a running stack

The released image contains every family; `families` chooses which ones a
stack serves. A variant image must contain every family in `families`. To isolate families from each other, run one stack per family.

Add it to `families` or set `operators`, and deploy. The plan creates the
empty secret and warns that it is not served yet; the running service keeps
going without it. Put the value, then deploy again to start serving it.

Storage encryption is different: it is chosen at the first apply. A database
that already holds plaintext rows refuses to start with a key.

## Secret names

The operator-filled secrets have fixed names (`<name>/stellar`, ...), so the
plan can read their versions before anything is created. Deleting one keeps
its name for the 30-day recovery window, so removing and re-adding
`operators`, or re-creating a stack, within that window fails with "scheduled
for deletion". Restore it and bring it back under Terraform. Run
`bin/tf infra <env> plan` once first, so `infra/` is initialised against the
environment's backend after `bin/tf`'s account and state-key checks; the
import then needs the environment's variables (and the running image, if the
stack runs one):

```bash
aws secretsmanager restore-secret --secret-id <name>/operators
terraform -chdir=infra import -var-file=envs/<env>/terraform.tfvars \
  -var image=<running image> 'aws_secretsmanager_secret.operator_managed["operators"]' <secret arn>
```

The storage key has `prevent_destroy`, also on a `throwaway` stack. To
destroy one, initialise the same way, then `terraform -chdir=infra state rm
'aws_secretsmanager_secret.storage_key[0]'` and delete the secret by hand.

## Rotating the storage key

The server reads the key document once at startup, and an older task cannot
open rows written under a key id it does not have. Rotate in two deploys:

1. Add the new key to `keys`, keep `active` unchanged, and replace every task
   (`aws ecs update-service --force-new-deployment`, which Terraform does not
   track, so the next apply does not undo it). A Terraform deploy alone does
   not replace them: the task definition names the key secret, not a version
   of it, so nothing in it changes.
2. Once every task has the new document, set `active` to the new key id and
   replace the tasks again.

Never remove an old key while rows still use it.

## Metrics, logs and alarms

The server logs JSON (`GUARDIAN_LOG_FORMAT=json`) and serves Prometheus metrics
on `127.0.0.1:9464`, reachable only inside the task. A collector sidecar
scrapes it every minute and publishes the declared metrics (`observability.tf`)
to CloudWatch under `Guardian/<name>`. A dashboard named `<name>` shows
requests, latency, RPC outcomes per network, network health, the database pool,
rate limiting and the load balancer.

Alarms, to the stack's Slack channel or email:

- from `modules/alerting`: no or unhealthy targets, 5xx rate and count, p99
  latency, CPU, memory, error log lines, database CPU, storage and memory,
  and `metrics-missing` (more than half of one task's `coordinator_build_info`
  samples missing for 10 minutes: alarms below are blind for that task);
- `network-unavailable`: a configured network had no usable RPC URL for 10
  minutes;
- `rpc-identity-mismatch`: an RPC URL served another network;
- `rpc-failure-rate`: over 25% of RPC calls failed for 15 minutes;
- `db-pool-waiting`: requests waited for a database connection for 5 minutes;
- `sweep-failed`: three sweeps failed within three sweep intervals (at least
  3 hours, at most a day), including runs where a network's clock could not
  be read.

With no task running (the first apply), `metrics-missing` stays OK; the target
alarms report that state.

## Capacity

Each task holds up to `database_pool_size` (default 16) pooled connections,
plus one per sweeper (one for sessions and one per served family) and one for
migrations at startup, and a rolling
deployment briefly runs twice `capacity.max` tasks. The database module sets
`max_connections` from the instance class (about 180 on `db.t4g.small`, at or
below AWS's default), and the plan refuses a stack whose peak needs more than
that minus 13 (superuser and operator headroom): on `db.t4g.small` that is at
most 4 tasks of 16. Raise `database_instance_class` (or
`database_max_connections`), or lower `database_pool_size`.

The plan checks the configured value, not the one in effect: a new
`max_connections` takes effect at the database's next reboot, and an instance
class change waits for the maintenance window. So grow in two deploys: raise
the database, wait until `aws rds describe-db-instances` shows the new class
and the parameter group `in-sync` (or reboot it), then raise `capacity`. Outside dev every rate limit
must be at least `capacity.max` (the server divides them by it); the default
verify and register limits are 10 per minute, so above 10 tasks raise them in
`extra_environment`. `start_service = false` is for a first apply only: on a
running staging or prod stack its deployment fails and the old tasks keep
serving (to stop a running stack, see RUNBOOK.md, Restoring the database).
`egress_ports` must list the
port of every chain RPC URL (default 443 only).

The database starts at `database_allocated_storage_gb` (default 20) and
grows by itself up to `database_max_allocated_storage_gb` (default 200); the
free-storage alarm is sized from the first.

## Behind a CDN or a WAF

`web_acl_arn` attaches a WAFv2 web ACL to the load balancer. Behind a CDN,
let only the CDN reach the load balancer: `ingress_cidrs` with its ranges, or
`ingress_prefix_list_ids` with its managed prefix list (for CloudFront,
`com.amazonaws.global.cloudfront.origin-facing`); otherwise the CDN can be
bypassed. Rate limits key on the client address, which the server takes from
the rightmost `X-Forwarded-For` entry, the one the load balancer adds. Behind
a CDN that entry is the CDN's edge address, so every user shares a handful of
addresses and limits. Behind Cloudflare, `GUARDIAN_CLIENT_IP_HEADER=cf-connecting-ip`
takes the client from `CF-Connecting-IP`; with any other CDN, raise the
per-address limits or keep the CDN out of the API path (CONFIGURATION.md,
Rate limits).

## What the stack sets

- `GUARDIAN_ENV=prod` for staging and prod (`dev` for dev): the server refuses
  to start with settings unsafe for production (CONFIGURATION.md, Dev and prod); staging and prod
  therefore need `storage_encryption`.
- `GUARDIAN_HTTP_ADDR` (port 3100), `GUARDIAN_DEPLOYMENT_ID`, and
  `GUARDIAN_MAX_REPLICAS` from `capacity.max`. Rate limits are kept in each
  task's memory and divided by it, so the stack-wide limit is approximate: it
  is the configured one when `capacity.max` tasks run, lower with fewer, up to
  twice it during a rolling deployment, and never below one per task (a limit
  of 10 per minute with more than 10 tasks allows more than 10).
- `GUARDIAN_STELLAR_CONFIG`, `GUARDIAN_EVM_CONFIG` and
  `GUARDIAN_OPERATOR_ALLOWLIST_PATH` point at read-only files under
  `/etc/guardian/config`, written from the secrets by an init container.
- `GUARDIAN_DATABASE_URL` comes from the database module's secret with
  `sslmode=verify-full`.
- `GUARDIAN_STORAGE_ENCRYPTION_KEY_SECRET_ID`, with a task-role policy that
  reads only that secret.
- `GUARDIAN_DB_POOL_MAX_SIZE` from `database_pool_size`, and
  `GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT` from
  `max_active_proposals_per_account` when set.
- `GUARDIAN_LOG_FORMAT=json` in every stage, dev included, and
  `GUARDIAN_METRICS_ENABLED=true` on `GUARDIAN_METRICS_ADDR=127.0.0.1:9464`
  for the collector sidecar.

`extra_environment` takes other `GUARDIAN_*` settings and `RUST_LOG`. It
cannot set anything the stack sets, even where the configuration leaves it
unset (an EVM config on a Stellar-only stack, an allowlist without
`operators`), set a secret, set `GUARDIAN_INSECURE_COOKIES` or the origins
(use `cors_allowed_origins` and `operators`), and outside dev it cannot turn
the rate limits off or leave one below `capacity.max`. The plan also refuses
timeouts that would not fit the platform: the shutdown ready delay plus grace
must be below the task's 60-second stop timeout, the request timeout below the
load balancer's 60-second idle timeout, and the sweep interval within 60 to
86400 seconds.

## Not covered yet

- DNS: point the API hostname at the `load_balancer_dns_name` output. Because
  session cookies are `SameSite=Strict`, the API hostname must be same-site
  with every browser client origin (for example `coordinator.example.com` and
  `app.example.com`) and with any web operator console origin listed in
  `operators.origins`.
- The TLS certificate: `certificate_arn` is an ACM certificate for that
  hostname, issued and validated outside the stack.
- A CDN, and the WAF rules themselves: the stack attaches a web ACL
  (`web_acl_arn`) but does not define one.
