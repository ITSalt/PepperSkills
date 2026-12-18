# Pepper Orchestrator 0.20.0: Claude Code coordinator launches, delivery diagnostics, cleanup

18 December 2026. Public preview, tag [`pepper-orchestrator-v0.20.0`](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.20.0).
[Русский](pepper-orchestrator-0.20.0-release.ru.md).

## Why

Second release from the retrospective of a 12-day, 225-package program with a Claude Code
coordinator ([0.19.0](pepper-orchestrator-0.19.0-release.md) made sessions short and registered
external runs). The remaining gaps were in launching and delivery:

- the Claude Code coordinator could not use `autonomy launch` / `autonomy review` at all and drove
  `codex exec` / `claude -p` through its own wrappers;
- a coordinator session of one client ran a program configured for the other;
- `--after-failure D-n` became the normal way to merge into an integration branch (92% of merges);
- 28 merges were refused on `mergeable: UNKNOWN`, a value GitHub reports while it is still
  computing;
- worktrees and review clones filled the disk;
- a red gate said what was wrong but not which command to run next.

## What changed

- **Claude Code coordinator launches.** `autonomy configure-local` records the owner-approved worker
  CLIs in `orch.yaml` `claude:`. `next --json` then offers `launch`. `autonomy launch` and
  `autonomy review` keep the reservation, locks, prepared worktree or disposable review clone,
  journal and status of a Codex coordinator, and start `codex exec` (reviews read-only) or
  `claude -p` (reviews without edit tools). The worker runs in its own process group under a
  wrapper that writes `exit.json` when the CLI ends. The first line of the result carries the
  verdict, so the run resolves as an external run: `answer_question`, `dead_without_result`,
  `review_result`, `review_completed`, `ack`, and `stop` by identity. `claude -p` workers keep
  their session for a warm revision.
- **Client check.** `lint` warns first and `next --json` reports `client_check` when the session's
  client differs from `orch.yaml`; `resume` stops and asks for `client switch`. `lint` also warns
  when a header model differs from the recorded launch and when a Specification is filled without
  a spec graph.
- **Feature integration.** `delivery set feature-integration on|off --decision D-n`: G5 does not wait
  for the previous `VERIFIED_TEST`, every other gate and the queue order stay, the ledger names the
  decision, and the merged packages are verified as a group.
- **Mergeability.** `mergeable: UNKNOWN` is polled (`ORCH_MERGEABLE_POLLS`, default 5) before G4.
- **Cleanup and disk.**
  - `worktrees --prune [--apply]` removes worktrees of merged packages only when they are clean,
    their HEAD is on the remote branch or the base, and no run is live. It also removes this
    program's stale runtime review clones.
  - `review_clone.sh --cleanup-stale [HOURS]` removes marked review clones older than the limit.
  - `dispatch` and `autonomy launch` refuse below `disk.min_free_gb` (default 2).
  - `close --check` names the cleanup candidates.
- **Delivery diagnostics.** `deliver --check` prints a ready command for every red gate, in order, and
  a summary line; `--json` returns the same.

## Validation

Offline, on Linux (Python 3.12, this tree), `scripts/check.sh` with the build requirements:

| Suite | Result |
|---|---|
| `autonomy_selftest.py` | 72 tests OK, including 2 new Claude-coordinator launch tests: configure, `launch` action, `codex exec` with sandbox and effort, READY result, `claude -p` review in a disposable clone with a REVISE verdict; `claude -p` session ID and `stop` of the wrapper group |
| `selftest.py` | PASS, with new checks: hints and summary of `deliver --check`, `--json`, `UNKNOWN` polled to green, conflict note, feature integration on/off in G5; client and header-model warnings; `worktrees --prune` (clean published removed, dirty and unpublished kept) and the disk floor |
| other orchestrator self-tests, sync checks, private traces, package build | pass |

`review_clone.sh --cleanup-stale` was checked by hand on marked and unmarked directories.

CI on the pull request covers Linux, macOS and Windows.

**Not run live:** a model-driven program in which a Claude Code coordinator launches real
`codex exec` and `claude -p` workers. The launch tests use a stub CLI with the same arguments,
stdin, result file and exit; real CLI flags were taken from their current help. The release
remains a preview.

## Published assets

Hashes are listed in `SHA256SUMS` on the [release page](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.20.0). Builds are deterministic: `bash scripts/build-plugins.sh pepper-orchestrator` on the tagged tree reproduces them.
