# Before making guardian-coordinator public

What to settle before the repository's visibility changes. Each item says what
was found, where, and what to do. Checked on 2026-11-30 at `1b5fdbb`.

## 1. Secret scan of the history: clean

`gitleaks` 8.21.2 (`--log-opts=--all`, values redacted) over every commit of
both repositories that would go public:

| Repository | Commits | Findings | Verdict |
|---|---|---|---|
| guardian-coordinator | 29 | 212 | All false positives (below) |
| guardian-commons | 9 | 0 | Clean |

The 212 findings in guardian-coordinator:

- 210 in `crates/stellar/tests/vectors/guardian-stellar-test-vectors.json`:
  digests, WebAuthn challenges, public strkeys, ledger keys and one test seed.
  Spec test data, no credentials.
- 1 in `scripts/evm-local.sh`: Anvil's well-known default account key, public
  by design.
- 1 in `scripts/stellar-testnet-fixture.sh`: a testnet contract address.

Also checked by hand: the account ids in `infra/` are AWS's documentation
placeholder (`111122223333`) and AWS's published load balancer log account;
no `.env`, state or key files are tracked; local qualification run logs
(`qualification/stack/runs/`) are gitignored and were never committed.

- [ ] Run the scan again right before the switch, on the final history:
      `docker run --rm -v "$PWD":/repo:ro zricethezav/gitleaks:v8.21.2 git /repo --redact --log-opts=--all`

## 2. Blocker: guardian-commons is private

Nothing builds or tests without it:

- `Cargo.toml`: `guardian-logging`, `guardian-pg-tls`, `guardian-secret`,
  `guardian-storage-encryption` by path (`../guardian-commons`).
- `Dockerfile`: copies those crates from the `commons` build context.
- `infra/`: every module is sourced from commons' `terraform/modules`.
- `qualification/driver`: depends on commons' qualification package.
- CI: every job checks out commons with `GUARDIAN_COMMONS_TOKEN`. Pull
  requests from forks get no secrets, so their CI would fail at that step.

- [ ] Make guardian-commons public at the same time (recommended). Its history
      scanned clean and it carries the same AGPL-3.0 license. Then drop
      `GUARDIAN_COMMONS_TOKEN` from the checkouts so fork PRs run CI.
- [ ] Or publish the crates and packages (crates.io, npm) and keep Terraform
      modules where they are; more release work per change.

## 3. Content copied from the private openzeppelin-accounts-ui repository

These files come from that repository, unchanged, and would become public
with this one:

| File here | Source in `openzeppelin-accounts-ui` | Commit |
|---|---|---|
| `crates/stellar/tests/vectors/guardian-stellar-test-vectors.json` | `docs/specs/guardian-stellar-test-vectors.json` | `afdb83b0` |
| `crates/stellar/tests/contracts/*.wasm` (account, verifiers, policies, factory) | `apps/accounts-ui/contracts/stellar-artifacts/` | `f5411598` |
| `crates/stellar/tests/contracts/nested-transfer.wasm` | `apps/accounts-ui/e2e/stellar/contracts/nested-transfer.wasm` | `9f0d4561` |

The contracts' SHA-256 sums match the spec's Table 7-1 and section 0.2; the
vectors are replaced whole when the Accounts UI team regenerates them.

The requirements spec itself is not copied, but it is quoted and cited by
requirement id in `docs/DESIGN.md`, `docs/contract-changes.md` and
`docs/AGREEMENTS.md`. The RFC and the speckit feature specs, which quoted it
at length, were removed from the tree but remain in git history; rewrite
history before the public switch if they must not be published.

- [ ] Get the Accounts UI team's agreement to publish the vectors and test
      contracts, or wait until their spec repository is public.
- [ ] Confirm quoting the spec in the docs is fine, or trim quotes to
      requirement ids.
- [ ] Decide whether the removed RFC and speckit files may stay in history.

## 4. Internal documents

- `docs/AGREEMENTS.md`: open agreements, recorded risks (for example the login
  message without an origin) and org setup items.
- `docs/DESIGN.md`: principles, architecture, threat model and known
  limitations.

None holds secrets. They show the design reasoning and known limitations,
which is usual for an open project, but they are written as internal notes.

- [ ] Decide per file: keep public, edit, or move to an internal tracker.
      Recorded risks belong in `SECURITY.md` or the RFC's threat model if
      kept.

## 5. CI and workflows

- `image.yml` jobs that publish or dispatch already run only for
  `github.repository_owner == 'OpenZeppelin'`, so forks do not try them.
- The testnet dispatch token lives in the environment
  `guardian-workflows-dispatch`, limited to `main`; secrets are not exposed to
  fork pull requests.
- `docs/DEPLOY.md` and `image.yml` name the private guardian-workflows
  repository and the token's name (not its value).

- [ ] Before the switch: confirm no workflow passes secrets to code from a
      pull request. Only `cla.yml` uses `pull_request_target`, and it never
      checks out or runs the pull request's code.
- [ ] Set the repository variable `SCORECARD_ENABLED=true` at the switch:
      `scorecard.yml` (OpenSSF Scorecard, results to code scanning and the
      public badge API) runs only then.
- [ ] Set branch protection and required reviews on `main`, and turn on
      GitHub secret scanning and push protection.
- [ ] Add a tag ruleset protecting `v*` tags (no updates or deletions),
      create the `release` GitHub environment with required reviewers, and
      register npm trusted publishers for
      `@openzeppelin/guardian-coordinator-stellar-client` and
      `@openzeppelin/guardian-coordinator-evm-client`. Run `publish-npm.yml`
      in dry-run mode before cutting the first `v*` tag.
- [ ] Run the qualification suite and negative controls on the release
      commit (`qualification/stack/run.sh --profile deterministic`,
      `--profile live` on `stellar-testnet` and `evm-sepolia-fork`, and
      `qualification/controls/run.sh` to confirm no control patch went stale).
- [ ] Decide whether naming guardian-workflows in `docs/DEPLOY.md` is fine
      (it reveals only that a private deploy repository exists).

## 6. Commit metadata

- Commits are authored with a personal email address, which becomes public
  with the history.

- [ ] If that is not wanted: set a GitHub noreply address for future commits
      now. Rewriting existing history is possible but changes every commit
      hash; decide before anyone forks.

## 7. Repository hygiene

Present: `LICENSE` (AGPL-3.0-only, matching `Cargo.toml` and the npm
packages), `SECURITY.md`, `CODEOWNERS`.

- [ ] Check `SECURITY.md`'s reporting address and `CODEOWNERS` entries are the
      ones to publish.
- [x] `CONTRIBUTING.md`: setup with guardian-commons next to the checkout,
      tools, checks by change, rules and pull request expectations.
- [x] CLA: `cla.yml`, OpenZeppelin's CLA Assistant as in Guardian.
- [ ] Add the `CLA_SIGS_ACCESS_PAT` secret (read the allowlist, write
      signatures in OpenZeppelin/cla-sigs) before the first outside pull
      request.
- [ ] README: say how to get guardian-commons, once item 2 is settled.
