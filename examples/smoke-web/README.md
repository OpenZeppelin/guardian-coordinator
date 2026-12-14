# Smoke page

A browser page that drives both TypeScript clients against a local
coordinator (or the Stellar one against a deployment, see below): login, registration, create, approve, list, executable bundle,
cancel and logout, for Stellar and EVM. For Stellar it also executes the
bundle on the local chain, and runs negative checks. Use it to see a change working in a
browser (cookies, the proxy, the clients' bundles), not as an app.

```bash
scripts/smoke-web.sh            # then open http://localhost:5174/
scripts/smoke-web.sh --check    # both flows in headless Chromium (CI runs this)
```

The script starts local Stellar and Anvil with their fixture accounts,
Postgres and the coordinator with both families, and `serve.mjs`.

## Against a deployment

```bash
export STELLAR_TESTNET_SOURCE_SECRET=S...   # a funded testnet key: deploys the fixture, pays the fees
scripts/smoke-web.sh --remote https://coordinator.example.org            # then open http://localhost:5174/
scripts/smoke-web.sh --remote https://coordinator.example.org --check    # the Stellar flows, headless
```

With `--remote` the script starts only the page, which drives a coordinator
that already runs on Stellar testnet: the same Stellar sections, on the
testnet fixture accounts (`scripts/stellar-testnet-fixture.sh`), executing on
testnet. It reads the deployment id and the network's name from the
coordinator's `/status`, and stops early when the coordinator does not list
the fixture account's code. There is no EVM section: the EVM fixture exists
on the local Anvil only.

- The fixture of an earlier run (`target/stellar-testnet.env`) is used again;
  `--new-fixture` deploys a new one, which a testnet reset makes necessary.
- In Freighter, select Test Net instead of the custom local network.
- The coordinator sets its session cookies as `__Host-...; Secure`, which a
  browser does not keep for `http://localhost`. `serve.mjs` renames them on
  the way through. It sends the coordinator no other cookie, over https or
  http.
- The run leaves the fixture accounts registered, and its sessions until they
  expire, in that coordinator's database. Its rate limits apply.

## Stellar: collecting signatures and executing

The fixture account's default rule holds three signers (Ed25519 key `a`, a
passkey and a delegated wallet) and no threshold policy, so all three must
sign. The log shows `signed: n of 3 signers` after each step.

- **Execute on chain** reads the executable bundle and submits it, as an app
  does: the coordinator never submits. `serve.mjs` (`POST
  /local/stellar/execute`) puts each signer's `auth_payload_value` into the
  account's auth entry (an `AuthPayload` map, keys in Soroban order), adds the
  delegated wallet's own auth entry, simulates (which runs the account's
  `__check_auth`), signs with the fixture fee payer and sends. It reports the
  transaction hash and the account's native balance before and after (the
  draft transfers 1 stroop). The executed proposal then leaves the list: the
  coordinator sees its nonce consumed on chain.
- **Run the whole flow** ends with that execution.
- **Run the negative checks**: execution with one signer of three is refused
  on chain; the same bundle executed twice is refused (nonce consumed) and
  the coordinator then answers `proposal_not_found`; a cancelled proposal has
  no bundle and takes no approval.

`--check` runs the Stellar flow, the negative checks, the EVM flow, the
real-passkey flow, the Freighter flow and the three-signer flow.

## Stellar with a real passkey

The fixture passkey is a known test key that `serve.mjs` signs with, so the
main Stellar buttons show no browser prompt. The "Stellar, real passkey"
section uses a passkey of your own:

- **Create a passkey** asks the browser (or the OS, a phone or a security key)
  for a new passkey, and `serve.mjs` (`POST /local/stellar/passkey-account`)
  deploys a new account with the fixture account's code whose only signer is
  that passkey, then funds it. The passkey and its account are kept in the
  page's localStorage for the fixture they were made with, so a reload
  reuses them; another fixture (each local run, another network, or
  `--new-fixture`) starts without one.
- **Log in**, **Create proposal** and the whole-flow button show the passkey
  prompt for each login and signature, through the Stellar client's
  `webauthnSessionSigner` and `webauthnSigData`. One signature completes a
  proposal, which then executes on chain.

Open the page as `http://localhost:5174/`: WebAuthn does not accept an IP
address such as `127.0.0.1` as the relying party. `--check` runs this flow
with a Chromium virtual authenticator.

## Stellar with Freighter

The "Stellar, Freighter" section signs with the Freighter browser extension:

1. In Freighter, add and select a custom network for the local chain: RPC
   `http://localhost:8000/rpc`, Horizon `http://localhost:8000`, passphrase
   `Standalone Network ; February 2017`, friendbot
   `http://localhost:8000/friendbot`, and allow HTTP.
2. **Connect Freighter** asks the extension for access and checks its
   network, then `serve.mjs` (`POST /local/stellar/wallet-account`) funds the
   wallet's classic account through friendbot if it is new and deploys an
   account whose only signer is the wallet's address (a delegated signer).
3. **Log in** asks Freighter to sign the login message (`signMessage`,
   SEP-53). **Create proposal** asks it to sign the classic account's auth
   entry (`signAuthEntry`): `serve.mjs` builds the entry's preimage and
   assembles the entry around the signature, as an app's Stellar SDK does.
   One signature completes the proposal, which then executes on chain.

The page loads Freighter's page API from `@stellar/freighter-api` (a root dev
dependency, served as `/vendor/freighter-api.js`). Headless Chromium cannot
load the extension, so `--check` runs this flow against a stand-in with
Freighter's answers that signs with the fixture wallet.

## Stellar with three real signers

The "Stellar, three real signers" section puts one signer of each kind on one
account: an Ed25519 key the page generates with WebCrypto (behind the local
Ed25519 verifier), the passkey of the real-passkey section and the Freighter
wallet of the Freighter section. **Set up the account** creates the passkey or
connects Freighter first if needed, then `serve.mjs` (`POST
/local/stellar/three-signer-account`) deploys the account. The account has no
threshold policy, so all three must sign.

**Run with three signers** logs in all three (one session holding them),
registers the account, creates the proposal with the browser key, approves it
with the passkey, checks that the chain refuses the transaction with two
signatures of three, approves it with Freighter and executes it. The browser
key and the account are kept in localStorage (per fixture, as above) with the
passkey and wallet they were set up for; a different passkey or wallet needs
a new setup. WebCrypto
Ed25519 needs a current browser (Chrome 137, Firefox 129, Safari 17 or later).

## No dependencies of its own

- `index.html` and `app.js` are plain ES modules. They load the clients'
  built bundles (`packages/*/dist`), `@noble/hashes` through an import
  map and Freighter's page API as a script; there is no framework, bundler
  or `package.json` here, so nothing to bump.
- `serve.mjs` uses Node's `http` module. It serves the page, proxies
  `/coordinator/*` to the coordinator (same origin, so no CORS and the
  session cookie works on http), and signs for the fixture keys with packages
  the repository already installs (`viem`, `@stellar/stellar-sdk`) and the
  Stellar client's test helpers, the same ones qualification uses.

## Signing

The fixture keys stay in `serve.mjs`; the page asks it where a real app would
ask a wallet, passkey or key store. Stellar signs as the fixture account's
Ed25519 signer, its passkey and its delegated wallet; EVM as three of the
fixture validator's signers. A browser wallet can log in to EVM ("Log in a
browser wallet"), but it is not a signer of the fixture account, and EVM
approvals are signatures over the raw user operation hash, which wallets do
not produce.

Local use only: `serve.mjs` binds 127.0.0.1 and holds test keys (with
`--remote`, the testnet source key too).
