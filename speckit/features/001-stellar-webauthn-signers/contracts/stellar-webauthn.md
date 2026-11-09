# Contract: WebAuthn on the Stellar routes

No new route, field or error code. The existing `proof` and `signature` inputs
accept a new kind. The generated `docs/openapi/openapi-stellar.json` already
types them as `{kind, value}`; this feature adds `webauthn` to the documented
kinds and the reasons below.

## Inputs

| Route | Field | Value for a passkey signer |
|---|---|---|
| `POST /stellar/auth/challenge` | `signer_id` | `external:<verifier>:<65 to 256 bytes of key data, lowercase hex>` |
| `POST /stellar/auth/verify` | `proof` | `{"kind": "webauthn", "value": "<standard base64 of the XDR WebAuthnSigData>"}`; the assertion's challenge is base64url (no padding) of the issued message's first line followed by SHA-256 of the message (79 characters) |
| `POST /stellar/proposals` | `signature` | `{"kind": "webauthn", "value": ...}` over the auth digest (43-character challenge) |
| `POST /stellar/proposals/{id}/approve` | `signature` | same as create |

## Outputs

| Route | Field | Passkey content |
|---|---|---|
| verify | `signer_kind`, `signers[].signer_kind` | `webauthn` |
| proposal | `rule_snapshot.signers[].kind` | `webauthn`, or `unsupported` under an unallowlisted verifier |
| proposal | `signatures[]` | `{signer_id, kind: "webauthn", value, signed_at}` |
| executable | `signatures[].auth_payload_value` | the WebAuthn value as received, standard base64 |

## Errors

| Situation | Code (HTTP) | `meta.reason` |
|---|---|---|
| key data not 32 bytes or 65 to 256 bytes with a valid P-256 key | `stellar_signer_unsupported` (400) | `key_data_invalid` |
| proof kind does not match the signer id | `invalid_input` (400) | |
| proof value over the limit or not the WebAuthn structure | `invalid_input` (400) | |
| proof fails a verification step | `authentication_failed` (401) | |
| verifier instance missing | `stellar_signer_unsupported` (400) | `verifier_not_deployed` |
| verifier not Wasm or not allowlisted | `stellar_signer_unsupported` (400) | `verifier_not_allowlisted` |
| `signature.kind` differs from the snapshot kind | `invalid_stellar_proposal` (400) | `signature_kind_mismatch` |
| signature value over the limit or not the WebAuthn structure | `invalid_stellar_proposal` (400) | `webauthn_sig_data_invalid` |
| signature fails a verification step | `invalid_proposal_signature` (400) | |
| create: acting signer not in the rule, or listed with another kind | `signer_not_authorized` (403) | |

`docs/contract-changes.md` lists the change under Stellar: "WebAuthn signers
accepted (was `invalid_input`, not implemented in Gate 0)".
