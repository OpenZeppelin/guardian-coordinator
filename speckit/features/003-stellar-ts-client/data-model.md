# Data model: Stellar TypeScript client

Types the package exports (CLIENT-2, CLIENT-3) and how each maps to the
coordinator's wire schema in `docs/openapi/openapi-stellar.json`. Field names
are the camelCase of the wire names, one to one (CLIENT-5). Hex fields stay
lowercase hex strings; XDR fields stay base64 strings; `authPayloadValue` is the
only field returned as `Uint8Array` (CLIENT-3).

## Inputs

### StellarSessionSigner (app-provided)

| Field | Type | Rule |
|---|---|---|
| `network` | string | configured network name (NET-3 form) |
| `signerId` | string | NET-11 form; `external:C…:<hex>` or `delegated:G…` |
| `kind` | `'ed25519' \| 'webauthn' \| 'delegated'` | sent as `proof.kind` |
| `signSessionMessage(message)` | `Promise<Uint8Array>` | called once with the exact message, never on a failed check |

Proof bytes by kind: Ed25519 signature (64 bytes); WebAuthn sig data XDR
(`encodeWebAuthnSigData`); delegated SEP-53 signature (64 bytes). The package
sends the base64 of what it gets; the length check for 64-byte kinds is local
(`invalid_argument` before verify).

### StellarSignatureInput

| Variant | Wire `signature` |
|---|---|
| `{kind:'ed25519', signature}` (64 bytes) | `{kind:'ed25519', value: base64(signature)}` |
| `{kind:'webauthn', sigData}` (non-empty) | `{kind:'webauthn', value: base64(sigData)}` |
| `{kind:'delegated', delegatedAuthEntryXdr}` (canonical base64, non-empty) | `{kind:'delegated', value: delegatedAuthEntryXdr}` |

The package checks form and the 64-byte length only. Size limits (4096 and 2048
bytes by default) are operator configuration, so they stay with the server and
an operator who raises one does not need a client release.

### CreateStellarProposalRequest

Wire `CreateRequest`. Checks before sending (CLIENT-4): `accountId` NET-10 form;
`signerId` NET-11 form; `contextRuleId` u32; `nonce` decimal int64 string
(an optional leading `-`, no `+`, no leading zero, within the int64 range;
`create_requests/nonce-int64-min` is accepted); `signatureExpirationLedger` u32;
`authDigest` 64 lowercase hex; `authEntryXdr` canonical base64; `payload`
string; `signature` as above.

## Responses

| Type | Wire schema | Notes |
|---|---|---|
| `GuardianStatus` | `GET /status` | `status`, `version`, `gitCommit`, `startedAt`, `uptimeSeconds`, `domains: { stellar }` where `stellar` is (`deploymentId`, `sessionTtlSeconds`, `networks[]` with `name`, `networkPassphrase`, `networkId`, `maxProposalLifetimeLedgers`, `verifierWasmHashes {ed25519[], webauthn[]}`) or absent (`domains.stellar` optional). The `health` member, other `domains` members and unknown fields are ignored. Guardian's `environment` and `sessions` are not emitted by the coordinator and are not parsed. |
| `StellarSessionChallenge` | `StellarChallenge` | eight fields of CLIENT-3 |
| `StellarSession` | `VerifyResponse` | `signers: StellarSessionSignerInfo[]` |
| `StellarAccountRegistration` | `RegisterResponse` | `accountId`, `network`, `accountAddress`, `createdAt`, `accountWasmHash`, `signerRuleIds: number[]`, `ruleSet` |
| `StellarProposal` | `StellarProposal` | `ruleSnapshot: StellarRule`, `signatures: StellarProposalSignature[]`, `checkedAtLedger: number \| null` |
| `StellarRule` | `RuleSnapshot` | `ruleId`, `name`, `contextType` (plain object as returned), `readAtLedger`, `validUntil: number \| null`, `signers: StellarRuleSigner[]` |
| `StellarRuleSigner` | `SnapshotSigner` | `signerId`, `kind`, `signerXdr` |
| `StellarProposalSignature` | `ProposalSignature` | `signerId`, `kind`, `value` (base64 as stored), `signedAt` |
| `ExecutableStellarProposal` | `StellarBundle` | includes `networkPassphrase` |
| `ExecutableStellarSignature` | `BundleSignature` | `signerId`, `kind`, `signerXdr`, `authPayloadValue: Uint8Array`, `delegatedAuthEntryXdr?: string` (present only for `delegated`) |

Parsing rules (CLIENT-5): every required field present with its type; integers
are safe non-negative integers; hex fields match their length; base64 fields
are canonical; `kind` is one of the three supported kinds or `unsupported`
where the server may return it in a snapshot; a delegated bundle signature must
carry `delegatedAuthEntryXdr` and an empty `authPayloadValue`, and a
non-delegated one must not carry it. Any violation throws `invalid_response`.

Request validation (CLIENT-4) is checked against the 27 `create_requests/`
cases: every refused case whose refusal is a form error throws
`invalid_argument` without a request, and every accepted case is sent
unchanged.

## Errors

| Class | Fields | Source |
|---|---|---|
| `GuardianStellarHttpError` | `status`, `statusText`, `code` (normalized or null), `rawCode`, `message`, `meta`, `body` | non-2xx (CLIENT-8) |
| `GuardianStellarClientError` | `code`: `invalid_argument`, `invalid_response`, `challenge_mismatch`, `timeout`, `network_error` | local (CLIENT-8) |

`GUARDIAN_STELLAR_ERROR_CODES`: the normalized codes of the coordinator's Stellar
registry plus `account_released` (R7).

## State

- **Cookie jar** (Node only, per client instance): name to value; set on
  `Set-Cookie`, deleted on an empty value or `Max-Age=0` (CLIENT-9).
- **Lock** (per name `guardian-coordinator:stellar:<network>`): Web Locks across
  tabs, else an in-process promise chain shared by all client instances in the
  process. Held only during the verify or logout request.
