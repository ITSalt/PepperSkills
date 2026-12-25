---
name: pepper-orchestrator
description: Single-orchestrator (hub-and-spoke) method for programs that span several repositories and sessions. One orchestrator session plans, writes work packages, dispatches module sessions, verifies their results and keeps all state in Markdown files; delivery (merge, stand, production) goes to the side the owner confirmed at init, always through gates. Modules can be whole repositories or areas and domains of one repository, run as parallel streams in their own worktrees with locks on shared paths. Start with the init mode, then plan. Modes init, plan, dispatch, review, verify, deliver, release, resume, owner, decide, close, reopen, report. Use when the user asks to plan or run multi-repository work "by the single-orchestrator concept", to create an orchestrator workspace, to resume an orchestrator program, or to show the owner queue. Trigger phrases include "single orchestrator", "hub-and-spoke", "orchestrator workspace", "resume the program", "по концепции единого оркестратора", "единый оркестратор", "спланируй программу", "возобнови оркестратор", "очередь владельца". Do not activate for a single change in a single repository.
metadata:
  version: 0.23.0
---

# Pepper Orchestrator

**Client routing — read first.** Before acting, read the workflow for the current client.

- In Codex, follow the [Codex workflow](references/codex.md) for modes, roles,
  models, transport and recovery.
- In Claude Code, follow the [Claude workflow](references/claude.md) for the
  hard rules, mode table and session instructions. Other hosts use its portability guidance.

For both clients, read [the local runtime contract](references/runtime.md) for
atomic IDs, short state writes and project instruction pairs. Read both CLAUDE.md
and AGENTS.md with applicable nested rules. Only explicitly scoped module WPs may
synchronize their shared blocks under the required locks. Preserve existing client text.
