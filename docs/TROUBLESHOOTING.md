# Troubleshooting

For what to monitor and how to act on it see `OPERATING.md`; for every setting see
`CONFIGURATION.md`.

## The server does not start

Startup errors name the setting. The common ones:

| Message contains | Cause and fix |
|---|---|
| `GUARDIAN_ENV is prod, and the configuration is not safe for production` | Each following line is one refused setting (database TLS, cookies, rate limits, `GUARDIAN_MAX_REPLICAS`, networks, storage encryption, origins). Fix them all; the list is complete |
| `GUARDIAN_ENV must be prod or dev` | A typo such as `production`; use `prod` or `dev` |
| `GUARDIAN_LOG_FORMAT must be text or json`, `RUST_LOG is not valid` | Fix the value; logging is set up before anything else |
| `... must be set` | `GUARDIAN_DATABASE_URL` or `GUARDIAN_DEPLOYMENT_ID` missing |
| `deployment id ... is not valid` | Lowercase letters, digits, dots and dashes only, 1 to 64 characters |
| `cannot read GUARDIAN_STELLAR_CONFIG` / `_EVM_CONFIG` | The path does not exist or is unreadable (in ECS: the `files-init` container failed, see its log stream) |
| `... is set, but this build has no ... family` | The image was built without that family (a variant; see its `io.openzeppelin.guardian-coordinator.families` label). Deploy an image with it, or unset the variable (stop serving the family) |
| `... names no network; leave it unset to turn the ... family off` | The family's configuration file lists no network. Earlier versions accepted such a file and served nothing; now the variable must be unset instead |
| maximum proposal lifetime exceeds `maxEntryTTL` | A Stellar network's configured lifetime is longer than the network keeps entries; lower it |
| `sslmode` or `sslrootcert` refused, or a libpq variable named | The database URL uses a form the server refuses (CONFIGURATION.md, `GUARDIAN_DATABASE_URL`); unset the named `PG*` variable |
| `timed out ... waiting for the migration advisory lock` | Another process is migrating the same database for over 60 seconds; check for a stuck migration in `pg_stat_activity` |
| storage encryption: plaintext rows, missing key, or a key that did not initialise the database | Never remove or replace the key to get past this. Restore the key document that initialised the database (an offline copy), or, for a database that holds plaintext rows, keep encryption off |
| `GUARDIAN_METRICS_BEARER_TOKEN is required` | Metrics bind a non-loopback address; set a token of 16 or more characters, or bind `127.0.0.1` |
| `GUARDIAN_DB_POOL_MAX_SIZE must be between 1 and 256` and other ranges | The message gives the allowed range |

The process exits with status 1 after a startup error. A SIGTERM during startup
exits with status 0.

## Requests fail

Every error answer carries `code`, `message` and optional `meta`.

| `code` | Meaning |
|---|---|
| `authentication_failed` | No session, an expired or revoked one, or a login signature that did not verify. Log in again |
| `challenge_mismatch` (client side) | The client expected another deployment id or network than the server announced: wrong URL or `expectedDeploymentId` |
| `signer_not_authorized`, `authorization_failed` | The session's signer is not a signer of the account (as the chain says now), or the action is reserved (cancel is the proposer's) |
| `signer_not_authorized` at Stellar registration, for a signer that is on the account | The account's code is not in the network's `account_wasm_hashes`, so registration read only rule ids 0 to 31 through the account's views, and the signer's rules all have higher ids. List the account code (STELLAR_CODE_HASHES.md, Account code hashes) |
| `stellar_account_code_unsupported` | `meta.reason`: `not_deployed` (no contract at the address), `not_wasm` (for example a Stellar Asset Contract), or `too_many_rules` (listed account code whose rule ids pass 1000, where the signer was on none of the rules read) |
| `evm_validator_not_installed`, `evm_validator_unsupported` (400) | The validator address is not installed on the account as a validator module, or it is installed but failed one of the signer reads (`getSignerCount`, `getSigners`, `threshold`) while executing it, most often because it is a module that is not the multisig validator. At registration, check the address the app sends as `multisig_validator_address`. At proposal creation the validator is the one the account was registered with, so its code or the account's modules probably changed since then; if the account moved to another validator, register the account again with that one. Retrying the same request gets the same answer until the contract or the account changes |
| `account_not_found` | Register the account first |
| `proposal_not_found` | Wrong id, cancelled, expired and swept, or executed. Also when none of the session's signers is a member of the proposal: to a non-member a proposal is indistinguishable from one that does not exist, so ids cannot be probed. Log in a signer of the proposal's rule |
| `proposal_payload_conflict` (409) | A create named an existing proposal (the same digest or user operation hash) with a different payload. Read the existing proposal, or create with the payload it has |
| `invalid_evm_proposal` with `meta.reason` `user_op_hash_is_sign_in` | The create's `user_op_hash` is the sign-in digest of a challenge not yet used (expired ones count until the sweep deletes them), so an approval of it would also be a login proof. A real user operation hash never matches; the client signed or sent a hash it did not compute from the user operation |
| `invalid_evm_proposal` with `meta.reason` `ttl_seconds` | `ttl_seconds` is 0 or above the maximum, or the lifetime ended before the proposal was stored: a create waits for other creates of the account, and one at a limit first removes executed proposals, which reads the chain and can take seconds. Ask for a longer lifetime |
| `stellar_entry_expired` | The authorization entry's `signature_expiration_ledger` is not after the latest ledger (`meta.latest_ledger`): at admission, or for a create at a limit, at a ledger read while it removed executed proposals. Sign an entry that expires later |
| `proposal_network_conflict` (409) | A create named a proposal id stored under another network identity: the network (same name) was configured with another passphrase or chain id when that proposal was created. That row is kept and cannot be read, approved or cancelled under the current configuration; the sweep keeps it too. An operator who no longer needs it deletes it from `proposals` |
| `account_settings_conflict` (409) | The account is registered with other settings (EVM: another validator address). Registration validates settings and does not overwrite them while they still hold: on EVM, the account still has the registered validator installed. An EVM account that moved to another validator is registered with it once the previous one is uninstalled; registering again with the new validator then replaces the stored one (not while the account is paused). Only an explicit `false` from the account for the stored validator counts; a revert or an empty answer keeps it. The stored validator is read before the chain checks, so a registration during which another one changed it also answers 409; registering again reads the new state. Proposals created under the previous validator are not deleted: the signers recorded on them still see, approve and cancel them, they count against the account's limits, and they cannot execute while that validator is not installed |
| `pending_proposals_limit` | The account holds `GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT` (default 100) active proposals, or the creating signer holds half of that (its share), or (EVM) the create's nonce is in a key none of the creating signer's active proposals uses and those already use 4 distinct nonce keys, or in a key no active proposal of the account uses and the account already uses 8; each is judged after the create already removed executed and expired ones (at a cap above 500, not within 30 seconds of a cleanup of several pages that ended refused). On Stellar, proposals hidden after a network reset (created more than 720 ledgers above the latest ledger) are not counted. The answer does not say which; listing the account shows each proposal's `proposer` and `nonce` (the key is the nonce's high 192 bits, `nonce >> 64`). On Stellar a list shows only proposals of rules the session's signers belong to, so it cannot always tell a full account from a full share. Wait for proposals to expire, cancel some (only their proposer can), use a nonce key the creating signer's active proposals already use, or raise the cap (the key limits are fixed). On EVM, after an account was registered again with a validator that has other signers, proposals created under the previous validator still count against these limits until they expire, are cancelled or their nonce is used, but a list shows them only to the signers recorded on them, so the proposals that fill the limits may not be listed |
| `GUARDIAN_ACCOUNT_PAUSED` | An operator paused the account; `meta` carries the reason |
| `rpc_unavailable`, `rpc_validation_failed` | No usable RPC URL for the network, or the chain's answer did not validate. `GET /status` shows each network's health |
| `rate_limit_exceeded` | A limit was hit; the answer says when to retry. Behind a CDN, check that the client address is forwarded (CONFIGURATION.md, Rate limits) |
| `request_timeout` | The request ran longer than `GUARDIAN_REQUEST_TIMEOUT_SECS`; its outcome is unknown, so read before retrying a write |
| `storage_error` | The database failed or the pool had no free connection in time; see the `db-pool-waiting` alarm |
| `session_changed`, `session_signer_limit` | The session was rotated by a concurrent login (log out, then log in again), or holds the most signers it may (`GUARDIAN_MAX_SIGNERS_PER_SESSION`, default 16) |
| `request_too_large` | Body above `GUARDIAN_MAX_REQUEST_BYTES` |
| `operator_forbidden` (403, operator API) | The operator lacks the permission the call needs (`dashboard:read`, `accounts:pause`), or the request's `Origin` is not in `GUARDIAN_OPERATOR_ORIGINS` |
| A browser app never stays logged in | Session cookies are `SameSite=Strict`: the app must be on the same site (registrable domain) as the coordinator, and its origin listed in `GUARDIAN_CORS_ALLOWED_ORIGINS` |
| `internal_error` | A bug; the server log has the panic. Please report it |

## Metrics

- Nothing at `/metrics`: `GUARDIAN_METRICS_ENABLED=true` is needed, and the
  listener is separate from the API (`GUARDIAN_METRICS_ADDR`).
- A gauge vanished: gauges not updated for 60 seconds leave the scrape; the
  refresh loop updates them every 15 seconds, so a vanished
  `coordinator_build_info` means the loop stopped.
