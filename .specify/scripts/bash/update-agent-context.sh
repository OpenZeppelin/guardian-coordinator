#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${SCRIPT_DIR}/common.sh"

agent_name="${1:-claude}"
ensure_engine_dirs

feature_key=""
if feature_key="$(resolve_feature_key 2>/dev/null)"; then
  set_active_feature "${feature_key}"
fi

feature_title="No active feature"
plan_file=""
if [ -n "${feature_key}" ]; then
  plan_file="$(feature_dir_from_key "${feature_key}")/plan.md"
  feature_title="$(humanize_feature_key "${feature_key}")"
fi

case "${agent_name}" in
  claude)
    mkdir -p "${ROOT}/.claude"
    target_file="${ROOT}/.claude/spec-kit-context.md"
    ;;
  cursor)
    mkdir -p "${ROOT}/.cursor"
    target_file="${ROOT}/.cursor/spec-kit-context.md"
    ;;
  *)
    mkdir -p "${ROOT}/.specify/agent-context"
    target_file="${ROOT}/.specify/agent-context/${agent_name}.md"
    ;;
esac

active_technologies=$'- Rust workspace: crates/core, crates/network-api, one crate per network family (crates/stellar, crates/evm), crates/server\n- TypeScript client packages under packages/\n- HTTP only; Postgres only'
commands=$'- `cargo test --workspace`\n- `cargo clippy --workspace --all-targets`'
recent_changes=$'- Constitution v1.0.0: product boundary, network isolation, explicit lifecycles, explicit auth and stable errors, evidence-driven delivery.\n- Feature workspaces live under `speckit/features/`.\n- Branch creation is manual; scripts only record the suggested feature branch.'

if [ -n "${plan_file}" ] && [ -f "${plan_file}" ]; then
  summary_line="$(awk 'BEGIN{found=0} /^## Summary/{found=1; next} found && NF {print; exit}' "${plan_file}")"
  if [ -n "${summary_line}" ]; then
    recent_changes+=$'\n- Active plan summary: '"${summary_line}"
  fi
fi

cat > "${target_file}" <<EOF
# Guardian Coordinator Agent Context

Auto-generated from the active feature plan.

**Updated**: $(today_iso)  
**Active Feature**: ${feature_title} (\`${feature_key:-none}\`)

## Active Technologies

${active_technologies}

## Project Structure

\`\`\`text
crates/{core,network-api,stellar,evm,server}
packages/
speckit/features/${feature_key:-[###-feature-name]}
\`\`\`

## Validation Commands

${commands}

## Working Rules

- Keep family-specific cryptography, chain reads and finality in the network crate; shared handlers never branch on the family.
- Propagate server contract changes to the TypeScript client packages and OpenAPI in the same change.
- Prefer targeted validation first, then widen only if blast radius grows.

## Current Constraints

${recent_changes}
EOF

echo "Updated agent context: ${target_file}"
