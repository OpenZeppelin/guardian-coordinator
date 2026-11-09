# Contract: delegated signers on the Stellar routes

## Inputs

| Route | Field | Value for a delegated signer |
|---|---|---|
| challenge | `signer_id` | `delegated:G…` (canonical strkey of an account) |
| verify | `proof` | `{"kind": "delegated", "value": "<base64 of the 64-byte SEP-53 signature>"}` |
| create, approve | `signature` | `{"kind": "delegated", "value": "<base64 of the XDR SorobanAuthorizationEntry>"}` |

## Outputs

| Route | Field | Delegated content |
|---|---|---|
| verify | `signer_kind` | `delegated` |
| proposal | `rule_snapshot.signers[].kind` | `delegated`, or `unsupported` for `Delegated` of a contract |
| proposal | `signatures[].value` | the delegated entry, base64 |
| executable | `signatures[].auth_payload_value` | `""` |
| executable | `signatures[].delegated_auth_entry_xdr` | **new**, the delegated entry, base64; absent for other kinds |

## Errors

| Situation | Code (HTTP) | `meta` |
|---|---|---|
| `delegated:` id of a non-account address | `stellar_signer_unsupported` (400) | `reason: delegated_address_unsupported` |
| proof or kind malformed, or kind mismatch | `invalid_input` (400) | |
| SEP-53 proof fails | `authentication_failed` (401) | |
| classic account missing / not master-only | `stellar_signer_unsupported` (400) | `signer_id`, `reason: classic_account_not_found` / `classic_account_multikey` |
| entry over the limit, undecodable, wrong shape | `invalid_stellar_proposal` (400) | `reason: delegated_entry_invalid` |
| source-account or with-delegates credentials | `stellar_credentials_unsupported` (400) | `credentials_type` |
| entry signature fails | `invalid_proposal_signature` (400) | |
| delegated nonce used | `stellar_nonce_consumed` (409) | `address` (`G…`), `nonce` |
| `E_d` outside `[E, L + M]` | `invalid_stellar_proposal` (400) | `reason: delegated_expiration_out_of_range` |
