# Releasing

How the image and the TypeScript clients are built, published and released,
and the repository secrets that takes. What a deployment relies on in the
image is in `OPERATING.md`, The image.

## Images

`.github/workflows/image.yml` builds, smoke-tests (`scripts/test-image.sh`)
and publishes `ghcr.io/openzeppelin/guardian-coordinator` on every push to
`main` and every `v*` tag. Each published digest carries a signed
build-provenance attestation, plus BuildKit's SBOM and full provenance; the
smoke test runs against the pushed digest before the attestation, so an image
that did not pass is never attested.

| Ref | Tags |
|---|---|
| a push to `main` | `sha-<full commit>`, `main` |
| a `vX.Y.Z` tag | `vX.Y.Z`, `sha-<full commit>`, `latest` |

Release images wait for approval in the GitHub environment `release`, which
the npm publish shares; images from `main` are not gated.

## A release

1. Move the `Unreleased` entries of `CHANGELOG.md` under the new version.
   Mark every entry that needs a deployment to change before the new image
   runs (a new required setting, secret or permission): "Requires a
   configuration change" and what it is.
2. Set the workspace version in `Cargo.toml` (which `/status` reports).
3. Tag that commit on `main` `vX.Y.Z` and push the tag. `image.yml` checks
   that the tag is on `main` and matches `Cargo.toml`, publishes and attests
   the image, and creates the GitHub release with the image digest and the
   pinned guardian-commons commit.
4. The same tag starts `publish-npm.yml` (Clients, below).

Protect `v*` tags with a tag ruleset (who may create them, no updates or
deletions), and give the `release` environment required reviewers: both
workflows trust it.

## Variants

Pushes and tags build the image with every family. A variant with only some
families is built by running `image.yml` by hand with `families` (for example
`stellar`), from `main` or a release tag. It is smoke-tested, attested like
any other image, and tagged with its families as a suffix: `v1.2.0-stellar`,
`main-stellar`, `sha-<commit>-stellar`.

- A variant never takes `latest`, and a release variant is built once: a
  second run for the same tag and families is refused.
- The run's summary gives the digest.
- The GitHub release names only the image with every family, and
  qualification (`QUALIFICATION.md`) runs against that image, not against
  variants.
- A hand run that names every family is skipped: pushes publish that image.
- Start one hand run per ref at a time: GitHub keeps one queued run per ref
  and cancels an older queued one.
- Update tooling may read `v1.2.0-stellar` as a semver prerelease; pin
  variants by digest.

`FAMILIES=stellar scripts/test-image.sh` builds and checks a variant locally.
Whether a family gets its own release line (its own tags and cadence) is not
decided yet.

Upgrading from an image built before families were optional: a configuration
file that lists no network now stops startup. Stop serving the family
instead.

## Clients

`publish-npm.yml` publishes each TypeScript client whose `package.json`
version is not on npm yet, with provenance through npm trusted publishing.
The clients keep their own versions: bump a client's version to release it.
A `v*` tag runs it for every client; a manual run publishes the selected
clients and is a dry run by default. A build job tests and packs with no
credentials; only the publish job, in the `release` environment, can publish.

## Repository secrets

| Secret | Where | What and how to rotate |
|---|---|---|
| `STELLAR_TESTNET_SOURCE_SECRET` | repository secret | A funded Stellar testnet key for the live qualification and the testnet workflow: `stellar keys generate <name> --network testnet --fund`, then `stellar keys secret <name> \| gh secret set STELLAR_TESTNET_SOURCE_SECRET`. Refund it with `stellar keys fund <name> --network testnet` |
| `NPM_TOKEN` | `release` environment, for a package's first publish only | A granular token from an account that may publish under `@openzeppelin`, with read and write access to the whole scope (a token limited to packages cannot create one) and "bypass two-factor authentication" on (otherwise CI fails with `EOTP`). Write tokens expire (at most 90 days). Delete the secret and revoke the token once every package has its trusted publisher |
| `ROLE_FOR_OIDC`, `ROLE_TO_ASSUME` | repository secrets | The two AWS roles `stg.yml` assumes (Deploying OpenZeppelin's staging, below). Full role ARNs (`arn:aws:iam::<account>:role/<name>`), not credentials: the job authenticates with GitHub OIDC. They change only when the infrastructure recreates the roles. |

The workflows hold no other credential: image publishing, attestation and
the AWS deploy use the job's `GITHUB_TOKEN` and OIDC.

## Deploying OpenZeppelin's staging

`stg.yml` rolls an image out to OpenZeppelin's staging deployment (the
coordinator's testnet). It builds nothing: it takes an image `image.yml`
published, verifies its provenance attestation and that its commit is on
`main`, copies it into the deployment's registry and updates the service.

- After every image `image.yml` publishes from `main`. Until the two
  repository secrets exist, such a run does nothing. It only moves staging
  forward: when its commit is not newer than the one staging serves (an
  older build re-run, builds finishing out of order), it deploys nothing.
- By hand: run it on `main` with a version, `sha-<full commit>` or a release
  (`v1.2.3`). Without a version it takes `main`'s newest commit.
- To roll back, run it with the previous version.

A release that needs a deployment to change first (`CHANGELOG.md`: "Requires
a configuration change") is deployed after that change is applied to the
infrastructure.
