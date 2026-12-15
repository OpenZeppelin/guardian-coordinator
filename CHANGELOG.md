# Changelog

Changes clients and operators see: routes, request and response fields,
status and error codes, cookies, `/status`, settings, and the TypeScript
clients. Internal changes are left out. The server is versioned by the
workspace version in `Cargo.toml` (a `vX.Y.Z` tag); each client package has
its own version.

Add an entry under `Unreleased` with the change that makes it, in the
section it affects, and start it with **Breaking** when a client or
deployment must change. An entry that needs a deployment to change before the
new image runs (a new required setting, secret or permission) also says
"Requires a configuration change" and what it is. A release moves the
`Unreleased` entries under its version (`docs/RELEASING.md`).

## Unreleased

The first release (server 0.1.0, both clients 0.1.0) is the
baseline. Its API is `docs/openapi/`, and the client READMEs describe how to
use it.

### Server

- EVM: registering an account again with another validator replaces the
  stored validator when the account answers `false` to `isModuleInstalled`
  for the stored one, read at the same block number (the latest when read,
  not a finalized block) as the usual checks of the new one (installed, and
  the acting signer is one of its signers). A revert or an empty answer
  keeps the stored validator. The stored validator is read before those
  checks; a registration whose stored validator changed in between answers
  `409 account_settings_conflict`, and a replacement applies only while the
  account's settings revision is the one read. This adds the migration
  `2026-12-15-000001_account_settings_revision` (a plaintext
  `accounts.settings_revision BIGINT NOT NULL DEFAULT 0`, incremented only
  by a replacement). Tasks still running the previous release during a
  rolling deploy never replace settings, so they leave it unchanged. While the stored validator is
  still installed the answer is `409 account_settings_conflict`, as before.
  On a paused account the replacement answers `GUARDIAN_ACCOUNT_PAUSED`;
  registering again with the stored validator still succeeds there, and
  another validator while the stored one is installed still answers 409.
  Two registrations replacing with the same validator both succeed. An
  account that moved to another validator no longer needs its database row
  edited. Proposals created under the previous validator are not deleted:
  the signers recorded on them still see, approve and cancel them (cancel:
  their proposer), signers of the new validator who are not recorded on
  them do not see them, they count against the account's proposal limits
  until they expire, are cancelled or their nonce is used, and they cannot
  execute while that validator is not installed.
- **Breaking** (EVM): an account's active proposals may use at most 8
  distinct nonce keys (the nonce's high 192 bits), and one proposer's
  active proposals at most 4, with or without
  `GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT`. A list request (one page, at
  most 500 proposals) therefore makes at most 8 `getNonce` reads however
  proposers choose their nonces, and a create's cleanup at most 8 per page
  of 500 stored proposals it reads (one page at the default cap). A client
  that draws a new nonce key for every proposal must reuse keys. The
  proposer's limit counts every key its active proposals use, including
  keys another signer opened first, so one signer cannot hold every key and
  keep the others from opening theirs (two signers together still can). A
  create in a key its proposer already holds is never refused by these
  limits; one that would add a fifth key to its proposer's proposals, or a
  ninth to the account's, answers `409 pending_proposals_limit`, after
  removing the account's executed and expired proposals as at the cap. This
  adds the migration `2026-12-14-000001_proposal_observation_key` (a
  nullable plaintext `proposals.observation_key`). Proposals created before
  it, or by tasks still running the previous release during a rolling
  deploy, have no key and are not counted (so they can add reads) until
  they expire (at most 608,400 seconds).
- `GUARDIAN_CLIENT_IP_HEADER=cf-connecting-ip` takes the client address for
  rate limits from Cloudflare's `CF-Connecting-IP`, for a server behind
  Cloudflare whose load balancer admits only Cloudflare's ranges. Unset, the
  rightmost `X-Forwarded-For` entry is used, as before.
- A full rate-limit table no longer answers `429` to every new key: it
  drops the windows that started first. A few addresses can no longer lock
  new logins out.
- Login verify counts against `GUARDIAN_RATE_VERIFY_PER_MIN` only once its
  nonce names an open challenge for that network and signer. Operator verify
  still counts every attempt.
- Every response of the family and operator routes carries
  `Cache-Control: no-store`, and so does every error response of the
  service, including rate-limit refusals, `504 request_timeout`, the `500`
  for a failed handler, and the `404` and `405` for unknown routes and
  methods.
- IPv4-mapped IPv6 client addresses are rate-limited as their IPv4 address,
  instead of all sharing one key.
- Login challenge issuance queues in the process instead of holding a
  database connection while it waits, so a flood of challenge requests
  cannot starve other requests of the pool.
- Stellar: a create no longer counts, against
  `GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT` or the proposer's share,
  proposals hidden after a network reset (created more than 720 ledgers
  above the latest ledger). Before, they could refuse every new create with
  `409 pending_proposals_limit` until the new network reached their old
  expiry. They are still kept and still hidden. While an RPC lags more than
  720 ledgers, recent proposals are hidden and not counted the same way, so
  an account can then hold more than the cap, and one proposer more than its
  share, until they expire, execute or are cancelled.
- A create deletes the account's expired proposals before it counts the
  per-account cap, so short-lived proposals no longer pile up outside the
  cap until the sweep.
- A create that names an existing proposal answers `401
  authentication_failed` when the session expired while the request waited
  for the account; before, it returned the proposal.
- Proposal lists read facts, payloads and signatures only for proposals the
  session is a member of, and pages and `next_cursor` count only those. A session
  that is a member of none gets an empty page and a null cursor on an
  account of up to 1000 stored rows. One list request reads at most 1000
  stored rows and continues with a cursor beyond that, so on a larger
  account a non-member gets empty pages with cursors and, by following
  them, learns the number of rows to within 1000. Clients read until `next_cursor` is null, as before.
- EVM: a create whose `user_op_hash` equals the sign-in digest of an EVM
  challenge not yet used (an expired one counts until the sweep deletes it)
  is refused with `invalid_evm_proposal` (`meta.reason`
  "user_op_hash_is_sign_in"), so an approval cannot double as a sign-in
  proof. This adds the migration `2026-12-12-000001_challenge_sign_in_digest`.
  During a rolling deploy, creates on tasks still running the previous
  release are not checked.
- A create whose proposal id is stored under another network identity (the
  network was configured with another passphrase or chain id when it was
  stored) answers the new `409 proposal_network_conflict`; before, it
  returned that proposal, which get, approve and cancel then reported as
  `proposal_not_found`.
- Proposal creates and approvals are also limited per client address,
  whatever the session: `GUARDIAN_RATE_PROPOSAL_WRITES_PER_ADDRESS_PER_MIN`,
  default 180. Under `GUARDIAN_ENV=prod` it must not be below
  `GUARDIAN_MAX_REPLICAS`, like the other limits.
- After a login challenge request is refused because the client address holds
  `GUARDIAN_MAX_OPEN_CHALLENGES_PER_CLIENT` open challenges, the server
  answers that address's challenge requests itself for up to 5 seconds,
  without asking the database, even with rate limiting off. Each such
  `429 rate_limit_exceeded` still reports the retry time the database gave
  (when the address's first open challenge expires), which can be longer. A client that logs in in the meantime gets a
  challenge again once the pause ends.
- One proposer may hold at most half of an account's active proposals
  (`GUARDIAN_MAX_ACTIVE_PROPOSALS_PER_ACCOUNT`, half of 100 by default, at
  least 1), so one signer can no longer fill an account and keep its other
  signers from proposing until those proposals expire. A create past the
  share answers `409 pending_proposals_limit`, as at the account cap, after
  removing the account's executed and expired proposals: page by page,
  trying the create again after each page that removed any and after the
  last one, until it fits or every stored proposal was read. Single-signer
  accounts get the half too; raise the cap if they need more. At a cap of 1
  the share is the whole cap, so the first proposer can fill the account.
- A create whose lifetime ends before the proposal is stored is refused
  instead of storing a proposal that has already expired. This can happen
  with a short lifetime while a create waits for another create of the
  account or, at a limit, removes executed proposals. On EVM the answer is
  `400 invalid_evm_proposal` with reason `ttl_seconds`; on Stellar it is
  `400 stellar_entry_expired`, as at admission, with the latest ledger the
  create observed.
- **Breaking** EVM: a validator that fails one of the signer reads
  (`getSignerCount`, `getSigners`, `threshold`) while executing it (a revert,
  for example), at registration (`POST /evm/accounts`) or proposal creation
  (`POST /evm/proposals`), now answers 400 `evm_validator_unsupported` (not
  retryable) instead of 502 `rpc_validation_failed` (retryable). The same
  request gets the same answer until the contract or the account changes;
  the likely cause is a module installed on the account that is not the
  multisig validator. A client that retried `rpc_validation_failed` or
  treated it as an outage sees a request error for this case instead.

### Stellar client

- `proposal_network_conflict` is a known error code.

### EVM client

- `proposal_network_conflict` is a known error code.
- The README states the server's limit of 8 distinct nonce keys among an
  account's active proposals, and of 4 among one proposer's active
  proposals (`pending_proposals_limit`).
- The README states the rule the server-side check only backs up: never sign
  a `userOpHash` that a proposer or the coordinator supplies without
  recomputing it from the user operation.
- `GUARDIAN_EVM_ERROR_CODES` includes `evm_validator_unsupported`, so
  `GuardianEvmHttpError.code` names it instead of `null`.
