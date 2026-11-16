# Deploying the coordinator

`infra/` is the coordinator's AWS stack: ECS Fargate behind an HTTPS load
balancer, Postgres on RDS, secrets in Secrets Manager, alarms to Slack or email,
an ECR repository and a GitHub deploy role. It is a thin root module over the
`guardian-commons` Terraform modules; their guide
(`guardian-commons/terraform/README.md`) covers state, `bin/tf` and what each
module enforces.

The module sources point at a `guardian-commons` checkout next to this
repository, like the Rust workspace. Switch them to tagged git sources when
`guardian-commons` is published. CI and the Deploy workflow check out
`guardian-commons` at the commit in `COMMONS_REF` (repository root; the Rust build and the image use it too), so a deploy runs only
module and `bin/tf` code this repository has reviewed; bump it in a pull
request.

## Once per AWS account

Create the state bucket with `guardian-commons/terraform/bin/bootstrap-state`
(an admin role). It prints the backend settings for each stack.

## A new environment

1. Copy `infra/envs/example/` to `infra/envs/<env>/`. Fill in
   `backend.tfbackend` with the bootstrap's settings (key
   `<name>/terraform.tfstate`) and `terraform.tfvars`. Replace `rds-ca.pem`
   with the regional bundle from https://truststore.pki.rds.amazonaws.com.
   Keep `start_service = false`.

2. First apply, with an admin role. It creates everything, alarms included,
   but no task runs, and the secrets an operator fills are created empty.
   `no-healthy-targets` is in alarm until the first task serves:

   ```bash
   ../guardian-commons/terraform/bin/tf infra <env> plan
   ../guardian-commons/terraform/bin/tf infra <env> apply
   ../guardian-commons/terraform/bin/tf infra <env> output secrets_to_fill
   ```

3. Put a value in each secret from `secrets_to_fill`. Values never pass
   through Terraform, so they are not in state. Write each one from a file, never
   on the command line:

   | Secret | Value |
   |---|---|
   | `<name>/stellar` | The `GUARDIAN_STELLAR_CONFIG` document; each network lists `account_wasm_hashes` (CONFIGURATION.md) |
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

4. Set up GitHub, once per repository and environment:
   - the OIDC subject template (`gh api` command in the commons Terraform guide);
   - two GitHub environments: `<env>-plan` without reviewers (its job plans
     and publishes the plan) and `<env>` with required reviewers (its job
     applies). Both hold the variables `AWS_DEPLOY_ROLE_ARN` (output
     `deploy_role_arn`) and `AWS_REGION`. Restrict both to the `main` branch,
     except prod's, which deploys from release tags: allow only `v*` tags there;
   - `github.policy_arns` in the tfvars must let the role plan and apply this
     stack, read secret versions, and push to ECR (`ecr:GetAuthorizationToken`
     plus the push actions; the repository policy already allows only this role
     to push).

5. Set `start_service = true` and deploy (below). The plan refuses to start the
   service while the storage key, or every network configuration, has no
   value.

6. After the first healthy deploy, set `gate_deployments_on_alarms = true`, so
   a deployment that raises the 5xx rate is rolled back. Before that the alarm
   has no traffic to judge. Required in practice for prod: every prod plan
   warns until it is on. Dev and staging may leave it off.

## Deploying an image

Run the `Deploy` workflow with the environment and the image digest that the
`Image` workflow published: from `main` for dev and staging, from a release
tag for prod (below). The workflow:

1. verifies the image's signed build provenance (`gh attestation verify`,
   signed by this repository's `Image` workflow) and refuses an image built
   from any commit other than the one the workflow runs at or an earlier one
   on it. An earlier one is a rollback: that image with the current
   infrastructure. Run from a tag, the tag must point at a commit on `main`;
2. copies the image by digest from GHCR to the stack's ECR repository (tag
   `sha256-<digest>`);
3. plans in the `plan` job and writes the plan to the run summary;
4. after a reviewer of `<env>` approves the `apply` job, plans again and
   refuses to continue if that plan differs from the published one, then
   applies. A deployment the circuit breaker rolls back fails the apply;
5. waits up to 15 minutes until the service runs `expected_task_count` tasks,
   all healthy behind the load balancer. This is needed on its own: the task
   count is raised by Application Auto Scaling after the ECS deployment the
   apply waits on, so on the first start (and whenever `capacity.min` grows)
   a crash-looping task would otherwise leave the workflow green.

## Releases

Every image the `Image` workflow publishes (pushes to `main` and `v*` tags)
carries a signed build-provenance attestation. A release is a `vX.Y.Z` tag on a
commit on `main`, matching the workspace version in `Cargo.toml` (which
`/status` reports); the workflow then creates the GitHub release with the image
digest and the pinned guardian-commons commit.

Prod deploys from release tags only: set the prod stack's
`github.workflow_refs = ["refs/tags/v*"]`, and protect `v*` tags with a GitHub
tag ruleset (who may create them, no updates or deletions). Dev and staging
keep `["refs/heads/main"]`.

Artifact attestations for a private repository need GitHub Enterprise Cloud;
without it the `Image` workflow's attest step fails, and so does every deploy.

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
family, the one qualification covers, until variants are qualified too
(`docs/AGREEMENTS.md`).

Each image carries the label `io.openzeppelin.guardian-coordinator.families`.
The Deploy workflow reads it from the attested image, refuses an image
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
decided yet; see `docs/AGREEMENTS.md`.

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
for deletion". Restore it and bring it back under Terraform:

```bash
aws secretsmanager restore-secret --secret-id <name>/operators
terraform -chdir=infra import 'aws_secretsmanager_secret.operator_managed["operators"]' <secret arn>
```

The storage key has `prevent_destroy`, also on a `throwaway` stack. To
destroy one, first `terraform -chdir=infra state rm
'aws_secretsmanager_secret.storage_key[0]'` and delete the secret by hand.

## Rotating the storage key

The server reads the key document once at startup, and an older task cannot
open rows written under a key id it does not have. Rotate in two deploys:

1. Add the new key to `keys`, keep `active` unchanged, and replace every task
   (`aws ecs update-service --force-new-deployment`, which Terraform does not
   track, so the next apply does not undo it).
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
plus one per sweeper (three) and one for migrations at startup, and a rolling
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

## What the stack sets

- `GUARDIAN_ENV=prod` for staging and prod (`dev` for dev): the server refuses
  to start with settings unsafe for production (README); staging and prod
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

`extra_environment` takes other `GUARDIAN_*` settings and `RUST_LOG`. It
cannot override the settings above, set a secret, set
`GUARDIAN_INSECURE_COOKIES` or the origins (use `cors_allowed_origins` and
`operators`), and outside dev it cannot turn the rate limits off or leave one
below `capacity.max`.

## Not covered yet

- DNS: point the API hostname at the `load_balancer_dns_name` output.
