# Pepper Orchestrator 0.22.1: reported defects

25 December 2026. Public preview, tag [`pepper-orchestrator-v0.22.1`](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.22.1).
[Русский](pepper-orchestrator-0.22.1-release.ru.md).

## Why

Programs reported 24 open Issues. Eleven were new and confirmed on the 0.22.0 code. Thirteen described
older versions; the code was checked again before closing them.

## What changed

| Issue | Defect | Now | Test |
|---|---|---|---|
| #64 | A criterion with markup, a comparison or the word "pending" was refused as a placeholder | only a value that is a placeholder as a whole is refused | `test_64*` |
| #65 | Acquiring one lock removed the package from every queue | only that lock and overlapping paths; `--out-of-order --note` | `test_65*` |
| #66 | The escalation restart lost the permission mode, settings, name and worktree | the dispatch flags are repeated | `test_66*` |
| #67 | A module ID that is an ordinary word blocked `report --apply` | the static template is not checked; short IDs count only inside identifiers | `test_67*` |
| #72 | A finished `claude -p` worker looked unknown and blocked the module | its result and exit file are read | `test_72*` |
| #73 | An answered question could not restart the worker | `continue_answered` action, same round | `test_73*` |
| #74 | Deploy and rollback commands did not get the revision | `ORCH_ENV`, `ORCH_SHA`, `ORCH_WP` | `test_74*` |
| #75 | Russian packages did not take shared-path locks | the row «Общие пути» is read; every template row is tested | `test_75*` |
| #76 | Launched worktrees had no gitignored files | files of `.worktreeinclude` are copied | `test_76*` |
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
| `regression_selftest.py` (new) | 19 tests OK. On the 0.22.0 code 17 of them fail; the other two are the `claude_tmux` test and the refusal to relaunch before an answer |
| `selftest.py`, `runtime_selftest.py`, `reliability_selftest.py`, `autonomy_selftest.py`, `continuation_selftest.py`, `research_selftest.py`, `owner_selftest.py` | pass |

CI on the pull request covers Linux, macOS and Windows.

**Not run live:** the tests use stubs of `gh`, `tmux` and the worker CLIs. No real worker, stand or
production was involved. The release remains a preview.

## Published assets

Hashes are listed in `SHA256SUMS` on the [release page](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.22.1). Builds are deterministic: `bash scripts/build-plugins.sh pepper-orchestrator` on the tagged tree reproduces them.
