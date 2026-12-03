# infra

The coordinator's AWS stack, as one Terraform root module. It is versioned
with the code because its plan-time checks mirror the server's startup rules,
so an image is always deployed with the `infra/` of its own commit.

How to deploy, fill secrets, roll back and add an environment:
[`docs/DEPLOY.md`](../docs/DEPLOY.md). Day-to-day operation:
[`docs/RUNBOOK.md`](../docs/RUNBOOK.md).

## What it creates

ECS Fargate tasks behind an HTTPS load balancer, Postgres on RDS, secrets in
Secrets Manager, a KMS key, an ECR repository, CloudWatch alarms and a
dashboard, with alarms sent to Slack or email.

Most of it comes from the `guardian-commons` Terraform modules (`kms`,
`network`, `postgres`, `ecr`, `service`, `alerting`). This module wires them
together and adds what is specific to the coordinator.

## Files

| File | Contents |
|---|---|
| `main.tf` | The commons modules, the task's environment, and the plan-time checks (families the image was built with, prod rules) |
| `secrets.tf` | Secrets an operator fills (`<name>/stellar`, `<name>/evm`, `<name>/operators`) and the storage encryption key |
| `observability.tf` | Coordinator metrics published by the metrics sidecar, the alarms built on them (network unavailable, RPC failures and identity mismatch, database pool, sweeps) and the dashboard |
| `variables.tf` | Every input, with its validation |
| `outputs.tf` | Load balancer, ECR repository, `secrets_to_fill`, `pending_secrets`, cluster and service names |
| `versions.tf` | Terraform and provider versions |
| `.terraform.lock.hcl` | Pinned provider builds; committed so every run uses the same ones |
| `envs/example/` | A template environment: `terraform.tfvars`, `backend.tfbackend` and the RDS CA bundle |
| `tests/` | `terraform test` cases with a mocked AWS provider; no account needed |

## Environments

Real environments are not kept here. Their tfvars, backends and CA bundles,
the AWS deploy roles and the workflows that deploy a commit are in the
private repository `OpenZeppelin/guardian-workflows`, under `coordinator/`.
A deploy refuses a commit that has an environment under `infra/envs/<env>/`.

For a throwaway stack by hand, copy `envs/example/` to `envs/<env>/` (do not
commit it), replace every value and follow "Running the stack by hand" in
`docs/DEPLOY.md`.

## Layout it expects

Module sources are `git::` sources of guardian-commons at the commit in
`COMMONS_REF` (`scripts/check-commons-pins.sh` keeps them in step), so
`terraform init` downloads them. Run Terraform through commons'
`terraform/bin/tf` from a guardian-commons checkout next to this repository,
which checks the backend key and the environment files.

## Checks

The same ones CI runs, offline:

```bash
terraform fmt -check -recursive infra
terraform -chdir=infra init -backend=false -input=false -lockfile=readonly
terraform -chdir=infra validate
terraform -chdir=infra test
```

Changing families or the server's startup rules usually means a change here
too; see [`docs/ADDING_A_NETWORK.md`](../docs/ADDING_A_NETWORK.md).
