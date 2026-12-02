#!/usr/bin/env bash
# Model-check ProposalLifecycle.tla: first that the code still has what the
# model relies on (anchors.txt), then that the correct design passes every
# invariant and every broken variant fails the invariant it is meant to break.
# KEEP_TLC_OUTPUT=<dir> keeps each run's TLC output as <dir>/<variant>-<family>.out.
set -euo pipefail

dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$dir/../.." && pwd)"
jar="${TLA2TOOLS_JAR:-$HOME/.cache/guardian-tla/tla2tools-1.7.4.jar}"

# Fields are separated by '|', so an anchor cannot contain one.
occurrences() { # where, string: total occurrences. "crates/*/src" means every
  # Rust source file of every crate; anything else is one file.
  if [[ "$1" == "crates/*/src" ]]; then
    { find "$root/crates" -path '*/src/*' -name '*.rs' -exec grep -ohF -- "$2" {} + || true; } | wc -l | tr -d ' '
  else
    { grep -oF -- "$2" "$root/$1" || true; } | wc -l | tr -d ' '
  fi
}

status=0
while IFS='|' read -r kind a b c; do
  [[ -z "$kind" || "$kind" == \#* ]] && continue
  case "$kind" in
    count)
      found="$(occurrences "$a" "$b")"
      if [[ "$found" != "$c" ]]; then
        printf 'anchor changed: "%s" occurs %s times in %s, the model expects %s\n' "$b" "$found" "$a" "$c"
        status=1
      fi ;;
    order)
      first="$(grep -nF -- "$b" "$root/$a" | head -1 | cut -d: -f1)"
      second="$(grep -nF -- "$c" "$root/$a" | head -1 | cut -d: -f1)"
      if [[ -z "$first" || -z "$second" || "$first" -ge "$second" ]]; then
        printf 'anchor order changed in %s: "%s" must come before "%s"\n' "$a" "$b" "$c"
        status=1
      fi ;;
    *) printf 'unknown anchor kind: %s\n' "$kind"; status=1 ;;
  esac
done < "$dir/anchors.txt"
if [[ "$status" -ne 0 ]]; then
  echo "The code no longer matches the model; see models/proposal-lifecycle/README.md."
  exit 1
fi

command -v java >/dev/null || { echo "java not found (brew install openjdk)"; exit 2; }
[[ -f "$jar" ]] || { echo "tla2tools not found at $jar (set TLA2TOOLS_JAR)"; exit 2; }
if [[ -n "${KEEP_TLC_OUTPUT:-}" ]]; then mkdir -p "$KEEP_TLC_OUTPUT"; fi

work="$(mktemp -d "${TMPDIR:-/tmp}/proposal-lifecycle-tlc.XXXXXX")"
trap 'rm -rf "$work"' EXIT

invariants="TypeOK SignatureOnCheckedInstance NoLostApproval DeletionNeedsEvidence CapHolds NoMutationWhilePaused"

run() {
  local mutation="$1" family="$2" cell="$work/$1-$2"
  mkdir -p "$cell"
  cp "$dir/ProposalLifecycle.tla" "$cell/"
  # Creates and proposal ids are interchangeable: symmetry cuts the states.
  printf -- '---- MODULE MC ----\nEXTENDS ProposalLifecycle, TLC\nSym == Permutations(Creates) \\cup Permutations(Pids)\n====\n' > "$cell/MC.tla"
  printf 'CONSTANTS\n    Pids = {p1, p2}\n    Creates = {c1, c2, c3}\n    Cap = 1\n    Family = "%s"\n    Mutation = "%s"\nSYMMETRY Sym\nSPECIFICATION Spec\nCHECK_DEADLOCK FALSE\nINVARIANT %s\n' \
    "$family" "$mutation" "$invariants" > "$cell/MC.cfg"
  (cd "$cell" && java -XX:+UseParallelGC -cp "$jar" tlc2.TLC -workers auto -cleanup \
    -metadir "$cell/states" -config MC.cfg MC.tla < /dev/null) > "$cell/out" 2>&1 || true
  if [[ -n "${KEEP_TLC_OUTPUT:-}" ]]; then cp "$cell/out" "$KEEP_TLC_OUTPUT/$mutation-$family.out"; fi
  if grep -q "Model checking completed. No error has been found." "$cell/out"; then
    echo PASS
  else
    grep -m1 -oE "Invariant [A-Za-z]+ is violated" "$cell/out" | awk '{print "FAIL:" $2}' || echo ERROR
  fi
}

status=0
while read -r mutation family expected; do
  [[ -z "$mutation" || "$mutation" == \#* ]] && continue
  actual="$(run "$mutation" "$family")"
  if [[ "$actual" == "$expected" ]]; then
    printf '%-18s %-8s %s\n' "$mutation" "$family" "$actual"
  else
    printf '%-18s %-8s %s (expected %s)\n' "$mutation" "$family" "$actual" "$expected"
    status=1
  fi
done < "$dir/expected.txt"
exit "$status"
