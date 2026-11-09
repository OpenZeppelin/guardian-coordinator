# Data model: Stellar delegated (G-address) signers

No storage schema change.

## Values in flight

### DelegatedEntry (decoded, never stored separately)

| Field | Rule |
|---|---|
| credentials type | `ADDRESS` (V1) or `ADDRESS_V2` (V2); others are `stellar_credentials_unsupported` |
| address | `SC_ADDRESS_TYPE_ACCOUNT` equal to the signer's `G…` key |
| nonce | int64, any sign; its nonce entry under `G` must not exist |
| `signatureExpirationLedger` (`E_d`) | `E ≤ E_d ≤ L + M` |
| signature | `SCV_VEC` of one `SCV_MAP {public_key: BYTES(32) = G's key, signature: BYTES(64)}` |
| root invocation | `CONTRACT_FN` on the smart account, `__check_auth`, one `BYTES(32)` equal to the auth digest; no sub-invocations |

The encoded entry is at most LIM-4 bytes (default 2,048).

### Classic account

| Field | Rule |
|---|---|
| exists | required |
| thresholds | `[master, low, medium, high]`; master > 0 and master ≥ medium |

### SEP-53 proof

64-byte Ed25519 signature by the `G…` key over
`SHA-256("Stellar Signed Message:\n" ‖ message)`.

## Stored records (unchanged schema)

| Record | Delegated content |
|---|---|
| `session_signers.signer_kind` | `delegated` |
| snapshot `signers[].kind` | `delegated`, or `unsupported` for a `Delegated` non-account address |
| `proposal_signatures.value` | the delegated entry bytes as received |

## Bundle (wire change)

`signatures[]` gains `delegated_auth_entry_xdr`, present only for `delegated`
signatures. For those, `auth_payload_value` is `""`.
