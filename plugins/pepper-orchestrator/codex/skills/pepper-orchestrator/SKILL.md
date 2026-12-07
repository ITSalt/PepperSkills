---
name: pepper-orchestrator
description: Coordinate local Codex and Claude CLI workers with explicit automatic or manual continuation, work packages, independent review and verification, and the owner queue across repositories or Git worktrees. Keep state in files; preserve Claude programs and project instructions.
metadata:
  version: 0.18.1
---

# Pepper Orchestrator for Codex CLI

Read [the Codex workflow](../../../skills/pepper-orchestrator/references/codex.md)
before acting. Its launch, role and messaging rules apply to Codex. The common
program methodology remains the same: only the orchestrator writes program state,
only module sessions write module code. Irreversible actions default to owner items;
the coordinator may deliver only through the shared CLI under explicit D-n delegation.

Use the bundled common CLI at `../../../skills/pepper-orchestrator/scripts/orch.py`.
In an installed archive the build supplies the same scripts, templates and
references inside this skill directory; no separate editable core exists.

Research packages, partial acceptance, stalled work and the control tick follow the shared
[research contract](../../../skills/pepper-orchestrator/references/research.md): every wakeup ends in a decision.

Modes: `init`, `plan`, `dispatch`, `review`, `verify`, `resume`, `owner`, `decide`,
`close`, `reopen`, `report`, `deliver`, `release`. Select the mode from the user's intent or arguments.
For `init`, ask and confirm all applicable questions in the
[Codex initialization checklist](../../../skills/pepper-orchestrator/references/codex-init.md)
before running the command. Follow the Codex workflow for automatic dispatch,
observation and recovery, including the 30-minute self-check.
Missing `client`
in existing programs means Claude: use explicit sequential client switching.

Use the selected provider's models and launch options. In autonomous mode
the coordinator starts approved CLI workers directly. Native subagents are
available for scoped research and verification. Read both CLAUDE.md and AGENTS.md, including actual case
variants and nested rules. Never edit another module's files or resolve conflicting
project instructions silently.
