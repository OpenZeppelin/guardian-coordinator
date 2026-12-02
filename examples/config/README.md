# Example network configurations

Starting points for the files `GUARDIAN_STELLAR_CONFIG` and
`GUARDIAN_EVM_CONFIG` name. Copy one, drop `.example` from the name, and edit
it:

```sh
mkdir -p .guardian
cp examples/config/stellar.config.example.json .guardian/stellar.config.json
cp examples/config/evm.config.example.json .guardian/evm.config.json
GUARDIAN_STELLAR_CONFIG=.guardian/stellar.config.json \
GUARDIAN_EVM_CONFIG=.guardian/evm.config.json \
  cargo run -p coordinator-server --bin guardian-coordinator
```

`.guardian/` is ignored by git, because RPC URLs often carry an API key.
JSON has no comments, and unknown fields stop startup; every field is
described in `docs/CONFIGURATION.md`.

| File | Network | Notes |
|---|---|---|
| `stellar.config.example.json` | Stellar testnet, public SDF RPC | The three hashes are the spec's pinned code set (Accounts UI spec Table 7-1: stellar-contracts commit `1e513890`, `examples/multisig-smart-account`), the builds the app's testnet registry deploys and the tests use (`crates/stellar/tests/contracts`). Other account code still registers, rule ids 0 to 31 (docs/RUNBOOK.md, Stellar account code hashes); signers on other verifier builds cannot act until their hash is listed |
| `evm.config.example.json` | Sepolia, a public RPC | The ERC-4337 v0.7 EntryPoint. Public RPCs are rate limited; use a provider URL in production |

A server also needs `GUARDIAN_DEPLOYMENT_ID` and `GUARDIAN_DATABASE_URL`; see
`docs/CONFIGURATION.md` for the rest.
