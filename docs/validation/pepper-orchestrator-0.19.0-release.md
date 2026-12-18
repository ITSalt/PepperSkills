# Pepper Orchestrator 0.19.0: short sessions, explicit role models, registered external runs

18 December 2026. Public preview, tag [`pepper-orchestrator-v0.19.0`](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.19.0).
[Русский](pepper-orchestrator-0.19.0-release.ru.md).

## Why

A 12-day program (225 work packages, 177 merges) ran on 0.16-0.18.1 with a Claude Code
coordinator. Its retrospective found that cost and failures came from sessions, not from reviews:

- one coordinator session lived for seven days and went through about 50 context compactions,
  re-reading its context after every pause while it waited for executors;
- up to 14 sessions were alive at once, and subagents silently inherited the coordinator's Opus;
- the coordinator started `codex exec` and `claude -p` through its own wrappers that the plugin
  did not see: an executor's question went unnoticed, a dead process looked like a running one, and
  `pkill -f` once killed the coordinator's own shell;
- reviews returned packages for improvements as often as for real defects.

## What changed

- **Coordinator handoff.** `orch.py handoff` writes `orchestration/handoff.md`: runs in flight
  (role, round, CLI, model, PID, age), what waits for review, delivery, verification, answers or
  the owner, the next step and the latest journal lines. `resume` reads it first and reconciles it
  with reality. `next --json` returns `coordinator_rotation`, advised after `rotate_compactions`
  compactions (counted by a new PostCompact hook in `orchestration/settings/orchestrator.json`),
  `rotate_idle_minutes` without a journal line, or at a quiet point after a compaction.
- **Executor sessions.** For a revision, `next --json` gives `session: resume` with the previous
  session ID while that round ended within `executor_resume_minutes` (default 60), otherwise
  `fresh` with `orch.py brief <WP> --round N` (package, findings, last head, changed files).
  `autonomy launch --session auto|resume|fresh` follows it: Codex `thread/resume`, Claude `--resume`.
- **Reviews.** Every round is a new session: the instructions forbid continuing a reviewer
  subagent, and `register-run --role review` refuses a session ID that already reviewed the package.
  Every finding is a blocker (regression against the base, unmet acceptance criterion,
  permissions, money, migration, data) or a non-blocker for the backlog; REVISE only with a
  blocker of this PR; later rounds start with the status of previous findings.
- **One live-session limit.** `session_policy.max_live` (default 8) counts executing packages,
  running reviews and declared subagents (`autonomy subagent-start|end`, two-hour TTL). Over it,
  dispatch and reviews wait with a reason; `next --json` reports `live_sessions`.
- **Explicit subagent models.** `orch.yaml` `roles` (scout, analyst, verifier: `sonnet`; reviewer,
  critic: `opus` + `high` by default), validated by `lint`, printed by `orch.py roles`, passed by the
  plan, review and verify modes on every call. `orchestrator-scout` moves from Opus to Sonnet;
  `orchestrator-verifier` gets Sonnet.
- **External runs.** `autonomy register-run` records a process the coordinator started itself:
  PID with its start identity, CLI, model, effort, round and result file. `next --json` reports
  `answer_question`, `dead_without_result`, `review_result`, `review_completed` and stalls;
  `autonomy ack` marks a result handled until the file changes, across restarts; `autonomy stop`
  signals only the recorded identity (SIGTERM, then SIGKILL after `--grace`) and refuses a reused
  PID. The instructions forbid stopping processes by a name pattern.
- **Cheaper waiting.** `autonomy enable --min-wake-seconds N` sets a hard floor between wakeups.
  The watcher writes a tick only over the exact state it read, so a consume or a self-check record
  that lands during slow observations is never overwritten. The instructions limit waiting
  wakeups to every 20-30 minutes.

All new `orch.yaml` keys are optional; `sessions.json` v2 gains fields without a format change.

## Validation

Offline, on Linux (Python 3.12, this tree), `scripts/check.sh` with the build requirements:

| Suite | Result |
|---|---|
| `autonomy_selftest.py` | 70 tests OK, including 9 session-economy tests (external run question/ack/change, dead run, stop by identity, review round session, live limit, resume window, warm Claude worker, rotation/handoff/brief, roles and hook) and 10 watcher concurrency tests ported from the program's own notifier |
| `selftest.py` | PASS (orchestrator settings golden file updated for the PostCompact hook) |
| `runtime`, `reliability`, `continuation`, `research`, `owner` self-tests | OK |
| sync of modes, skill versions, manifests and metadata; private traces; `SKILL.md` size; other plugins' suites | pass |

A command-line smoke on a disposable Claude workspace ran: `register-run` of a live process,
`next --json` (waiting, then `answer_question` after a `QUESTION` result), `ack`, a second round,
`autonomy stop` (SIGTERM to the recorded group, exit -15), `subagent-start`, `roles`, `handoff`,
`brief`, and `lint` of valid and invalid `session_policy` / `roles` keys.

CI on the pull request covers Linux, macOS and Windows.

**Not run live:** a model-driven program with a real coordinator rotation, real `codex exec` and
`claude -p` executors, and a real Claude `--resume` of an executor session. These paths are covered
by the offline suites with recorded processes and stubbed CLIs. The release remains a preview.

## Published assets

Hashes are listed in `SHA256SUMS` on the [release page](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.19.0). Builds are deterministic: `bash scripts/build-plugins.sh pepper-orchestrator` on the tagged tree reproduces them.
