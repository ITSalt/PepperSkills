# Pepper Orchestrator 0.22.0: closing and ergonomics

18 December 2026. Public preview, tag [`pepper-orchestrator-v0.22.0`](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.22.0).
[Русский](pepper-orchestrator-0.22.0-release.ru.md).

## Why

This is the fourth and last release from the retrospective of a 12-day, 225-package program. The
previous three were [0.19.0](pepper-orchestrator-0.19.0-release.md) (sessions),
[0.20.0](pepper-orchestrator-0.20.0-release.md) (launches and delivery) and
[0.21.0](pepper-orchestrator-0.21.0-release.md) (review and acceptance). This release covers the end
of a program and the daily friction:

- **Rollouts.** The owner rolled several accepted packages out together. Each one still needed its own
  gates and verification, but the stand was deployed after every merge.
- **Owner revisions.** The owner's remarks after a rollout came as documents. Their items were
  tracked by hand, and the status summary was assembled by hand too.
- **Lost improvements.** Non-blocking review findings and assumptions marked "revisit" were not
  collected when the program closed.
- **Limits.** A run that ended on a usage limit or a refusal was restarted with the same model.
- **Friction.** Long decisions needed shell quoting, a paused package had no status of its own, and
  `lock` and `new-wp` errors did not say what was expected.

## What changed

- **Batch delivery.** `deliver --apply --batch WP1,WP2,... --decision D-n`, only by an owner decision.
  - `--check --batch` checks every member first.
  - Every package passes its own gates G1–G10, and merges go in the queue order.
  - The first failure stops the batch, so nothing after it merges.
  - Inside the batch, G5 does not wait for the previous member's verification.
  - The stand is deployed once, on the last merge.
  - The composition (packages, merge SHAs, decision) goes to `release/batch-<date>-<n>.md`.
  - Each package is still verified on its own (`verify <WP> --env test`).
- **Owner revisions.**
  - `revisions import <file> --source ...` turns numbered or bulleted lines into `revisions.md`
    items `V-n`. A `[Screen]` prefix fills the screen.
  - `revisions set V-n --wp --status --class` links an item to a package and changes it.
  - `revisions summary [--json]` prints the status table for the owner.
- **Backlog at close.**
  - `close --check` lists the candidates: the "Non-blockers (backlog)" sections of review reports,
    assumptions marked "revisit" and open revision items.
  - `close --apply` carries them to `backlog.md`, without duplicates.
- **In flight.** `orch.py inflight` prints the in-flight and waiting part of a handoff without
  writing a file. `resume` uses it when there is no `handoff.md`.
- **Fallback models.** With `models.fallback: {opus: [sonnet]}`, a run that ends on a limit, an
  overload or a refusal gets a `fallback` action from `next --json`, with the next model and a
  ready launch command. Other failures never fall back.
- **Analysts and a critic, customer questions.**
  - The plan mode describes N analyst subagents plus a critic that uses another model.
  - `customer-questions.md` (template) keeps questions with options and a default.
  - `decide D "<answer>" --question CQ-n` records the answer and fills the row.
- **Ergonomics.**
  - `decide --file <path>` takes long decisions without shell quoting.
  - The `HOLD (<reason>)` status marks a package the owner pauses.
  - `lock` suggests the closest shared path or resource, and `new-wp` shows a slug example.
  - A refused `decide` no longer uses up an ID.

## Validation

Offline, on Linux (Python 3.12, this tree), `scripts/check.sh` with the build requirements:

| Suite | Result |
|---|---|
| `selftest.py` | PASS. New `test_deliver_batch`: a decision is required, a batch of one is refused, the stand is deferred to the last member, the record holds the merge SHAs, a failing first member stops the batch. New `test_owner_revisions_backlog_and_ergonomics`: revision import, set and summary; backlog candidates without duplicates; `inflight`; `HOLD`; `decide --file`; `decide --question`; `lock` and `new-wp` errors |
| `autonomy_selftest.py` | 73 tests OK. New: the fallback action after a usage limit, none after an ordinary failure |
| `runtime_selftest.py`, `reliability_selftest.py` and the other orchestrator self-tests, sync checks, private traces, package build | pass |

CI on the pull request covers Linux, macOS and Windows.

**Not run live:** a batch rollout against a real repository and stand, and an owner revision document
from a real program. The tests use a `gh` stub and written documents. The release remains a preview.

## Published assets

Hashes are listed in `SHA256SUMS` on the [release page](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.22.0). Builds are deterministic: `bash scripts/build-plugins.sh pepper-orchestrator` on the tagged tree reproduces them.
