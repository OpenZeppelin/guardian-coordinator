#!/usr/bin/env bash
# Model-check SessionAuth.tla: the correct design must pass every invariant,
# and every broken variant must fail the invariant it is meant to break.
set -euo pipefail

dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
jar="${TLA2TOOLS_JAR:-$HOME/.cache/guardian-tla/tla2tools-1.7.4.jar}"
command -v java >/dev/null || { echo "java not found (brew install openjdk)"; exit 2; }
[[ -f "$jar" ]] || { echo "tla2tools not found at $jar (set TLA2TOOLS_JAR)"; exit 2; }

work="$(mktemp -d "${TMPDIR:-/tmp}/session-auth-tlc.XXXXXX")"
trap 'rm -rf "$work"' EXIT

invariants="TypeOK NoStaleCommit JoinedSignersKept RefusedJoinKeepsChallenge SignerLimit ReplacedTokensDead"

run() {
  local mutation="$1" cell="$work/$1"
  mkdir -p "$cell"
  cp "$dir/SessionAuth.tla" "$cell/"
  printf -- '---- MODULE MC ----\nEXTENDS SessionAuth, TLC\n====\n' > "$cell/MC.tla"
  printf 'CONSTANTS\n    Joiners = {j1, j2}\n    MaxSigners = 2\n    Mutation = "%s"\nSPECIFICATION Spec\nCHECK_DEADLOCK FALSE\nINVARIANT %s\n' \
    "$mutation" "$invariants" > "$cell/MC.cfg"
  (cd "$cell" && java -XX:+UseParallelGC -cp "$jar" tlc2.TLC -workers auto -cleanup \
    -metadir "$cell/states" -config MC.cfg MC.tla < /dev/null) > "$cell/out" 2>&1 || true
  if grep -q "Model checking completed. No error has been found." "$cell/out"; then
    echo PASS
  else
    grep -m1 -oE "Invariant [A-Za-z]+ is violated" "$cell/out" | awk '{print "FAIL:" $2}' || echo ERROR
  fi
}

status=0
while read -r mutation expected; do
  [[ -z "$mutation" || "$mutation" == \#* ]] && continue
  actual="$(run "$mutation")"
  if [[ "$actual" == "$expected" ]]; then
    printf '%-20s %s\n' "$mutation" "$actual"
  else
    printf '%-20s %s (expected %s)\n' "$mutation" "$actual" "$expected"
    status=1
  fi
done < "$dir/expected.txt"
exit "$status"
