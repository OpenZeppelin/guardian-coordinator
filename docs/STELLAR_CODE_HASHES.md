# Stellar code hashes

Each Stellar network's configuration (`CONFIGURATION.md`, Stellar networks
file) lists the contract code the coordinator trusts: account code whose
rules it reads from storage, and verifier code whose signatures it checks.
Listing a new release is a code check here first, then a configuration change
in each deployment.

## Account code hashes

Each Stellar network's `account_wasm_hashes` (CONFIGURATION.md) lists the
account code whose rules registration reads from contract storage, every rule
id up to 1000. Any other Wasm account still registers, read through its own
views, rule ids 0 to 31 only (`rule_set: "truncated"` when it has more rules).
A missing hash therefore limits registration and causes no outage; a wrong one
is the real risk, because the storage reader would misread code with another
layout.

### When a new OpenZeppelin smart account release ships

1. Get its hash: the SHA-256 of the released `.wasm`
   (`shasum -a 256 account.wasm`), or the `account_wasm_hash` that
   registration returns for an account already running it.
2. Check the storage layout. `crates/stellar/src/account_storage.rs` reads
   the layout of stellar-contracts
   `packages/accounts/src/smart_account/storage.rs`: the `NextId` and `Count`
   counters, the `ContextRuleData(id)` entries and the `SignerLookup`
   entries. Diff that file between the release already listed and the new
   one. If any of those keys or values changed, update the reader first and
   do not list the hash until that change ships.
3. Test it. Replace `crates/stellar/tests/contracts/account.wasm` with the
   new build, put its hash in `common::stellar::ACCOUNT_WASM`
   (`crates/server/tests/common/stellar.rs`) and run `scripts/test-e2e.sh`.
   `a_signer_whose_only_rule_has_a_high_id_registers` proves the storage read
   on that code. Note the stellar-contracts release in the commit message.
4. Once that commit is in the image a deployment runs, add the hash to
   `account_wasm_hashes` of each network in its Stellar networks file and
   roll it out (`OPERATING.md`, Changing the configuration). Keep the earlier
   hashes: accounts that have not upgraded still run the old code.
5. Confirm that `GET /status` lists the hash under
   `domains.stellar.networks[].account_wasm_hashes`.

### Removing a hash

Remove a hash only when that code must no longer be read from storage, for
example after a layout bug is found in it. Accounts on that code keep
working through their views, with only rule ids 0 to 31 read. Change the
file and roll it out, as above.

## Verifier code hashes

An external signer is a verifier contract and a key: on chain the account
asks that verifier whether a signature is valid. The coordinator checks the
same signatures itself at login, create and approve, so it must know what a
verifier's code does. It reads the verifier's instance, takes its Wasm hash,
and looks it up in `ed25519_verifier_wasm_hashes` or
`webauthn_verifier_wasm_hashes` (`classify` in `crates/stellar/src/ids.rs`).
A hash in neither list makes the signer unsupported. Delegated (`G...`)
signers use no verifier.

This list is riskier than the account list. A listed verifier that checks
differently from the coordinator makes it accept signatures the chain later
rejects, or refuse ones the chain would accept. A missing or removed hash
locks its signers out: they cannot log in, create or approve.

### When a new verifier release ships

1. Get its hash: the SHA-256 of the released `.wasm`
   (`shasum -a 256 ed25519-verifier.wasm`).
2. Check that it verifies exactly as the coordinator does. Diff the
   verifier's verification code between the release already listed and the
   new one. The coordinator's side is:
   - Ed25519 (`crates/stellar/src/auth.rs`, `crates/stellar/src/signature.rs`):
     a 32-byte public key, a 64-byte signature, strict verification over the
     signed payload.
   - WebAuthn (`crates/stellar/src/webauthn.rs`, `is_webauthn_key_data` in
     `crates/stellar/src/ids.rs`): key data of 65 to 256 bytes whose first 65
     are an uncompressed P-256 key (check how the verifier treats the rest); the signature data as an XDR map of `authenticator_data`,
     `client_data` and `signature`; the user-present and user-verified flags;
     a `webauthn.get` client data type whose challenge is the signed payload;
     and a low-S signature.

   Any change to the key format, the signed payload or these checks needs a
   coordinator change first; do not list the hash until it ships.
3. Test it. Replace `crates/stellar/tests/contracts/ed25519-verifier.wasm`
   or `webauthn-verifier.wasm` with the new build, put its hash in
   `ED25519_VERIFIER_WASM` or `WEBAUTHN_VERIFIER_WASM`
   (`crates/server/tests/common/mod.rs`) and run `scripts/test-e2e.sh`. The
   proposal tests collect signatures through the coordinator and then submit
   them, so the chain's verifier must accept what the coordinator accepted.
   Note the stellar-contracts release in the commit message.
4. Once that commit is in the image a deployment runs, add the hash to the
   matching list of each network in its Stellar networks file and roll it
   out (`OPERATING.md`, Changing the configuration). Never put one hash in
   both lists: startup refuses it. Keep the earlier hashes:
   accounts keep the verifier instances they were set up with.
5. Confirm that `GET /status` lists the hash under
   `domains.stellar.networks[].verifier_wasm_hashes`.

### Removing a hash

Remove a verifier hash only when its code must no longer be trusted, for
example after a flaw is found in it. Its signers can no longer log in,
create or approve until their accounts move to another verifier, so tell the
app teams first. Change the file and roll it out, as above.
