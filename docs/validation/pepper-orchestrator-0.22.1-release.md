# Pepper Orchestrator 0.22.1: reported defects

25 December 2026. Public preview, tag [`pepper-orchestrator-v0.22.1`](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.22.1).
[Русский](pepper-orchestrator-0.22.1-release.ru.md).

## Why

Programs reported 24 open Issues. Eleven were new and confirmed on the 0.22.0 code. Thirteen described
older versions; the code was checked again before closing them.

## What changed

| Issue | Defect | Now | Test |
|---|---|---|---|
| #64 | A criterion with markup, a comparison or the word "pending" was refused as a placeholder | only a criterion that is a placeholder as a whole is refused; a result cell stays stricter and the refusal says why | `test_64*` |
| #65 | Acquiring one lock removed the package from every queue | only the places that the lock satisfies; the queue names the requested path; `--out-of-order --note` | `test_65*` |
| #66 | The escalation restart lost the permission mode, settings, name and worktree | the dispatch flags are repeated | `test_66*` |
| #67 | A module ID that is an ordinary word blocked `report --apply` | the static template is not checked; function words ("an") count in prose only as identifiers: joined, quoted, labelled or in a command | `test_67*` |
| #72 | A finished `claude -p` worker looked unknown and blocked the module | its result and exit file are read | `test_72*` |
| #73 | An answered question could not restart the worker | `continue_answered` action, same round | `test_73*` |
| #74 | Deploy and rollback commands did not get the revision | `ORCH_ENV`, `ORCH_SHA`, `ORCH_WP` | `test_74*` |
| #75 | Russian packages did not take shared-path locks | the row «Общие пути» is read; every template row is tested | `test_75*` |
| #76 | Launched worktrees had no gitignored files | files of `.worktreeinclude` that Git ignores in both places are copied | `test_76*` |
| #77 | A note before the colon hid the completion condition; a closed program could not send a report | both work | `test_77*` |
| #78 | `worktrees --prune` took every recorded run for a live one | the recorded end decides; unobservable is kept | `test_78*` |

Older Issues:

- **Completed here.** #48: two more places read complete package IDs. #53: a refused `dispatch` lists the
  reasons of that package, and the Claude Code client has a test. #44: `claude_tmux` has direct tests.
- **Fixed in 0.17.0 or 0.18.0, confirmed by existing tests:** #23, #43, #49, #50, #51, #52, #54, #55, #56.
- **Still open:** #47. Init asks the setup questions only with `--confirm-setup`; 0.23.0 makes the
  confirmation mandatory.

## Validation

Offline, on Linux (Python 3.12):

| Suite | Result |
|---|---|
| `regression_selftest.py` (new) | 32 tests OK. On the 0.22.0 code 29 of them fail; the other three are the `claude_tmux` test, the refusal to relaunch before an answer and the queue of a nested wildcard |
| `selftest.py`, `runtime_selftest.py`, `reliability_selftest.py`, `autonomy_selftest.py`, `continuation_selftest.py`, `research_selftest.py`, `owner_selftest.py` | pass |

CI on the pull request covers Linux, macOS and Windows.

**Independent review.** Codex CLI, model `gpt-6.3-astra`, effort high, in a disposable clone, with the rating
scale planned for 0.23.0 (impact, likelihood, origin). At most three rounds.

- Round 1: 19 findings. 18 were caused by this release and were fixed with tests: 3 critical, 13 high and
  2 medium ones that happen on almost every run.
- Round 2: 14 of the 18 were confirmed as fixed. Four needed more work and four new ones appeared, all of
  them critical or high; they were fixed with tests.
- Round 3, the last one: 6 of the 8 confirmed as fixed, two still open and two new, all critical or high but
  uncommon. By the rules planned for 0.23.0 they went to the backlog and blocked the publication, so a separate
  fix package closed them before the release. Its own three review rounds found twelve more cases in the new code;
  they are fixed (the last four after round 3, with tests), and path globs are now compared exactly instead of by prefix.
- One finding existed before this release and stays open: a review that runs through the Codex App Server
  for more than 24 hours has no process ID, so `worktrees --prune` may offer its clone for removal
  (impact high, likelihood low).

**Not run live:** the tests use stubs of `gh`, `tmux` and the worker CLIs. No real worker, stand or
production was involved. The release remains a preview.

## Published assets

Hashes are listed in `SHA256SUMS` on the [release page](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.22.1). Builds are deterministic: `bash scripts/build-plugins.sh pepper-orchestrator` on the tagged tree reproduces them.
