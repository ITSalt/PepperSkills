# Pepper Orchestrator 0.23.0: review with priorities

25 December 2026. Public preview, tag [`pepper-orchestrator-v0.23.0`](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.23.0).
[Русский](pepper-orchestrator-0.23.0-release.ru.md).

## Why

Programs got stuck in review and rework. Reviewers returned findings outside the package, rare ones and ones that
hardly matter, and nothing limited the number of rounds. Init did not say which settings it had chosen (#47).

## What changed

| Before | Now |
|---|---|
| "blocker" or "non-blocker", by the reviewer's judgement | impact, likelihood with its basis, and origin on one scale (`references/severity.md`) |
| the reviewer's verdict decided | the script decides by `review_policy`: critical and high findings of the PR are always fixed, weaker ones only when they happen almost always |
| the agent passed the round number, no limit | the script counts; 3 rounds by default; no way around through `set`, `accept` or `review-start` |
| the rest was lost in reports | `review-backlog.md`, `findings list / set / wave` |
| production looked only at `bugs/` | gate P3 also blocks on deferred critical and high findings of the released packages |
| init asked for the setup only with `--confirm-setup` | init shows every setting, needs the owner's answer and records it as D-1 |
| the owner delivered by default | new programs: the orchestrator delivers after that confirmation; existing programs are unchanged |

## Validation

Offline, on Linux (Python 3.12):

| Suite | Result |
|---|---|
| `review_selftest.py` (new) | 50 tests OK: every combination of impact, likelihood and origin, changed thresholds, three rounds and the refused fourth, `ask` at the limit, a crashed reviewer, base merges, the backlog, gate P3, `DEFERRED`, init |
| the other orchestrator suites | pass |

CI on the pull request covers Linux, macOS and Windows.

**End to end with real reviewers.** A temporary repository got a package with planted defects: a removed access check, refunds above
the paid amount, a list without the discount, a duplicated helper and a weak test. The plugin itself started the reviewer
(`autonomy review`), once Codex CLI with `gpt-6.3-astra` and once Claude Code with Opus 5.6, both effort high.

- Both cycles ended in two rounds: REVISE, rework, ACCEPTED, `accept`. The minor findings went to the backlog.
- Both reviewers found the three serious defects and gave them the same impact. The decisions were the same for all five
  findings. The likelihood of one finding differed by one level (`high` and `medium`) and changed nothing.
- The first run found three defects of this release, now fixed with tests. The review of round 2 was refused after a rework
  without a new launch. A table under a heading of another level was not read. One reviewer rated code quality findings as
  `very_high`, because the line runs every time; the scale now says that such findings have no effect to count.

**Independent review.** The release was reviewed by its own rules: Codex CLI, `gpt-6.3-astra`, effort high, three rounds.

- Round 1 gave 23 findings, round 2 left 8 open and added 7, round 3 left 4 open and added 5. All were fixed, except one that
  describes intended behaviour.
- After the last round every open finding had a high impact, so the release waited for the fixes. A narrow check of these
  fixes, not a new round, left 3 findings open and found 2 new ones. They were fixed too, with a test for each. Codex did
  not review these last fixes again.
- Three areas needed several attempts and now have closed rules instead of lists of exceptions. A lost ledger is never
  rebuilt from reports. The confirmation of init is a plain yes. A criterion is met only under its own name.
- Known and deferred, older than this release: a live Codex App Server review that runs longer than 24 hours has no process
  to observe, and `worktrees --prune` may offer its clone for deletion. High impact, low likelihood.

**Not run live:** a stand, production and production migrations. Two reviewers may still rate one finding differently;
`--reclassify` records a correction with its reason. The release remains a preview.

## Published assets

Hashes are listed in `SHA256SUMS` on the [release page](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.23.0). Builds are deterministic: `bash scripts/build-plugins.sh pepper-orchestrator` on the tagged tree reproduces them.
