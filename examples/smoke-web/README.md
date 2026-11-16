# Smoke page

A browser page that drives both TypeScript clients against a local
coordinator: login, registration, create, approve, list, executable bundle,
cancel and logout, for Stellar and EVM. Use it to see a change working in a
browser (cookies, the proxy, the clients' bundles), not as an app.

```bash
scripts/smoke-web.sh            # then open http://127.0.0.1:5174/
scripts/smoke-web.sh --check    # both flows in headless Chromium (CI runs this)
```

The script starts local Stellar and Anvil with their fixture accounts,
Postgres and the coordinator with both families, and `serve.mjs`.

## No dependencies of its own

- `index.html` and `app.js` are plain ES modules. They load the clients'
  built bundles (`packages/*/dist`) and `@noble/hashes` through an import
  map; there is no framework, bundler or `package.json` here, so nothing to
  bump.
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

Local use only: `serve.mjs` binds 127.0.0.1 and holds test keys.
