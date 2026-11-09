# Quickstart: validating WebAuthn signers

```bash
cargo test -p coordinator-stellar --test vectors   # 50 offline WebAuthn cases, the crosscheck, the coverage test
scripts/test-postgres.sh                           # passkey session join against Postgres
scripts/test-stellar-local.sh                      # fixture read-back; recorded verifier probes (#3114 twice, one positive control)
scripts/test-e2e.sh                                # passkey sign-in, create, approve, refusal classes, execution
```

`scripts/stellar-local.sh` deploys the passkey account fixture (an Ed25519
signer, a passkey signer, an `unsupported` signer and a threshold policy of 2),
funds it through the native asset contract, funds a test source account, and
writes `STELLAR_LOCAL_PASSKEY_ACCOUNT` and `STELLAR_LOCAL_SOURCE_SECRET` to
`target/stellar-local.env`.

Done means:
- `NOT_RUN` in `crates/stellar/tests/vectors.rs` has no `signin/webauthn-`,
  `signatures/webauthn-`, `signin/session-join-second-signer`,
  `live/onchain-verifier-crosscheck` or `live/local-webauthn-proof-refused-on-chain`
  entry;
- `every_case_runs_or_is_listed_as_not_run` passes;
- the execution test submits a transaction carrying an Ed25519 and a passkey
  signature, and the network accepts it.
