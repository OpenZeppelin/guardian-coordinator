# Coordinator runbook

What to do when an alarm fires, and how to restore the database. For the stack
itself (first apply, secrets, deploys) see `DEPLOY.md`. Commands use `<name>`
for the stack name (`infra/envs/<env>/terraform.tfvars`) and `tf` for
`../guardian-commons/terraform/bin/tf infra <env>`.

Logs are in the log group `/ecs/<name>`: streams `server/...` (JSON lines),
`files-init/...` and `metrics/...`. Useful Logs Insights query:

```
fields @timestamp, level, message, @logStream
| filter level in ["ERROR", "WARN"] or @message like /panicked/
| sort @timestamp desc
| limit 200
```

## Alarms

### `<name>-no-healthy-targets`, `<name>-unhealthy-targets`

No task (or not every task) passes `/ready`, which checks the database pool.

1. ECS service events: `aws ecs describe-services --cluster <name> --services <name> --query 'services[0].events[:10]'`.
2. Stopped tasks and why: `aws ecs list-tasks --cluster <name> --desired-status STOPPED`, then `describe-tasks` (`stoppedReason`, container `exitCode`, `reason`).
3. The last lines of a stopped task's `server` stream. Startup failures name
   the setting: a `GUARDIAN_ENV=prod` refusal lists every unsafe setting; a
   storage-encryption refusal means the key document or the database's marker
   disagree (never "fix" this by removing the key).
4. A `files-init` failure means a secret could not be read (deleted, or no
   value at the pinned version).
5. Database reachable? `<name>-db-cpu` and `-db-freeable-memory`, and the RDS
   events.

A bad deployment rolls back by itself (circuit breaker). To go back to an
earlier image deliberately, run the deploy in guardian-workflows with that
image's digest; it deploys the image with the `infra/` of its own commit
(DEPLOY.md).

### `<name>-target-5xx-rate`, `<name>-load-balancer-5xx`, `<name>-error-lines`

1. Logs Insights above; group by `message`.
2. `storage_error` or `request_timeout` codes: the database is slow or the pool
   is exhausted (see `db-pool-waiting`). `internal_error`: a panic, its line
   is in the log.
3. Load balancer 5xx without target 5xx: no target was available (see the
   target alarms) or the idle timeout cut a request.

### `<name>-p99-latency`, `<name>-cpu`, `<name>-memory`

Load or a slow dependency. Dashboard `<name>`: latency split into HTTP and
RPC. RPC latency up means a provider; HTTP up with RPC flat means the
database or CPU. Raise `capacity` (and `GUARDIAN_MAX_REPLICAS` follows) or
`task_size`, through a deploy. Outside dev a `capacity.max` above a rate limit
is refused (the default verify and register limits are 10 per minute), so raise
those limits with it.

### `<name>-metrics-missing`

A task's collector stopped publishing (more than half of one task's heartbeat
samples missing for 10 minutes, however many tasks run), so alarms on
coordinator metrics are blind for it. Check the `metrics/...` log streams. Replacing the tasks
restarts the collector: `aws ecs update-service --cluster <name> --service
<name> --force-new-deployment`. If the server's refresh loop stopped (the
heartbeat and health gauges leave the scrape after 60 seconds), the server
log shows a panic; replace the task the same way and file a bug.

### `<name>-network-unavailable`

A configured network has had no usable RPC URL for 10 minutes; its accounts
cannot register, propose or approve. The dashboard's "Networks not healthy"
widget names it.

1. `GET /status`: per network `status`, `rpc_urls_usable` and the observation
   age.
2. Logs for `rpc` warnings from that network; "RPC URL failed repeatedly"
   names a URL (by its index in the configuration) that is being skipped.
3. Provider outage: add or swap an RPC URL in the network's configuration
   secret (`<name>/stellar` or `<name>/evm`), then deploy (DEPLOY.md, Changing
   a configuration secret).

### `<name>-rpc-identity-mismatch`

An RPC URL answered for a different network (chain id, network passphrase or
genesis) than configured. The coordinator stopped using it, so this is not an
outage, but the URL is wrong or the provider is misbehaving. Treat a URL that
changes networks without a configuration change as hostile: remove it from the
configuration secret and deploy.

### `<name>-rpc-failure-rate`

Over 25% of RPC calls failed for 15 minutes. Dashboard: RPC calls by network
and outcome. `transport`, `timeout` and `http_status` point at the provider
or egress (`egress_ports`); `rpc_error` and `invalid_body` (also a result of
the wrong shape) at a provider returning errors or a node out of sync. Add or
swap URLs as above. `refused` (an EVM call that reverted, ran out of gas or
returned over 1 MiB, or a Stellar ledger-entry or simulation answer over 8 MiB)
is a contract's answer or cannot be blamed on the URL, and is not part of the
alarm.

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

### `<name>-db-pool-waiting`

Requests waited for a database connection for 5 minutes. Each task has 16
connections. Check `db-cpu` and slow queries in the `postgresql` log group
(`/aws/rds/instance/<name>-postgres/postgresql`, statements over
`log_min_duration_ms`). Scale tasks only if the database has headroom
(`max_connections`, DEPLOY.md, Capacity).

### `<name>-sweep-failed`

Three or more sweeps (across all tasks) failed within the alarm's window of
3 to 24 hours (three sweep intervals). Expired proposals, challenges or
sessions are not being deleted. Logs:
`proposal sweep failed` (with the reason, including "the expiry cutoff could
not be read": that network's RPC is down) or `session sweep failed` (a
database error). Nothing is lost while it lasts; the tables grow.

### `<name>-db-cpu`, `<name>-db-free-storage`, `<name>-db-freeable-memory`

Free storage below 15% of the allocated size: RDS storage autoscaling grows
the volume only below 10% free, up to `database_max_allocated_storage_gb`
(default 200), so the alarm is an early warning. Check what grows (`proposals`, `operator_actions`, sweeps
failing) before it reaches the ceiling. `operator_actions` is append-only and
never swept; archive and prune rows older than your retention window if it
grows. CPU and memory: Performance Insights
for the top statements, then `database_instance_class`.

## Secrets

What each secret is, where it lives, and how to rotate it. Nothing below
passes a value on a command line; write each value to a file first and pass
`file://`.

| Secret | Where | Rotate |
|---|---|---|
| Database password | Generated by Terraform; in the `<name>/database-url-...` secret and in state | Bump `database_password_version` in the environment's tfvars and deploy, with `gate_deployments_on_alarms = false` for that deploy. Old tasks cannot open new connections until replaced, and a rollback cannot recover (it brings back the old password): if the deploy fails, deploy forward again. Details in guardian-commons `terraform/README.md`, Rotating the database password |
| Storage key document | `<name>/storage-encryption-key` | Two task replacements (`aws ecs update-service --force-new-deployment`; a Terraform deploy does not restart the tasks), add then activate (DEPLOY.md, Rotating the storage key). Keep every key id ever active, offline |
| Network configurations (RPC URLs with API keys) | `<name>/stellar`, `<name>/evm` | Put the new document, deploy (DEPLOY.md, Changing a configuration secret). Revoke the old API key at the provider after the deploy completes |
| Operator allowlist | `<name>/operators` | Put the new document, deploy. A removed operator keeps access until the deploy replaces every task; for an urgent removal, deploy at once and watch it complete |
| `GUARDIAN_COMMONS_TOKEN` | GitHub repository secret (and a Dependabot secret) | A fine-grained token with read access to guardian-commons only; replace it before it expires |

There is no metrics token in the stack (the endpoint is loopback-only) and no
AWS key anywhere: tasks use their roles, deploys use GitHub OIDC.

After a suspected leak of the Terraform state, rotate the database password:
the state holds it.

## Backups

All coordinator state is in `<name>-postgres`; tasks are stateless. The stack
keeps 14 days of automated backups (point-in-time restore to any second within
them), a final snapshot on destroy, and deletion protection. Check now, not
during an incident:

```bash
aws rds describe-db-instances --db-instance-identifier <name>-postgres \
  --query 'DBInstances[0].{Retention:BackupRetentionPeriod,DeletionProtection:DeletionProtection,MultiAZ:MultiAZ,LatestRestorableTime:LatestRestorableTime}'
```

Not in the database backups, and needed for a restore to be readable:

- **The storage key document** (`<name>/storage-encryption-key`): encrypted
  rows are ciphertext without it. Keep an offline copy of every key id ever
  active.
- The configuration secrets (`<name>/stellar`, `<name>/evm`,
  `<name>/operators`): keep their source documents where you author them.

## Restoring the database

RDS restores create a new instance. Restore to a temporary identifier, swap
the names so the restored instance answers at the original endpoint (the
`DATABASE_URL` secret names it), then point Terraform at it.

1. **Stop writes.** Record the image the service runs (`aws ecs describe-task-definition --task-definition <name> --query 'taskDefinition.containerDefinitions[?name==`server`].image'`), then scale to zero outside Terraform; the apply in step 5 sets both back. Do not use `start_service = false` here: it is for a first apply, and on a running staging or prod stack its deployment fails and the old tasks keep serving.

   ```bash
   aws application-autoscaling register-scalable-target --service-namespace ecs \
     --resource-id service/<name>/<name> --scalable-dimension ecs:service:DesiredCount \
     --min-capacity 0 --max-capacity 0
   aws ecs update-service --cluster <name> --service <name> --desired-count 0
   aws ecs wait services-stable --cluster <name> --services <name>
   ```

2. **Restore** to a time before the damage, into the same subnet group,
   security group and parameter group as the current instance (read them with
   `describe-db-instances`):

   ```bash
   aws rds restore-db-instance-to-point-in-time \
     --source-db-instance-identifier <name>-postgres \
     --target-db-instance-identifier <name>-postgres-restore \
     --restore-time <UTC time, e.g. 2026-11-14T09:30:00Z> \
     --db-subnet-group-name <name>-postgres \
     --vpc-security-group-ids <database security group id> \
     --db-parameter-group-name <parameter group name> \
     --no-publicly-accessible --multi-az --deletion-protection --copy-tags-to-snapshot
   aws rds wait db-instance-available --db-instance-identifier <name>-postgres-restore
   ```

   It is encrypted with the same KMS key and has the same master password.

3. **Swap names.** Renames are asynchronous: wait until the old name is gone
   before reusing it.

   ```bash
   aws rds modify-db-instance --db-instance-identifier <name>-postgres \
     --new-db-instance-identifier <name>-postgres-damaged --apply-immediately
   until ! aws rds describe-db-instances --db-instance-identifier <name>-postgres >/dev/null 2>&1; do sleep 15; done
   aws rds wait db-instance-available --db-instance-identifier <name>-postgres-damaged
   aws rds modify-db-instance --db-instance-identifier <name>-postgres-restore \
     --new-db-instance-identifier <name>-postgres --apply-immediately
   until aws rds describe-db-instances --db-instance-identifier <name>-postgres >/dev/null 2>&1; do sleep 15; done
   aws rds wait db-instance-available --db-instance-identifier <name>-postgres
   ```

4. **Point Terraform at the restored instance.** The provider tracks the
   instance by its resource id, which survives renames, so state still names
   the damaged one. Run `tf plan -var image=<recorded image>` once first, so
   `infra/` is initialised against this environment's backend after `bin/tf`'s
   account and state-key checks, then:

   ```bash
   terraform -chdir=infra state rm module.postgres.aws_db_instance.this
   terraform -chdir=infra import -var-file=envs/<env>/terraform.tfvars \
     -var image=<recorded image> module.postgres.aws_db_instance.this <name>-postgres
   ```

5. **Restart.** `tf plan -var image=<recorded image>` should show only in-place
   settings on the database and the scaling range going back (if it plans to
   replace the database, stop and check step 4); `tf apply`. On start the
   server checks the storage-encryption marker against the key document.

6. **Afterwards**, once satisfied: the restored instance's point-in-time
   window starts at the restore, so the 14 days before it exist only as the
   damaged instance's automated backups. Keep them when you delete it:

   ```bash
   aws rds modify-db-instance --db-instance-identifier <name>-postgres-damaged \
     --no-deletion-protection --apply-immediately
   aws rds delete-db-instance --db-instance-identifier <name>-postgres-damaged \
     --final-db-snapshot-identifier <name>-postgres-damaged-final --no-delete-automated-backups
   ```

Practise this on a dev stack before you need it.
