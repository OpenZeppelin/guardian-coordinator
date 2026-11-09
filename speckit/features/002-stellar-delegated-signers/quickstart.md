# Quickstart: validating delegated signers

```bash
cargo test -p coordinator-stellar --test vectors   # the 58 delegated cases and the coverage test
scripts/test-postgres.sh                           # delegated session joins against Postgres
scripts/test-stellar-local.sh                      # fixture read-back
scripts/test-e2e.sh                                # wallet sign-in, register, create, approve, refusals, AS-8/AS-9 execution, AS-14
```

Done means:
- `NOT_RUN` in `crates/stellar/tests/vectors.rs` has no `signin/delegated-`,
  `signatures/delegated-`, `classic_accounts/`, delegated session-join or
  `live/nonce-consumed-classic-account` entry;
- the AS-8 and AS-9 transactions execute on the local network, and the AS-8
  submission without the delegated entry fails;
- feature 001's allowlist tests still pass next to the genuine AS-14 case.
