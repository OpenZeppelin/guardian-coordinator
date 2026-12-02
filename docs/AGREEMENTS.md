# Open agreements

Everything that is built as proposed but still needs someone's agreement before
production, in one place. Wire details are in `docs/contract-changes.md`
(the "Needs agreement" column), and the design they follow in
`docs/DESIGN.md`. The Q numbers are the open questions' ids, kept so older
notes and commits still match. When an item is agreed, record who agreed and
when here, and update its row in `contract-changes.md`.

## With the Accounts UI spec owners

Wire behavior that differs from, or is not covered by, the Stellar requirements
spec. Each is implemented as described; the spec should adopt it or the
coordinator changes.

| Item | Spec | Where |
|---|---|---|
| `409 session_changed` on a verify with a stale session cookie, without replacing the cookie; logout always clears the cookie (Q1) | SESS-6, SESS-11, SESS-16 | contract-changes, Both families |
| List pagination: `limit`, sealed `cursor`, `next_cursor`. Pages count stored rows, expired ones not yet removed included, so a client must read until `next_cursor` is null; a client reading one response, as PROP-22 describes, can miss proposals (Q3) | PROP-22 | contract-changes, Both families |
| Default cap of 100 active proposals per account, and a create at the cap first removing executed and expired proposals | PROP-17 | contract-changes, Both families |
| Registration reads the rules of account code listed in `account_wasm_hashes` from contract storage (rule ids up to 1000, not only 0 to 31); other Wasm accounts register through their views as REG-4 describes; `/status` lists the hashes per network | REG-4, LIM-9, STATUS-4 | contract-changes, Stellar |
| The login message names no web origin: a phished Ed25519 or wallet signature yields a session that can read proposals and cancel its own (recorded risk; passkeys are not affected) | session message format | contract-changes, Stellar |
| `404 not_found` for a path that is no operation (Q13) | ERR-1 | contract-changes, Both families |
| `409 account_settings_conflict` for a registration whose settings differ (Q14) | REG-7 | contract-changes, Both families |
| Hide but keep a proposal whose creation ledger is far above the latest ledger, instead of deleting it (Q15) | LIFE-13 | contract-changes, Stellar |
| The common `session_signer_limit` code instead of `stellar_session_signer_limit` (Q16) | spec error codes | contract-changes, Both families |
| `GET /status` shape (`domains.<family>`), breaking for Guardian clients | STATUS-2 | contract-changes, Both families |
| Delegated create reads the classic account and nonce in a separate call, keeping PROP-19's error order (recorded deviation) | CHAIN-11, Table 6-2 | contract-changes, Stellar |
| Remove EVM's executable threshold check: the bundle returns every collected signature and the snapshot's `threshold`, and clients decide readiness (Q6) | Guardian EVM behavior | contract-changes, EVM |
| `404 proposal_not_found` instead of `403 signer_not_authorized` when a non-member reads, approves or cancels a proposal, so ids cannot be probed | PROP read and approve errors | contract-changes, Both families |
| `409 proposal_payload_conflict` (new code) for a create that names an existing proposal id with another payload; clients check payload against digest before signing | PROP-3 (opaque entry), duplicate create | contract-changes, Both families |
| `stellar_account_code_unsupported` with reason `too_many_rules` for listed account code whose rule ids pass 1000 | REG-3 reasons | contract-changes, Stellar |
| RPC fallback also after an HTTP 4xx (an expired API key's 401 or 403) or a malformed 200 response, not only after transport failures, timeouts, 429, 5xx and JSON-RPC errors. A URL whose calls to one RPC method failed 3 times in a row is tried last for that method for 30 seconds (a failure already seen, so still NET-7's "only after a failure"), and the last URL left is retried once after a 429, 5xx or connection error. A request's reads stay on the URL that answered it (NET-7's SHOULD). No unreadable value is ever treated as an answer (CHAIN-10) | NET-7 | contract-changes, Stellar |

## With leads, security and product

| Item | Where |
|---|---|
| Pause only, keeping `GUARDIAN_ACCOUNT_PAUSED`: pause orders coordinator mutations but does not revoke approvals or prevent on-chain submission (Q2) | DESIGN.md, Operators |
| Repository placement, name and visibility, for this repository and guardian-commons (Q5) | PRE_PUBLIC_CHECKLIST.md |
| When guardian-commons is public: Cargo and Terraform move from the sibling checkout to git sources at `COMMONS_REF` (then `Cargo.lock` records the commit and Dependabot sees the crates). Until then CI and images use the pinned commit, and a local build uses whatever `../guardian-commons` holds (the scripts warn through `scripts/check-commons.sh`) | CONTRIBUTING, guardian-commons README |
| Whether Guardian EVM is used in production, by which clients, before its EVM domain is retired; unknown usage is not evidence of no users (Q10) | Guardian |
| Named owners of the coordinator and of security fixes to code shared with Guardian: maintainers, a second reviewer and an operational owner; each security fix records whether it applies to both products (Q12) | CODEOWNERS |
| External audit before production, and its scope; a required audit result is a launch gate (Q9) | SECURITY.md |
| Quorum reads across RPC providers stay out of scope for v1, keeping the RPC trust assumptions of the threat model (Q11) | DESIGN.md, Threat model |
| Optional: half a day on a paper exercise with a likely next family (for example Solana), recording limitations without changing core for hypothetical needs; not a launch gate (Q4) | ADDING_A_NETWORK.md |
| Release cadence per family: one version for every family (today), or a release line per family (own tags, own changelog, a variant image per release) once families ship on different schedules. Until variants are qualified on their own, prod deploys only the image with every family (Terraform refuses variants there) | docs/DEPLOY.md, Images and families |

## Before anything runs in GitHub or AWS

Decisions or access only the organization can provide.

| Item | Why |
|---|---|
| GitHub Enterprise Cloud for this private repository | Build provenance attestations need it; without them the Image workflow's attest step fails, and so does every deploy (DEPLOY.md, Releases) |
| `GUARDIAN_COMMONS_TOKEN` repository and Dependabot secret | Every CI job checks out guardian-commons |
| `CODEOWNERS` owners | The file still lists the initial owners; confirm who owns this repository |
| A testnet AWS account and the first apply | The Terraform checks that mocked tests cannot settle; deploys run from guardian-workflows (`coordinator/README.md`) |
| guardian-workflows secrets and settings: `GUARDIAN_REPOS_TOKEN` (read coordinator, commons, attestations, GHCR package), the OIDC subject template, GitHub environments `coordinator-<env>` and `coordinator-<env>-plan` | Every deploy and the drift check |
| `GUARDIAN_WORKFLOWS_DISPATCH_TOKEN` as a secret of this repository's environment `guardian-workflows-dispatch` (limited to `main`): a GitHub App installed only on guardian-workflows | Testnet follows `main`; without it testnet is deployed by hand |
| Tag protection for `v*` and the prod GitHub environment allowing only those tags | Prod deploys only from release tags (DEPLOY.md, Releases) |
| Codecov: the Codecov app on this repository and the `CODECOV_TOKEN` secret | `ci.yml` uploads coverage from pushes to `main` (report only; a missing token does not fail CI) |
| `CLA_SIGS_ACCESS_PAT` secret (OpenZeppelin/cla-sigs: read the allowlist, write signatures), and the repository variable `SCORECARD_ENABLED=true` once public | `cla.yml` checks every pull request's author; `scorecard.yml` runs only when the variable is set |
| npm: the `@openzeppelin` scope's trusted publisher entries for `@openzeppelin/guardian-coordinator-stellar-client` and `-evm-client` (this repository, `publish-npm.yml`, environment `release`), and the GitHub environment `release` with required reviewers, which also gates release images | `publish-npm.yml` publishes with OIDC and provenance, no token; npm gives provenance only for public repositories, so real publishes wait for the public switch |
