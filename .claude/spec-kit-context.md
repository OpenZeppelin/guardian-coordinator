# Guardian Coordinator Agent Context

Auto-generated from the active feature plan.

**Updated**: 2026-11-09  
**Active Feature**: Stellar Webauthn Signers (`001-stellar-webauthn-signers`)

## Active Technologies

- Rust workspace: crates/core, crates/network-api, one crate per network family (crates/stellar, crates/evm), crates/server
- TypeScript client packages under packages/
- HTTP only; Postgres only

## Project Structure

```text
crates/{core,network-api,stellar,evm,server}
packages/
speckit/features/001-stellar-webauthn-signers
```

## Validation Commands

- `cargo test --workspace`
- `cargo clippy --workspace --all-targets`

## Working Rules

- Keep family-specific cryptography, chain reads and finality in the network crate; shared handlers never branch on the family.
- Propagate server contract changes to the TypeScript client packages and OpenAPI in the same change.
- Prefer targeted validation first, then widen only if blast radius grows.

## Current Constraints

- Constitution v1.0.0: product boundary, network isolation, explicit lifecycles, explicit auth and stable errors, evidence-driven delivery.
- Feature workspaces live under `speckit/features/`.
- Branch creation is manual; scripts only record the suggested feature branch.
- Active plan summary: The Stellar family will accept passkey (WebAuthn) signers for sign-in, session
