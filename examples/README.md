# Examples

Ready-to-run Docker Compose stacks for the coordinator image, one directory
each. Copy one, fill in its `.env`, and adapt it. What every variable means is
in [`docs/CONFIGURATION.md`](../docs/CONFIGURATION.md); the AWS reference
deployment is [`infra/`](../infra) with [`docs/DEPLOY.md`](../docs/DEPLOY.md).

| Directory | Serves | Use it for |
|---|---|---|
| [`stellar/`](./stellar) | Stellar testnet | Developing a Stellar app |
| [`evm/`](./evm) | Sepolia | Developing an EVM app |
| [`all-families/`](./all-families) | Stellar testnet and Sepolia | Developing with both |
| [`scaling/`](./scaling) | both, two replicas behind a proxy | Seeing replicas share one database |
| [`production/`](./production) | both, every production check on | A single-host production deployment, or the shape to copy into your platform |

Also here:

- [`compose.build.yml`](./compose.build.yml): an override that builds the
  image from this repository instead of pulling it.
- [`smoke-web/`](./smoke-web): a browser page that drives both TypeScript
  clients against a local coordinator (`scripts/smoke-web.sh`).

## The image

Every stack runs `COORDINATOR_IMAGE` from its `.env`: a published release
(`ghcr.io/openzeppelin/guardian-coordinator:<tag>`) or a local build. The
development stacks and `scaling/` can build it themselves:

```sh
docker compose -f compose.yml -f ../compose.build.yml up -d --build
```

The released image, and this build by default, has both families compiled
in; a stack serves the families whose network file it sets, so `stellar/` and
`evm/` run the same image as `all-families/`. To build a single-family
variant, set `FAMILIES=stellar` (or `evm`) in `.env` before building; a
variant refuses to start with a network file of a family it lacks.

The build needs [guardian-commons](https://github.com/OpenZeppelin/guardian-commons)
cloned next to this repository, or `GUARDIAN_COMMONS_DIR` set to its absolute
path. `production/` takes only a pinned image.

## Client addresses

Rate limits key on the client address: the rightmost `X-Forwarded-For` entry,
else the connection's address. `scaling/` and `production/` put Caddy in
front, which sets that header. The development stacks publish the
coordinator directly, so every caller from the host shares the address of
Docker's gateway; so does every caller through Docker Desktop's port
forwarding, which hides the client's address.

## Network files

Each stack has its own copy of the network files it serves, mounted into the
container read-only. Edit them in place; JSON has no comments, and an unknown
field stops startup. Every field: [`docs/CONFIGURATION.md`](../docs/CONFIGURATION.md#stellar-networks-file).

`stellar.config.json` serves Stellar testnet through the public SDF RPC. Its
three hashes are the spec's pinned OpenZeppelin builds (stellar-contracts
commit `1e513890`, `examples/multisig-smart-account`), the ones the Accounts
UI deploys on testnet:

| Field | Hash | Meaning |
|---|---|---|
| `account_wasm_hashes` | `1b5f4534...785a` | Smart account code whose rules registration reads in full from storage; other account code still registers, rule ids 0 to 31 |
| `ed25519_verifier_wasm_hashes` | `60e8798d...b477` | Verifier code whose signers are Ed25519 keys |
| `webauthn_verifier_wasm_hashes` | `e63a030d...2b76` | Verifier code whose signers are passkeys |

Adding a release to these lists: [`docs/RUNBOOK.md`](../docs/RUNBOOK.md),
Stellar account code hashes and Stellar verifier code hashes.

`evm.config.json` serves Sepolia through a public RPC with the ERC-4337 v0.7
EntryPoint. Public RPCs are rate limited; use a provider URL for real use.
RPC URLs often carry an API key, so keep files that hold one out of version
control.
