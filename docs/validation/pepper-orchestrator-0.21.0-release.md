# Pepper Orchestrator 0.21.0: review and acceptance quality

18 December 2026. Public preview, tag [`pepper-orchestrator-v0.21.0`](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.21.0).
[Русский](pepper-orchestrator-0.21.0-release.ru.md).

## Why

This is the third release from the retrospective of a 12-day, 225-package program. The previous two were
[0.19.0](pepper-orchestrator-0.19.0-release.md) (sessions) and
[0.20.0](pepper-orchestrator-0.20.0-release.md) (launches and delivery). This release covers how
packages are written, reviewed and accepted:

- **Lost criterion.** A criterion such as "the screen matches the prototype" got lost on the way from
  the plan to the package, the review and verification. It was later narrowed without anyone saying so.
- **Unfilled reports.** 96 of 232 review reports stayed unfilled templates.
- **Shared ledgers.** Parallel packages edited the same ledgers and generated files, and merges
  had to be redone.
- **Questions.** Most executor questions were about package paths that were too narrow, or about
  forks the package did not settle.

## What changed

- **Acceptance criteria survive the chain.**
  - Package criteria carry their plan IDs (`1. [AC-1] ...`).
  - `dispatch` freezes them in `orchestration/criteria.json`.
  - `lint` refuses a changed or removed criterion unless a decision names `WP-X AC-n`.
  - Review reports list the criteria by ID.
  - With `reference_ui: {decision: D-n}`, a report needs a "Reference / ours" section, and a
    `deviation:` line becomes an owner item.
  - New header rows: Must not rewrite, Conditional paths, Own temporary DB, Base merge commit, Class.
- **`review-finish`.**
  - It checks that the verdict is for this round and that the full SHA is the PR head (via
    `gh`, or `origin/<branch>`).
  - It writes the decision line, copies the reviewer's sections by heading, appends the verbatim
    report and sets REVISE.
  - `accept` refuses a report that still holds template placeholders.
- **Coordinator acceptance.** This applies to package classes the owner allowed in `orch.yaml`.
  - The report lists the commands with exit codes, a directed breakage, and the suites required by
    a map from changed paths.
  - `accept` checks the class, the exit codes and that every suite ran.
  - G1 and G2 are unchanged.
- **Trial merge.** `review-start` runs `git merge-tree --write-tree` of the head into the base, which
  is read-only. A conflict becomes an automatic finding with a base-merge-only note.
- **Ledgers and generated files.**
  - `ledger_paths`: packages write `.orch-ledger/<WP>.md`, and `ledger apply` merges the
    fragments in one commit under the ledger locks.
  - `generated`: the review clone regenerates the files and requires no difference.
- **Paths and questions.**
  - `path_rules` make `lint` suggest closure paths.
  - `scope add --decision` widens a package after an overlap check.
  - `answer --decision` writes the answer that the same session continues from.
  - The package template tells the session to decide a fork by the reference, record an
    assumption and go on.

## Validation

Offline, on Linux (Python 3.12, this tree), `scripts/check.sh` with the build requirements:

| Suite | Result |
|---|---|
| `selftest.py` | PASS. New `test_review_quality`: frozen criteria and a decision that narrows one; path-rule warning; trial-merge conflict; ledger and generated findings; regeneration test in the clone command; `accept` refusing a template report; `review-finish` refusing a SHA that is not the PR head, then REVISE and ACCEPTED rounds; coordinator acceptance (class refused, unchecked suite refused, accepted); `scope add` with overlap; `answer`; `ledger apply` with and without the lock |
| `autonomy_selftest.py`, `runtime_selftest.py`, `reliability_selftest.py` and the other orchestrator self-tests, sync checks, private traces, package build | pass |

CI on the pull request covers Linux, macOS and Windows.

**Not run live:** a program with a model-driven reviewer whose result goes through `review-finish`.
The tests use written result files. The release remains a preview.

## Published assets

Hashes are listed in `SHA256SUMS` on the [release page](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.21.0). Builds are deterministic: `bash scripts/build-plugins.sh pepper-orchestrator` on the tagged tree reproduces them.
