# Coordinator runbook

What to do when an alarm fires, how to list a new Stellar account or
verifier release, and how to restore the database. For the stack
itself (first apply, secrets) see the private repository guardian-workflows,
`guardian-coordinator/README.md`; for image rollouts, `DEPLOY.md`. "Apply"
means a Terraform apply of the stack, by hand. Commands use `<name>` for the
stack name (`guardian-coordinator/infra/envs/<env>/terraform.tfvars` there)
and `tf` for `../guardian-commons/terraform/bin/tf guardian-coordinator/infra <env>`,
run from guardian-workflows' root.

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
earlier image deliberately, run the deploy (guardian-workflows,
`guardian-coordinator-deploy.yml`) with that version, or the
`aws ecs update-service` command a deploy's summary prints (DEPLOY.md,
Rolling out an image).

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
`task_size`, through an apply. Outside dev a `capacity.max` above a rate limit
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
   secret (`<name>/stellar` or `<name>/evm`), then apply (Secrets,
   Changing a configuration secret).

### `<name>-rpc-identity-mismatch`

An RPC URL answered for a different network (chain id, network passphrase or
genesis) than configured. The coordinator stopped using it, so this is not an
outage, but the URL is wrong or the provider is misbehaving. Treat a URL that
changes networks without a configuration change as hostile: remove it from the
configuration secret and apply.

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
| Database password | Generated by Terraform; in the `<name>/database-url-...` secret and in state | Bump `database_password_version` in the environment's tfvars and apply, with `gate_deployments_on_alarms = false` for that apply. Old tasks cannot open new connections until replaced, and a rollback cannot recover (it brings back the old password): if the deploy fails, deploy forward again. Details in guardian-commons `terraform/README.md`, Rotating the database password |
| Storage key document | `<name>/storage-encryption-key` | Two task replacements (`aws ecs update-service --force-new-deployment`; an apply does not restart the tasks), add then activate (DEPLOY.md, Rotating the storage key). Keep every key id ever active, offline |
| Network configurations (RPC URLs with API keys) | `<name>/stellar`, `<name>/evm` | Put the new document, apply (Secrets, Changing a configuration secret). Revoke the old API key at the provider after the apply's deployment completes |
| Operator allowlist | `<name>/operators` | Put the new document, apply. A removed operator keeps access until the apply's deployment replaces every task; for an urgent removal, apply at once and watch it complete |
| `STELLAR_TESTNET_SOURCE_SECRET` | GitHub repository secret | A funded Stellar testnet key for the live qualification and the testnet workflow: `stellar keys generate <name> --network testnet --fund`, then `stellar keys secret <name> \| gh secret set STELLAR_TESTNET_SOURCE_SECRET`. Refund it with `stellar keys fund <name> --network testnet` |
| `NPM_TOKEN` | `release` environment secret, for a package's first npm publish only | A granular token from an account that may publish under `@openzeppelin`, with read and write access to the whole scope (a token limited to packages cannot create one) and "bypass two-factor authentication" on (otherwise CI fails with `EOTP`). Write tokens expire (at most 90 days): set one shortly before the first publish. Delete the secret and revoke the token once every package has its trusted publisher (`publish-npm.yml` header) |

There is no metrics token in the stack (the endpoint is loopback-only) and no
AWS key anywhere: tasks use their roles, image rollouts use GitHub OIDC.

After a suspected leak of the Terraform state, rotate the database password:
the state holds it.

### Changing a configuration secret

Put the new value from a file, then apply. The task definition pins each
secret's version, so a new value reaches the tasks only through a reviewed
plan, which shows the new version id; an image rollout keeps the versions the
last apply pinned. Plan with the running image
(`guardian-coordinator/scripts/running-image.sh <env>` in guardian-workflows),
or the apply rolls the image back.

## Stellar account code hashes

Each Stellar network's `account_wasm_hashes` (CONFIGURATION.md) lists the
account code whose rules registration reads from contract storage, every rule
id up to 1000. Any other Wasm account still registers, read through its own
views, rule ids 0 to 31 only (`rule_set: "truncated"` when it has more rules).
A missing hash therefore limits registration and causes no outage; a wrong one
is the real risk, because the storage reader would misread code with another
layout.

### When a new OpenZeppelin smart account release ships

1. Get its hash: the SHA-256 of the released `.wasm`
   (`shasum -a 256 account.wasm`), or the `account_wasm_hash` that
   registration returns for an account already running it.
2. Check the storage layout. `crates/stellar/src/account_storage.rs` reads
   the layout of stellar-contracts
   `packages/accounts/src/smart_account/storage.rs`: the `NextId` and `Count`
   counters, the `ContextRuleData(id)` entries and the `SignerLookup`
   entries. Diff that file between the release already listed and the new
   one. If any of those keys or values changed, update the reader first and
   do not list the hash until that change ships.
3. Test it. Replace `crates/stellar/tests/contracts/account.wasm` with the
   new build, put its hash in `common::stellar::ACCOUNT_WASM`
   (`crates/server/tests/common/stellar.rs`) and run `scripts/test-e2e.sh`.
   `a_signer_whose_only_rule_has_a_high_id_registers` proves the storage read
   on that code. Note the stellar-contracts release in the commit message.
4. Add the hash to `account_wasm_hashes` of each network in the
   `<name>/stellar` secret and apply (Secrets,
   Changing a configuration secret). Keep the earlier hashes: accounts that have not upgraded still run
   the old code.
5. Confirm that `GET /status` lists the hash under
   `domains.stellar.networks[].account_wasm_hashes`.

### Removing a hash

Remove a hash only when that code must no longer be read from storage, for
example after a layout bug is found in it. Accounts on that code keep
working through their views, with only rule ids 0 to 31 read. Put the new
document and apply, as above.

## Stellar verifier code hashes

An external signer is a verifier contract and a key: on chain the account
asks that verifier whether a signature is valid. The coordinator checks the
same signatures itself at login, create and approve, so it must know what a
verifier's code does. It reads the verifier's instance, takes its Wasm hash,
and looks it up in `ed25519_verifier_wasm_hashes` or
`webauthn_verifier_wasm_hashes` (`classify` in `crates/stellar/src/ids.rs`).
A hash in neither list makes the signer unsupported. Delegated (`G...`)
signers use no verifier.

This list is riskier than the account list. A listed verifier that checks
differently from the coordinator makes it accept signatures the chain later
rejects, or refuse ones the chain would accept. A missing or removed hash
locks its signers out: they cannot log in, create or approve.

### When a new verifier release ships

1. Get its hash: the SHA-256 of the released `.wasm`
   (`shasum -a 256 ed25519-verifier.wasm`).
2. Check that it verifies exactly as the coordinator does. Diff the
   verifier's verification code between the release already listed and the
   new one. The coordinator's side is:
   - Ed25519 (`crates/stellar/src/auth.rs`, `crates/stellar/src/signature.rs`):
     a 32-byte public key, a 64-byte signature, strict verification over the
     signed payload.
   - WebAuthn (`crates/stellar/src/webauthn.rs`, `is_webauthn_key_data` in
     `crates/stellar/src/ids.rs`): key data of 65 to 256 bytes whose first 65
     are an uncompressed P-256 key (check how the verifier treats the rest); the signature data as an XDR map of `authenticator_data`,
     `client_data` and `signature`; the user-present and user-verified flags;
     a `webauthn.get` client data type whose challenge is the signed payload;
     and a low-S signature.

   Any change to the key format, the signed payload or these checks needs a
   coordinator change first; do not list the hash until it ships.
3. Test it. Replace `crates/stellar/tests/contracts/ed25519-verifier.wasm`
   or `webauthn-verifier.wasm` with the new build, put its hash in
   `ED25519_VERIFIER_WASM` or `WEBAUTHN_VERIFIER_WASM`
   (`crates/server/tests/common/mod.rs`) and run `scripts/test-e2e.sh`. The
   proposal tests collect signatures through the coordinator and then submit
   them, so the chain's verifier must accept what the coordinator accepted.
   Note the stellar-contracts release in the commit message.
4. Add the hash to the matching list of each network in the `<name>/stellar`
   secret and apply (Secrets, Changing a configuration secret). Never put
   one hash in both lists: startup refuses it. Keep the earlier hashes:
   accounts keep the verifier instances they were set up with.
5. Confirm that `GET /status` lists the hash under
   `domains.stellar.networks[].verifier_wasm_hashes`.

### Removing a hash

Remove a verifier hash only when its code must no longer be trusted, for
example after a flaw is found in it. Its signers can no longer log in,
create or approve until their accounts move to another verifier, so tell the
app teams first. Put the new document and apply, as above.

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
   terraform -chdir=guardian-coordinator/infra state rm module.postgres.aws_db_instance.this
   terraform -chdir=guardian-coordinator/infra import -var-file=envs/<env>/terraform.tfvars \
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
