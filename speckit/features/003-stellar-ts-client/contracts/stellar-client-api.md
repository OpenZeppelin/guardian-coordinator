# Contract: `@openzeppelin/guardian-coordinator-stellar-client`

The public API is CLIENT-2 verbatim; this file records how each call maps to the
coordinator's routes and what it checks. The server contract is unchanged
(`docs/openapi/openapi-stellar.json`).

| Call | Route | Local checks before sending | Response checks |
|---|---|---|---|
| `status()` | `GET /status` | none | `GuardianStatus` (data-model) |
| `accountId(network, address)` | none | network name form, `C…` strkey | n/a (same as `stellarAccountId`) |
| `challenge(network, signerId)` | `POST /stellar/auth/challenge` | network form, signer id form | `StellarSessionChallenge` |
| `login(signer, opts)` | challenge, then `POST /stellar/auth/verify` under the lock | CLIENT-6 step 2 on the challenge; proof length for 64-byte kinds | CLIENT-6 step 6 (same network, signer id, kind; `signers` includes it) |
| `logout(network, signerId?)` | `POST /stellar/auth/logout` under the lock | forms | `{success: true}` |
| `configure(req)` | `POST /stellar/accounts` | forms | `StellarAccountRegistration` |
| `createProposal(req)` | `POST /stellar/proposals` | data-model CreateStellarProposalRequest | `StellarProposal` |
| `listProposals(accountId)` | `GET /stellar/proposals?account_id=` | account id form | `{proposals: StellarProposal[]}` |
| `getProposal(accountId, id)` | `GET /stellar/proposals/{id}?account_id=` | forms; id 64 lowercase hex | `StellarProposal` |
| `approveProposal(accountId, id, signerId, signature)` | `POST /stellar/proposals/{id}/approve` | forms; signature input | `StellarProposal` |
| `getExecutableProposal(accountId, id)` | `GET /stellar/proposals/{id}/executable?account_id=` | forms | `ExecutableStellarProposal` |
| `cancelProposal(accountId, id, signerId)` | `POST /stellar/proposals/{id}/cancel` | forms | `{success: true}` |

Every request: `credentials: 'include'`; `content-type: application/json` when
a body is sent; the Node cookie jar header when the jar is non-empty; abort after
`timeoutMs` (default 10,000) with `timeout`; a fetch rejection gives
`network_error`; no retry. Bodies carry only the fields of the wire schema
(CLIENT-4, CLIENT-12).

## `login` sequence (CLIENT-6)

1. `challenge(signer.network, signer.signerId)`.
2. Checks, any failure throwing `challenge_mismatch` before the signer runs:
   network and signer id equal the request; nonce `^[0-9a-f]{64}$`; `issuedAt`
   and `expiresAt` safe non-negative integers, `expiresAt > issuedAt`;
   `networkId == hex(SHA-256(utf8(networkPassphrase)))`; `deploymentId` matches
   `^[a-z0-9][a-z0-9.-]{0,63}$` and equals `expectedDeploymentId` unless that is
   null; `networkPassphrase == opts.expectedNetworkPassphrase` when given.
3. `message = buildStellarSessionMessage(challenge)`.
4. `proof = await signer.signSessionMessage(message)` (outside the lock).
5. Under `withLock('guardian-coordinator:stellar:' + network)`: verify with
   `{network, signer_id, nonce, proof: {kind: signer.kind, value: base64(proof)}}`.
6. Response checks; return `StellarSession`.

`session_changed` from verify is thrown as `GuardianStellarHttpError`. Recovery
is the app's: `logout(network)` then `login(signer)`; the new session holds only
that signer.

## Constructor

`expectedDeploymentId` is required and may be `null`; a missing key (or
`undefined`) throws `invalid_argument`. `guardianUrl` must be an absolute
`http:` or `https:` URL; a trailing slash is removed.
