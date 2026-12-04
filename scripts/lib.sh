# Shared by the scripts: sourced, not run.

# The Postgres every test, smoke and qualification script runs: the major
# version the AWS stack deploys (guardian-workflows terraform/modules/postgres
# engine_version), pinned by digest like the other images the scripts use.
POSTGRES_IMAGE="postgres:17@sha256:97fb53376be3e4fb1a8a61421daa69dcc3bf2fa39bda3259f5245f9a455af1a9"
export POSTGRES_IMAGE

# A local [patch] of guardian-commons (CONTRIBUTING.md, Changing shared code)
# changes what every cargo build here compiles: say so, once per script.
if grep -qs 'guardian-commons' "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/.cargo/config.toml"; then
  echo "note: .cargo/config.toml patches guardian-commons; this run builds the local checkout, not COMMONS_REF" >&2
fi

# Fails the script with a message when a wait loop ran out: the loops above
# their call retry a check and fall through when it never passes.
# Usage: <check> || waited_in_vain "<what did not come up>"
waited_in_vain() {
  echo "$1" >&2
  exit 1
}
