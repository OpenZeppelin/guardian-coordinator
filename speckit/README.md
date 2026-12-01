# Spec Kit Workflow

Spec Kit artifacts live under `speckit/`; the helper scripts and templates live
under `.specify/`. Both were adapted from Guardian (see `PROVENANCE.md`).

## Layout

```text
speckit/
├── constitution.md
├── README.md
└── features/
    └── NNN-feature-name/
        ├── spec.md
        ├── plan.md
        ├── research.md
        ├── data-model.md
        ├── quickstart.md
        ├── contracts/
        ├── tasks.md
        └── checklists/
```

## Working model

- `speckit/constitution.md` defines the project invariants for feature work.
- `speckit/features/` holds tracked feature artifacts.
- `.specify/state/active-feature` is local runtime state and is not tracked.
- Gate 0 is not a speckit feature: its results are in RFC 0003 section 10.5. Speckit starts
  with the production Stellar feature, whose requirements spec was written as
  speckit input.

## Core commands

```bash
.specify/scripts/bash/create-new-feature.sh --json --short-name stellar-proposal-support "Stellar smart-account multisig proposal coordination"
.specify/scripts/bash/setup-plan.sh --json
.specify/scripts/bash/check-prerequisites.sh --json
.specify/scripts/bash/update-agent-context.sh claude
```

Branch creation is manual; the scripts only suggest a branch name that matches
the feature key.
