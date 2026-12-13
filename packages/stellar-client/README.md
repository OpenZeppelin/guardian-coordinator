# @openzeppelin/guardian-coordinator-stellar-client

TypeScript client for the Guardian Coordinator's Stellar family. It signs a user
in, registers smart accounts, and creates, lists, approves, cancels and fetches
proposals. Every response is validated before it reaches the app.

- ESM with type declarations, for browsers and Node 20.19 or later (the floor of
  `@noble/hashes` 2).
- One runtime dependency, `@noble/hashes`. No Stellar SDK objects in the API:
  it uses strings, numbers, booleans, plain objects and `Uint8Array`.
- The package does not build transactions, compute auth digests, assemble the
  `AuthPayload` or build delegated entries. The app does those, and the package
  sends what the app built.

## Create a client

```ts
import { GuardianStellarClient } from '@openzeppelin/guardian-coordinator-stellar-client';

const client = new GuardianStellarClient({
  guardianUrl: 'https://coordinator.example.org',
  expectedDeploymentId: 'coordinator.example.org',
  timeoutMs: 10_000,
});
```

`expectedDeploymentId` is required. Pass `null` to turn the deployment check off
explicitly; the challenge's deployment id must still be well formed. Requests
time out after `timeoutMs` (default 10,000) and are never retried.

Every method takes an optional last argument `{ signal, timeoutMs }` (for
`login`, the same object that holds `expectedNetworkPassphrase`). `signal` is an
`AbortSignal`: when it fires, the call fails with `aborted`, for example when a
component unmounts or the user switches account. `timeoutMs` overrides the
client's timeout for that call.

```ts
const controller = new AbortController();
const proposals = await client.listProposals(accountId, { signal: controller.signal });
```

In a browser the session cookie lives in the browser's cookie store. In Node the
client keeps its own cookie jar, one per client instance.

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

`login` asks the coordinator for a challenge, checks it, builds the session
message, passes exactly that message to the signer, and verifies the proof. If a
check fails it throws `challenge_mismatch` and never calls the signer.

A signer is any object with this shape:

```ts
import type { StellarSessionSigner } from '@openzeppelin/guardian-coordinator-stellar-client';

const ed25519: StellarSessionSigner = {
  network: 'stellar-testnet',
  signerId: 'external:C...:<32-byte public key, hex>',
  kind: 'ed25519',
  signSessionMessage: async (message) => signEd25519(message),
};
```

What `signSessionMessage` returns depends on the kind:

| `kind` | Proof bytes |
|---|---|
| `ed25519` | the 64-byte Ed25519 signature of the message |
| `webauthn` | `encodeWebAuthnSigData` of an assertion whose challenge is `webauthnSessionChallenge(message)` (`webauthnSessionSigner` does this) |
| `delegated` | the 64-byte Ed25519 signature of `sep53MessageHash(message)` by the wallet (SEP-53) |

A passkey signer: `webauthnSessionSigner` asks your `getAssertion` to show the
passkey prompt for the login challenge, then checks the assertion and encodes
it. With the browser WebAuthn API:

```ts
import { webauthnSessionSigner } from '@openzeppelin/guardian-coordinator-stellar-client';

const passkey = webauthnSessionSigner({
  network: 'stellar-testnet',
  signerId: 'external:C...:<key data, hex>',
  async getAssertion(challenge) {
    const credential = (await navigator.credentials.get({
      publicKey: { challenge: challenge.bytes, allowCredentials, userVerification: 'required' },
    })) as PublicKeyCredential;
    return credential.response as AuthenticatorAssertionResponse;
  },
});
const session = await client.login(passkey, { expectedNetworkPassphrase: 'Test SDF Network ; September 2015' });
```

With `@simplewebauthn/browser` (as `smart-account-kit` uses), pass the
base64url challenge and return the JSON response as it comes:

```ts
getAssertion: async (challenge) =>
  (await startAuthentication({ optionsJSON: { challenge: challenge.base64url, allowCredentials, userVerification: 'required' } }))
    .response,
```

For a proposal signature, `webauthnSigData(response, authDigestBytes)` turns an
assertion over the 32-byte auth digest into the `sigData` of
`{ kind: 'webauthn', sigData }`. Both helpers refuse an assertion over another
challenge before anything is sent.

Logging in a second signer of the same network adds it to the same session.
`logout(network, signerId)` removes one signer; `logout(network)` ends the
session for all of them. `logout(network, { signerId, signal })` is the same
call with options.

### When login throws `session_changed`

The coordinator answers verify with `session_changed` when the session changed
while the login was in flight. The package does not retry or sign again. To
recover, log out and log in again:

```ts
import { GuardianStellarHttpError } from '@openzeppelin/guardian-coordinator-stellar-client';

try {
  await client.login(signer);
} catch (error) {
  if (error instanceof GuardianStellarHttpError && error.code === 'session_changed') {
    await client.logout(signer.network);
    await client.login(signer);
  } else {
    throw error;
  }
}
```

After this the session holds only that signer, so log in any other signer
again. `logout(network)` without a signer id ends the whole session, including
signers another tab logged in.

### Several tabs

Tabs of one origin share one session cookie per network. The package runs each
verify and each logout one at a time per network, across tabs, with the Web
Locks API (lock name `guardian-coordinator:stellar:<network>`). The lock covers
only those two requests, never the challenge or the signer prompt, so a passkey
prompt waiting in one tab does not block the others. Where the Web Locks API is
missing, the package orders these requests within the page only.

## Proposals

```ts
import { computeStellarProposalId, stellarAccountId } from '@openzeppelin/guardian-coordinator-stellar-client';

const accountId = stellarAccountId('stellar-testnet', accountAddress);
await client.configure({ network: 'stellar-testnet', accountAddress, signerId });

const proposal = await client.createProposal({
  accountId,
  signerId,
  contextRuleId: 0,
  nonce: '1234567890123', // or a bigint
  signatureExpirationLedger: 5300000,
  authDigest,
  authEntryXdr,
  payload,
  signature: { kind: 'ed25519', signature: ed25519SignatureOfTheDigest },
});
computeStellarProposalId('stellar-testnet', accountAddress, authDigestBytes) === proposal.proposalId;

await client.approveProposal(accountId, proposal.proposalId, passkeySignerId, { kind: 'webauthn', sigData });
await client.approveProposal(accountId, proposal.proposalId, walletSignerId, {
  kind: 'delegated',
  delegatedAuthEntryXdr,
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
await client.cancelProposal(accountId, proposal.proposalId, signerId);
```

Every signature is over the auth digest. In the bundle, each signature carries
`signerXdr` and `authPayloadValue` (bytes) for the app's `AuthPayload`; a
delegated signature instead carries `delegatedAuthEntryXdr`, the entry the app
submits next to the account's entry, and an empty `authPayloadValue`. The
package returns the proposal facts as the coordinator stores them; the app checks
them against `authEntryXdr` before signing.

**Check before signing.** The coordinator does not decode `authEntryXdr` or
`payload` (they are opaque to it, as the spec requires), and a proposal id
commits only to the digest. Before an approval, recompute the auth digest from
`authEntryXdr` (and the context rule ids) and confirm it equals `authDigest`,
and that the payload you show describes that entry. A create that names an
existing proposal id with a different payload is refused with
`proposal_payload_conflict`. A create whose id is stored for an earlier
configuration of the network (the deployment changed its passphrase since) is
refused with `proposal_network_conflict`: the stored proposal cannot be read,
approved or cancelled under the current configuration, and only the
deployment's operator can remove it.

- A proposal the caller's signers are not members of answers
  `proposal_not_found`, the same as an id that does not exist. Only the
  proposer can cancel.
- An account holds at most a deployment-set number of active proposals
  (100 by default), and one proposer at most half of them. A create at
  either limit first removes the account's executed and expired proposals,
  then answers `pending_proposals_limit` if it is still at the limit. The
  error does not say which limit; another signer may still be able to
  create. If the entry's signature expiration ledger passes meanwhile, the
  create answers `stellar_entry_expired`, as when it was already past.
- `listProposals` reads every page of the list and returns all of them.
  `listProposalsPage(accountId, { cursor, limit })` reads one page (one
  request) and returns `{ proposals, nextCursor }`; pass `nextCursor` back as
  `cursor` and stop only when it is null, because a page can be short, even
  empty, while more follow. `limit` is 1 to 500 (the server's default is
  100). A cursor is valid only for the account it came from.
- A proposal disappears when its signature expiration ledger passes, when it
  is cancelled, and when its nonce has been used on chain.

Other calls: `status()` returns the coordinator's status with
`domains.stellar` when the Stellar family is enabled, including each network's
`health` (`healthy`, `degraded`, `unavailable` or `unknown`, with how many of
its RPC URLs are usable) and `accountWasmHashes`: the account code whose
rules registration reads in full (any other Wasm account also registers, but
only rule ids 0 to 31 are read), `challenge(network,
signerId)` returns a raw challenge, and `accountId(network, address)` is
`stellarAccountId`. `stellarSignerId({ delegated })` and
`stellarSignerId({ verifier, keyData })` build signer ids, and
`buildStellarSessionMessage(challenge)` builds the session message.

## Errors

| Class | When | Fields |
|---|---|---|
| `GuardianStellarHttpError` | the coordinator answered with a non-2xx status | `status`, `statusText`, `code`, `rawCode`, `message`, `meta`, `body` |
| `GuardianStellarClientError` | a local failure | `code`: `invalid_argument`, `invalid_response`, `challenge_mismatch`, `timeout`, `aborted` or `network_error` |

`code` on an HTTP error is the wire code in normalized spelling
(`GUARDIAN_ACCOUNT_PAUSED` becomes `account_paused`), or `null` for a code the
package does not know; `rawCode` keeps the wire code. `GUARDIAN_STELLAR_ERROR_CODES`
lists every known code, and `normalizeStellarErrorCode(raw)` maps a wire code to it. It includes `account_released` for compatibility with
Guardian's client; the coordinator never returns it.

Invalid arguments throw `invalid_argument` before anything is sent, including a
signer or signature whose kind does not match its signer id. `challenge()` and
`buildStellarSessionMessage` refuse a challenge with a malformed field
(`invalid_response` and `invalid_argument`), so no line of the session message
can be forged by a field's content. Redirects are refused (`network_error`), and
`guardianUrl` may not carry a query, fragment or credentials. WebAuthn and
delegated size limits are operator settings and are checked by the coordinator.
`request_timeout` and `internal_error` mean the outcome is unknown: read the
proposal before repeating a write. `meta` holds the error's details, for
example `reason` on `invalid_stellar_proposal` or `retry_after_secs` on
`rate_limit_exceeded`.
