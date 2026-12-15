# @openzeppelin/guardian-coordinator-evm-client

TypeScript client for the Guardian Coordinator's EVM family. It signs a wallet
in, registers ERC-4337 smart accounts that use an ERC-7579 multisig validator,
and creates, lists, approves, cancels and fetches proposals. Every response is
validated before it reaches the app.

- ESM with type declarations, for browsers and Node 20 or later.
- No runtime dependencies. The API uses strings, numbers, bigints and plain
  objects.
- The package does not build user operations, compute the user operation hash,
  assemble the validator's signature or submit anything to a chain. The app
  does those, and the package sends what the app built.

This is a new contract, not a drop-in for `@openzeppelin/guardian-evm-client`.
The main differences from Guardian's EVM API:

- The login message is EIP-712 typed data under the domain
  `Guardian Coordinator EVM Session` with the chain id, and it signs the
  deployment id. A session can hold several signers.
- Every request that changes something names its acting signer
  (`signerId`).
- `getExecutableProposal` returns every signature collected so far, whatever
  their number; the app compares them with the snapshot's threshold.
- Execution is detected at the finalized block, so an executed proposal stays
  visible until that block is final.
- Addresses and hashes are lowercase `0x` hex.
- `GET /status` reports the EVM family under `domains.evm`.

## Create a client

```ts
import { GuardianEvmClient } from '@openzeppelin/guardian-coordinator-evm-client';

const client = new GuardianEvmClient({
  guardianUrl: 'https://coordinator.example.org',
  expectedDeploymentId: 'coordinator.example.org',
  timeoutMs: 10_000,
});
```

`expectedDeploymentId` is required. Pass `null` to turn the deployment check off
explicitly. Requests time out after `timeoutMs` (default 10,000) and are never
retried.

Every method takes an optional last argument `{ signal, timeoutMs }`. `signal`
is an `AbortSignal`: when it fires, the call fails with `aborted`, for example
when a component unmounts or the user switches account. `timeoutMs` overrides
the client's timeout for that call.

```ts
const controller = new AbortController();
const proposals = await client.listProposals(accountId, { signal: controller.signal });
```

In a browser the session cookie lives in the browser's cookie store. In Node the
client keeps its own cookie jar, one per client instance.

`client.status()` reads `/status`: the server's version and uptime and, when the
coordinator serves EVM, the configured chains and their health.

In a browser the session cookie is `SameSite=Strict`: it is sent only when the
app and the coordinator are on the same site (registrable domain, for example
both under `openzeppelin.com`). An app on another site can call the API but
cannot keep a session.

### Which deployment id to pass

The deployment id names one coordinator deployment. The operator sets it
(`GUARDIAN_DEPLOYMENT_ID`), by convention to the deployment's public host name,
and publishes it with the URL: for example `https://coordinator.example.org`
with the deployment id `coordinator.example.org`. Staging and production must have
different ids.

The id is part of every login message the user signs. Before the signer is
called, the client checks that the challenge names `expectedDeploymentId` and
throws `challenge_mismatch` if it does not, so a signature made for one
deployment never opens a session on another, and a server that relays another
deployment's challenge is caught before the user is asked to sign.

Put the id in the app's own configuration, next to the URL, one per
environment. Do not read it from the server: `status()` reports it, but a
server that relays challenges would report the id that matches them, so the
check would pass. With the host-name convention the app can derive it from its
own configured URL:

```ts
const url = 'https://coordinator.example.org';
const expectedDeploymentId = new URL(url).hostname;
```

`null` turns the check off; use it only in local development.

## Sign in

`login` asks the coordinator for a challenge, checks it, passes the EIP-712
typed data to the signer, and verifies the signature. Before the signer is
called, the package checks that the challenge names the requested chain and
wallet, the expected deployment, the coordinator's session domain
(`EVM_SESSION_DOMAIN_NAME`, `EVM_SESSION_DOMAIN_VERSION` and the chain id) and the exact session types,
and that the typed message repeats the challenge. If a check fails it throws
`challenge_mismatch` and never calls the signer. A verify answer that names
another chain, wallet or signer kind than `ecdsa` throws `invalid_response`.

A signer is any object with an `address` and a `signTypedData` function. For a
browser wallet, `eip1193Signer(provider, address)` builds one that calls the
wallet's typed-data signing method:

```ts
import { eip1193Signer, type EvmSigner } from '@openzeppelin/guardian-coordinator-evm-client';

const signer: EvmSigner = eip1193Signer(window.ethereum, walletAddress);
const session = await client.login(signer, 11155111);
```

With viem, or any library that signs EIP-712 typed data:

```ts
import type { EvmSigner } from '@openzeppelin/guardian-coordinator-evm-client';

const signer: EvmSigner = {
  address: account.address.toLowerCase() as EvmSigner['address'],
  signTypedData: (typedData) => account.signTypedData(typedData),
};
```

The session is per chain. Logging in a second wallet on the same chain adds it
to the same session. `logout({ chainId, signerId })` removes one wallet;
`logout({ chainId })` ends the session for all of them.

### When login throws `session_changed`

The coordinator answers verify with `session_changed` when the session changed
while the login was in flight. The package does not retry or sign again. To
recover, log out and log in again:

```ts
import { GuardianEvmHttpError } from '@openzeppelin/guardian-coordinator-evm-client';

try {
  await client.login(signer, chainId);
} catch (error) {
  if (error instanceof GuardianEvmHttpError && error.code === 'session_changed') {
    await client.logout({ chainId });
    await client.login(signer, chainId);
  } else {
    throw error;
  }
}
```

After this the session holds only that wallet, so log in any other wallet
again.

### Several tabs

Tabs of one origin share one session cookie per chain. The package runs each
verify and each logout one at a time per chain, across tabs, with the Web Locks
API (lock name `guardian-coordinator:evm:<chain id>`). The lock covers only
those two requests, never the challenge or the wallet prompt. Where the Web
Locks API is missing, the package orders these requests within the page only.

## Register an account

```ts
import { evmAccountId } from '@openzeppelin/guardian-coordinator-evm-client';

const accountId = evmAccountId(11155111, accountAddress); // or client.accountId(...)
const registration = await client.register({
  chainId: 11155111,
  accountAddress,
  multisigValidatorAddress,
  signerId: signer.address,
});
```

The coordinator checks on chain that the validator module is installed on the
account and reads its signers and threshold; `registration.signers` and
`registration.threshold` are what it read. The acting wallet must be one of
those signers. A validator that is not installed on the account fails with
`evm_validator_not_installed`; one that is installed but fails a signer read
while executing it (most often a module that is not the multisig validator)
fails with `evm_validator_unsupported`, at registration and at proposal
creation, until the contract or the account changes. Registering again with
another validator fails with `account_settings_conflict` while the account
still has the registered validator installed. Once the account has
uninstalled it, registering again with the account's new validator replaces
the registered one (the usual response; an operator's pause refuses it with
`GUARDIAN_ACCOUNT_PAUSED`), and a create that answers
`evm_validator_not_installed` is the cue to do so. Only an explicit `false`
from the account for the registered validator counts as uninstalled; a
revert or an empty answer keeps it. Two registrations replacing it with the
same validator both succeed. The registered validator is read before the
on-chain checks, so a registration during which another one changed it
answers `account_settings_conflict`; registering again reads the new state.

Replacing the registration does not delete or invalidate proposals created
under the previous validator. Each stays visible to the signers recorded on
it, who can still approve it, and its proposer can still cancel it; signers
of the new validator who are not recorded on it do not see it. Such
proposals count against the account's proposal limits (the cap, the
proposer's share and the nonce-key limits) until they expire, are cancelled
or their nonce is used, and they cannot execute while that validator is not
installed on the account.

## Proposals

```ts
const proposal = await client.createProposal({
  accountId,
  signerId: signer.address,
  userOpHash,
  nonce: userOperation.nonce,
  ttlSeconds: 604_800,
  payload: JSON.stringify(userOperation, (_, value) => (typeof value === 'bigint' ? value.toString() : value)),
  signature: proposerSignatureOfTheHash,
});

await client.approveProposal({
  accountId,
  proposalId: proposal.proposalId,
  signerId: otherSigner.address,
  signature: otherSignatureOfTheHash,
});

const proposals = await client.listProposals(accountId);

// Or one page (one request) at a time, until nextCursor is null:
let cursor: string | null = null;
do {
  const page = await client.listProposalsPage(accountId, { cursor, limit: 50 });
  render(page.proposals);
  cursor = page.nextCursor;
} while (cursor !== null);

const one = await client.getProposal(accountId, proposal.proposalId);
const bundle = await client.getExecutableProposal(accountId, proposal.proposalId);
await client.cancelProposal({ accountId, proposalId: proposal.proposalId, signerId: signer.address });
```

- Every signature is a 65-byte ECDSA signature over `userOpHash`, as `0x` hex
  or as `{ kind: 'ecdsa', value }`. The coordinator accepts a recovery byte of
  0, 1, 27 or 28 and returns 27 or 28. Other signature kinds will be added to
  the `{ kind, value }` form.
- `nonce` is the user operation's uint256 nonce, as a decimal string or a
  bigint. `ttlSeconds` is 1 to 608,400.
- `payload` is opaque to the coordinator: it is stored and returned byte for
  byte. The package does not check that `userOpHash` is the hash of what the
  payload describes; the app recomputes the hash before a wallet signs it.
  A create that names an existing proposal id with a different payload is
  refused with `proposal_payload_conflict`, and a proposal the caller's
  signers are not members of answers `proposal_not_found`.
- Never sign a `userOpHash` supplied by a proposer or returned by the
  coordinator without recomputing it from the user operation. A wallet's
  signature over a bare 32-byte hash is also what a sign-in proof is, so a
  hash a proposer chose could be another signer's sign-in challenge. As a
  backstop only, the coordinator refuses a create whose `userOpHash` is the
  sign-in digest of a challenge not yet used (`invalid_evm_proposal`,
  `meta.reason` "user_op_hash_is_sign_in").
- The bundle holds every signature collected so far, whatever their number.
  `proposal.signerSnapshot.threshold` is the validator's threshold when the
  proposal was created; the app decides when the bundle is enough to submit.
- A proposal disappears when its time runs out, when it is cancelled, and when
  its nonce has been used on chain in a finalized block.
- Addresses are sent in lowercase; the package lowercases the addresses it is
  given. Only the proposer can cancel.
- An account holds at most a deployment-set number of active proposals
  (100 by default), and one proposer at most half of them. A create at
  either limit first removes the account's executed and expired proposals,
  then answers `pending_proposals_limit` if it is still at the limit. The
  error does not say which limit; another signer may still be able to
  create.
- An account's active proposals may use at most 8 distinct nonce keys (the
  high 192 bits of `nonce`), and one proposer's active proposals at most 4,
  whatever the deployment sets: each key costs the server one chain read
  per list request. The proposer's limit counts every key its proposals
  use, including keys another signer opened first, so one signer cannot
  hold every key (two together still can). A create in a key its proposer
  already holds is not limited by this; one that would add a fifth key to
  its proposer's proposals, or a ninth to the account's, answers
  `pending_proposals_limit` too, after the same removal. Sequential nonces
  of one key never reach it.
- `listProposals` reads every page of the list and returns all of them.
  `listProposalsPage(accountId, { cursor, limit })` reads one page (one
  request) and returns `{ proposals, nextCursor }`; pass `nextCursor` back as
  `cursor` and stop only when it is null, because a page can be short, even
  empty, while more follow. `limit` is 1 to 500 (the server's default is
  100). A cursor is valid only for the account it came from.
- `accountId` arguments must be what `evmAccountId()` builds
  (`evm:<chain id>:<lowercase address>`); anything else is refused with
  `invalid_argument` before a request is sent.

`challenge(chainId, signerId)` returns a raw challenge for an app that drives
the login itself. It refuses, with `invalid_response`, a challenge that
contradicts itself (a typed-data domain that is not the session domain of the
challenge's chain, a message that does not repeat the challenge, or an expiry
not after the issue time). It does not check that the challenge names the
requested chain and wallet or the expected deployment: an app driving the login
itself must check those, as `login` does.

## Errors

| Class | When | Fields |
|---|---|---|
| `GuardianEvmHttpError` | the coordinator answered with a non-2xx status | `status`, `statusText`, `code`, `rawCode`, `message`, `meta`, `body` |
| `GuardianEvmClientError` | a local failure | `code`: `invalid_argument`, `invalid_response`, `challenge_mismatch`, `timeout`, `aborted` or `network_error` |

`code` on an HTTP error is the wire code in normalized spelling
(`GUARDIAN_ACCOUNT_PAUSED` becomes `account_paused`), or `null` for a code the
package does not know; `rawCode` keeps the wire code and `meta` the error's
details, for example `reason` on `invalid_evm_proposal` or `retry_after_secs`
on `rate_limit_exceeded`. `GUARDIAN_EVM_ERROR_CODES` lists every known code,
and `normalizeEvmErrorCode(raw)` maps a wire code to it.

Invalid arguments throw `invalid_argument` before anything is sent. A response
with a missing or malformed field throws `invalid_response`. Redirects are
refused (`network_error`). `request_timeout` and `internal_error` mean the
outcome is unknown: read the proposal before repeating a write.
