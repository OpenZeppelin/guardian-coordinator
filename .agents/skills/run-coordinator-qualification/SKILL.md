---
name: run-coordinator-qualification
description: Run or extend the coordinator's qualification of the shipped image through the TypeScript clients (deterministic on local Stellar and Anvil, live on a Sepolia fork and Stellar testnet). Use when asked to qualify the coordinator, check a build end to end against the image, add a qualification scenario, or read a coordinator run-result.json.
---

# Coordinator qualification

Follow the shared `qualification` skill in guardian-commons
(`../guardian-commons/.agents/skills/qualification/SKILL.md`) and
`docs/QUALIFICATION.md` here. Coordinator specifics:

- Scenarios: `qualification/manifest/scenarios.toml`; actions:
  `qualification/driver/src/actions/{server,stellar,evm}.ts`, registered in
  `qualification/driver/src/driver.spec.ts`.
- Profiles: `qualification/stack/run.sh --profile deterministic` (no secrets);
  `--profile live --network evm-sepolia-fork` (public Sepolia RPC, override
  with `EVM_SEPOLIA_RPC_URL`); `--profile live --network stellar-testnet` with
  `STELLAR_TESTNET_SOURCE_SECRET` from
  `stellar keys generate qual --network testnet --fund`.
- Results land in `qualification/stack/runs/<run-id>/`; the server log there is
  redacted.
- Stellar scenarios read the `STELLAR_LOCAL_*` fixture variables on both
  Stellar networks (run.sh maps the testnet fixture onto them). EVM scenarios
  read `EVM_LOCAL_*` on Anvil and `QUAL_EVM_RPC_URL` on the fork.
