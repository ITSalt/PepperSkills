# {{PROGRAM_TITLE}}

Program `{{PROGRAM}}`, run by the single-orchestrator method (pepper-orchestrator).
Created {{DATE}}. Tag in messages and PR titles: `[{{TAG}}]`.

## Where things are

| Path | What |
|------|------|
| `status.md` | the only source of state: waves, work packages, owner queue, journal |
| `PLAN.md` | goals, scope, waves, gates, risks |
| `decisions.md` | decisions D-n, assumptions A-n, research questions Q-n (append-only) |
| `work-packages/` | one file per work package, `_TEMPLATE.md` for new ones |
| `bugs/` | one file per defect found along the way |
| `reports/` | review, live-check and gate reports (created on demand) |
| `release/` | release sheets, runbooks, rollback (created on demand) |
| `orchestration/protocol.md` | session and message protocol for this program |
| `orch.yaml` | modules, sessions, environments, guards |

## Rules in one paragraph

Only the orchestrator session (`{{COORDINATOR}}`) writes here. Module sessions write
code in their own repositories and report through PRs. Merge, stand
deploy, production and its migrations are done by the side named in `delivery` of
`orch.yaml` (confirmed by the owner, D-1; without that block: the owner), always
through the gates. Permission changes are the owner's. Owner actions are ready
one-line commands in the owner queue of `status.md`.


If process observation is denied or a PID is hidden, retain assignments/outbox/slots/locks and request owner recovery. Do not infer exit, relax sandbox/approvals, expose raw App Server RPC or install an unverified MCP host bridge.
