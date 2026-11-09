# Data model: Stellar WebAuthn (passkey) signers

No storage schema change. Passkey signers, sessions and signatures use the
existing tables. Kinds are strings, and signature values are opaque bytes.

## Values in flight

### WebauthnValue (decoded, never stored separately)

| Field | Type | Rule |
|---|---|---|
| `authenticator_data` | bytes | at least 37 bytes; `flags = [32]` has UP and UV set, and BE set whenever BS is set |
| `client_data` | bytes | at most 1,024 bytes, UTF-8, no backslash, a JSON object with exactly one `type` (`webauthn.get`) and one `challenge` (string) |
| `signature` | 64 bytes | `r ‖ s`, `1 ≤ r < n`, `1 ≤ s ≤ (n − 1) / 2` |

The encoded form is the XDR `SCV_MAP` of spec §7.9, at most LIM-3 bytes (default
4,096). Structure failures and verification failures are distinguished (R6).

### Expected challenge

| Use | Bytes | Encoded length |
|---|---|---|
| Approval, create's first signature | the 32-byte auth digest | 43 |
| Sign-in proof | issued message's first line ‖ SHA-256(message) | 79 (59 bytes) |

### WebAuthn signer id

`external:<verifier C…>:<key_data hex>`. The key data is 65 to 256 bytes; the
first 65 bytes are an uncompressed P-256 key and the rest is the credential id,
which is never interpreted. The signer is classified `webauthn` only when its
verifier instance runs Wasm on the WebAuthn allowlist (NET-12).

## Stored records (unchanged schema)

| Record | WebAuthn-specific content |
|---|---|
| `session_signers.signer_kind` | `webauthn`, set only from a verified proof and the verifier read (SESS-7) |
| `proposal snapshot signers[].kind` | `webauthn` or `unsupported` from classification at create |
| `proposal_signatures.value` | the WebAuthn value bytes as received; returned as `auth_payload_value` in the bundle (SIG-1) |

## State transitions

Unchanged: sign-in, join, create, approve and cancel keep their existing atomic
units. Every WebAuthn check runs before the unit begins, so a refusal writes
nothing (FR-011).
