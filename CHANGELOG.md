# Changelog

## Pepper Orchestrator 0.23.0 — 2026-12-25, public preview

- Review with priorities: findings rated by impact, likelihood and origin on one scale, a policy that decides what is fixed now and what goes to the findings backlog, at most three review rounds counted by the script, and a production gate for deferred critical and high findings. `init` shows every setting and needs the owner's answer; new programs hand delivery to the orchestrator by default (#47).

## Pepper Orchestrator 0.22.1 — 2026-12-25, public preview

- Fixes of eleven reported defects (#64–#67, #72–#78) and the rest of three earlier ones (#44, #48, #53): workers a Claude Code coordinator starts no longer block the next launch and continue after an answered question, launched worktrees get the `.worktreeinclude` files, Russian packages take their shared-path locks, lock queues survive an acquire, and `worktrees --prune`, `close`, `report`, `verify` and deploy commands read their inputs correctly. See the [release report](docs/validation/pepper-orchestrator-0.22.1-release.md) and the [plugin changelog](plugins/pepper-orchestrator/CHANGELOG.md).

## Pepper Orchestrator 0.22.0 — 2026-12-18, public preview

- Closing and ergonomics: owner-approved batch delivery with one stand deploy and per-package verification, owner revision documents as tracked items with a status summary, backlog candidates collected at close, `inflight`, fallback models after limits and refusals, analysts plus a critic in planning, customer questions closed by decisions, `decide --file`, `HOLD` status and clearer `lock` and `new-wp` errors. See [the plugin changelog](plugins/pepper-orchestrator/CHANGELOG.md).

## Pepper Orchestrator 0.21.0 — 2026-12-18, public preview

- Review and acceptance quality: acceptance criteria with plan IDs frozen at dispatch, `review-finish` from the reviewer's result at the PR head, `accept` refusing unfilled reports, coordinator acceptance for owner-allowed classes, a trial merge with the base, shared-ledger fragments with `ledger apply`, generated files proved by regeneration, `scope add`, `answer` and path-closure hints. See the [release report](docs/validation/pepper-orchestrator-0.21.0-release.md) and the [plugin changelog](plugins/pepper-orchestrator/CHANGELOG.md).

## Pepper Orchestrator 0.20.0 — 2026-12-18, public preview

- A Claude Code coordinator launches `codex exec` and `claude -p` executors and reviewers through `autonomy launch` / `autonomy review` after the owner approves the worker CLIs. Also: client check in `lint` and `next`, a named feature-integration delivery policy, polling of `mergeable: UNKNOWN`, `worktrees --prune` and a disk-space floor, and ready next commands in `deliver --check` (`--json`). See the [release report](docs/validation/pepper-orchestrator-0.20.0-release.md) and the [plugin changelog](plugins/pepper-orchestrator/CHANGELOG.md).

## Pepper Orchestrator 0.19.0 — 2026-12-18, public preview

- Short sessions for every role: coordinator handoff (`orch.py handoff`) and rotation advice, executor resume only within an hour of the last round (otherwise a fresh brief), a new session for every review round, one live-session limit across roles, and explicit subagent models (`orch.yaml` `roles`). External `codex exec` / `claude -p` runs are registered, observed and stopped by process identity; review findings are split into blockers and non-blockers. See the [release report](docs/validation/pepper-orchestrator-0.19.0-release.md) and the [plugin changelog](plugins/pepper-orchestrator/CHANGELOG.md).

## Pepper Orchestrator 0.18.1 — 2026-12-07, public preview

- Coalesce AUTONOMY signals for unchanged coordinator work and preserve reminder deadlines across watcher restarts (#62). New actions and observation errors still signal promptly, and due reminders share the independent 30-minute self-check.

## Pepper Orchestrator 0.18.0 — 2026-12-06, public preview

- Coordinate on-demand shared paths and resources, and continue sequential merges after confirmed merge when a test stand is absent.
- Keep complete package IDs and configured branch prefixes, tolerate informational GitHub CLI hints, and document allocator transfer with reserved IDs intact.
- Confirm workspace push policy during setup. Add local research worktrees and opt-in tmux launch for Claude Code.

## Pepper Orchestrator 0.17.0 — 2026-12-06, public preview

- Select any of the 13 orchestration modes directly from the Codex CLI `$pep` picker. The main skill still accepts a mode or a natural-language request.
- Match optional GitHub commit statuses from bot accounts by exact `creator.login`, including its literal `[bot]` suffix, in configuration lint and delivery checks (#59).

## Pepper Orchestrator 0.16.1 — 2026-12-06, public preview

- Keep the portable skill entrypoint within the Codex CLI 8,000-byte plugin prompt limit. Claude Code loads its full workflow from `references/claude.md`.
- Check both packaged entrypoints against the limit during the plugin component tests.

## Pepper Orchestrator 0.16.0 — public preview

- Ask the owner to confirm the full applicable Codex initialization checklist and execution profile.
- Launch independent Codex or Claude CLI implementation and review assignments with an explicit model and reasoning effort. Preserve confirmed full-access profiles across launches.
- Wake the Codex coordinator every 30 minutes for a status report in chat and the program journal.

## pepper-orchestrator 0.15.0 — 2026-11-03, public preview

- Research packages (`Execution: research`) with a frozen contract of at most 8 criteria, two collection waves and a verdict on every criterion. A `partial` verdict hands each unresolved criterion to its owning WP, so dependents continue instead of waiting on an endless collection.
- Proactive control: changed facts wake the coordinator at once, unhandled actions are raised again on the timer, the coordinator's own commits are not facts, and every wakeup is a control tick that ends in a decision. Stall detection (#45) reports idle executors and unrecorded research collections.
- Ordinary local Codex sessions continue a program automatically after a saved owner choice; Claude Code uses `/goal`, `/loop` and `ScheduleWakeup` with measurable conditions and package limits. See the [release report](docs/validation/pepper-orchestrator-0.15.0-release.md) and the [plugin changelog](plugins/pepper-orchestrator/CHANGELOG.md).

## pepper-orchestrator 0.14.0 — 2026-10-31, public preview

- Explicit private-owner launch connects the portable scheduler to its own Codex App Server on Linux/macOS, with typed role-bound tools and fixed coordinator/module threads. Native Codex 0.165.0 is required for this opt-in mode.
- Preserve workspace-write/on-request approvals. Modules perform finite Git preparation inside the sandbox after exact turn-scoped owner grants. Protected code/configuration, native command provenance and safe Git observations fence assignments.
- Live Linux/macOS acceptance covers parallel dispatch, same-thread reuse after squash merge, compaction, pause, recovery across a pending wake-up and negative isolation probes; Claude Code Linux regression also passed.
- Public packaging, hashes and the distinction from the live-tested archive are recorded in the [release report](docs/validation/pepper-orchestrator-0.14.0-release.md). See the [plugin changelog](plugins/pepper-orchestrator/CHANGELOG.md) for details.

## pepper-orchestrator 0.13.0 — 2026-10-30, public preview

- Opt-in local autonomy for Codex CLI and Claude Code: the coordinator itself dispatches READY
  packages to attached idle sessions of a stream (reuse after a verified merge, new branch in the
  same worktree), runs compatible waves in parallel within a slot limit and is woken by a local
  watcher (Codex App Server queue; Claude Code Monitor). Disabled until enabled per program.
- Stable assignment IDs, coordinator generations, atomic reservations, recipient start proof and
  recovery without blind retries or handover. Merge, deploy, permissions and new terminals stay
  with the owner. See the [plugin changelog](plugins/pepper-orchestrator/CHANGELOG.md).

## pepper-orchestrator 0.12.0 — 2026-10-23, public preview

- Fail-closed CI gate: a failure to read checks is never "no checks"; optional provider checks are
  excluded only by exact name, source and owner decision D-n.
- Explicit stand transport (`deploy_test_mode`) checked before merge, merges bound to the reviewed
  head, recoverable delivery phases without blind rollback, `delivery reconcile`.
- Explicit live acceptance (`verify finalize`) before VERIFIED_TEST/PROD.
- Codex CLI deliver/release on the common runtime; a client switch returns delivery to the owner.
- Advisory instruction files, `lock cancel`, planned glob diagnostics, private-template-safe
  reports, full-SHA review clones, one supply per work package.
- Claude Code settings deny `deploy_prod` whenever it is set. See the
  [plugin changelog](plugins/pepper-orchestrator/CHANGELOG.md).

## 0.11.0 — 2026-10-01, public preview

- Dedicated Codex CLI skill, native scout/reviewer/verifier roles, prepared ordinary
  Git worktrees and documented queue/App Server session transport. Keep Claude
  methodology and per-client models; switch clients only after stopping writers.
- Local SQLite ID reservations with idempotent retries, explicit legacy import,
  short process locks and recoverable multi-file state changes.
- Paired CLAUDE.md / AGENTS.md shared blocks preserve existing instructions and
  check expected versions. Numbering locks narrow only after producer migration.
- Windows UTF-8, interpreter selection, CRLF point edits and PowerShell quoting.
  CI exercises concurrency/recovery on three platforms and installs the built
  plugin with native Windows Codex. Interactive account permissions/MCP/PR lifecycle
  remains a separate owner acceptance check. See [Windows guide](plugins/pepper-orchestrator/WINDOWS.md).

## Unreleased — pepper-orchestrator 0.10.0 (preview)

Trusted release: by an explicit owner decision the orchestrator releases batches to production by a
release sheet through gates P1-P7 by facts (`release` mode, `orch.py release --plan/--check/--apply`):
promote of the SHA that passed the stand, prod deploy run, verification, hold and rollback rules, no
database rollback ever. The delivery ledger follows the owner's language and gains prod and rollback
columns. Preview, not yet released.

## Unreleased — pepper-orchestrator 0.9.1 (preview)

Fixes from field reports: UTF-8 output and process text on Windows (#20), no owner escalation item
before a round is reviewed (#21), PR cells take only a URL or a number (#24). Preview, not yet
released.

## Unreleased — pepper-orchestrator 0.11.0 (preview)

Trusted delivery: by an explicit owner decision the orchestrator merges accepted packages and runs
the stand through gates by facts (`deliver` mode, `orch.py accept`, `delivery`, `deliver`, `hold`),
with a ledger of deliveries and a stop at the first failure. Preview, not yet released.

## Unreleased — pepper-orchestrator 0.8.0 (preview)

Plugin defect channel: `report` mode and `orch.py report` (anonymized record, Issue in this
repository after the owner's yes, duplicates commented), an issue form for agent reports,
CODEOWNERS, a merge rule and agent sections in CONTRIBUTING. Also fixes the indentation of the bug
issue form, which GitHub could not parse. Preview, not yet released.

## Unreleased — pepper-orchestrator 0.7.1 (preview)

Windows fix: settings files use the documented Windows form of rule paths (`//c/...`), so
`init`, `settings` and `dispatch` work on Windows again; PowerShell start commands on request.
Preview, not yet released.

## Unreleased — pepper-orchestrator 0.7.0 (preview)

Verification by facts: `verify` mode and `orch.py verify <WP> --env test|prod` (deploy run for the
merge commit, served version, read-only verify commands, report, `VERIFIED_TEST`/`PROD`, defects),
a read-only verifier agent and a live-scenario brief. Preview, not yet released.

## Unreleased — pepper-orchestrator 0.6.0 (preview)

Session permissions: generated settings files for module and orchestrator sessions (narrow allow,
deny for merge, base pushes, releases and production, owner checkpoints, auto mode environment,
cross-session message delivery), the owner's explicit permission mode at init, worktrees without
secrets through `.worktreeinclude`, on-demand locks, and fixes from the first field run. Preview,
not yet released.

## Unreleased — pepper-orchestrator 0.5.0 (preview)

Implementer model and effort per package in start commands, the owner's explicit session-kind
choice at init, cloud environment and prefill links for cloud sessions, escalation after repeated
REVISE rounds. Preview, not yet released.

## Unreleased — pepper-orchestrator 0.4.0 (preview)

Program completion: goal and completion condition in the plan, `close` by facts with a closeout
report, backlog carry-over, archive steps for the owner, `reopen`. Preview, not yet released.

## Unreleased — pepper-orchestrator 0.3.0 (preview)

PR review: `review` mode with a read-only reviewer agent and a disposable clone, automatic findings
from the stream rules and a stale merge-base, a scout agent, and "Typical workflows" in the plugin
README. Preview, not yet released.

## Unreleased — pepper-orchestrator 0.2.1 (preview)

Cloud sessions over one repository: in-repo workspace on `orch/<program>` in a deploy-ignored
directory, cloud-session prompts from `dispatch`, readiness by branches and pull requests, and
`scripts/install-skill.sh` for cloud environment setup scripts. Preview, not yet released.

## Unreleased — pepper-orchestrator 0.2.0 (preview)

Streams in one repository: modules as areas and domains with their own paths, worktree start
commands, locks on shared paths and resources, a merge queue, `dispatch` and `overlap`. 0.1.0
workspaces keep working unchanged. Preview, not yet released.

## Unreleased — pepper-orchestrator 0.1.0 (preview)

New plugin `pepper-orchestrator` (stage 1 core): single-orchestrator method for programs that
span several repositories, with a stdlib-only workspace CLI, English and Russian templates and
Claude Code short commands. The repository scope now admits agent-workflow plugins with a portable
core and client adapters. Preview, not yet released.

## RU Web Compliance 2.2.0 — 2026-09-28

Network observations now retain context without payload values. POST requests
and endpoint names no longer establish form submission or database location.
Reports separate verification from confirmed fixes and use reviewed summaries,
actions, sources and substantive acceptance criteria.
[Validation and release packages](docs/releases/2026-09-28-compliance-2.2.0.md).

## Feedback follow-up — 2026-09-26

Compliance 2.1.0 and listing-only patches Creative Mode 2.0.1 /
Prompt Engineer 2.5.1. Unified uv runtime guidance, added a public legitimate-
interest scaffold and conditional removal/UI guidance, documented Pi, and made
accepted semantic reviews close report actions while preserving machine facts.
Final OpenAI listing limits are now checked offline.
[GitHub release links and validation scope](docs/releases/2026-09-26-feedback.md).
OpenAI marketplace submission and publication remain separate and were not performed.


## 2026-09-26 — repository layout transition

Published Creative Mode 2.0.0, Prompt Engineer 2.5.0 and RU Web Compliance 2.0.0.
[Release links and acceptance record](docs/releases/2026-09-26-transition.md).

| Previous path | Canonical path |
| --- | --- |
| `<name>/anthropic/` | `plugins/<name>/skills/<name>/` |
| `<name>/openai/` | `plugins/<name>/adapters/chat/` |
| `<name>/chat-prompt.md` | `plugins/<name>/adapters/chat/chat-prompt.md` |
| `pepper-prompt-engineer/chat-prompt.template.md` | `plugins/pepper-prompt-engineer/adapters/chat/chat-prompt.template.md` |
| `<name>/anthropic/INSTALL.md` | `docs/installation-and-updates.md`, `docs/installation-and-updates.ru.md` |
| Root `RELEASE-NOTES-v1.4.*.md` | `docs/releases/` |
| `docs/modernization-*.ru.md` | `docs/history/` |

The root skill paths remain as transition symlinks during Phase A. Existing user
installations are not rewritten. See the [installation guide](docs/installation-and-updates.md)
and [Russian transition map](docs/installation-and-updates.ru.md).

Root `.skill` files are frozen previous builds from repository revision
`v1.4.1-1-g4128fe6` (commit `4128fe6`). They are not rebuilt and do not represent
current plugin versions; new archives are built in `dist/<name>/<version>/`.

### Chat compatibility corrections after review

At the transition release, chat bodies matched checkpoint `e2c7d4f` (including whitespace), except the rebuild
command and six deliberately repaired local-reference labels. The full prompts
already had dangling Markdown links with Russian appendix labels at that checkpoint;
these now name the included appendix directly (English in Creative Mode, Russian in
Compliance). The compact Creative Mode names the full-skill reference without adding
its 5 KB appendix. Appendix selection is explicit in templates. Golden hashes and
exact allowed replacements are recorded in `scripts/fixtures/chat-goldens.json`.

Compliance 2.1.0 adds separately recorded, intentional text changes for the
reviewer feedback. The original checkpoint remains the comparison baseline.
