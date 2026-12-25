Research packages follow the [research contract](../research.md) for every client. Freeze scope, decide after each wave (accept, accept partially, scoped revise), move adjacent questions to their owning WP; a timer tick ends in a decision.

# Mode: review

Verify a module session's delivery (concept section 8): automatic findings, a reviewer on the first
submission, the orchestrator itself on resubmissions, a verdict, the report and the message to the
session. Arguments: the WP id, optionally the PR URL and `--since <previous reviewed sha>`.

Never merge, approve or comment on the PR, in any client. In cloud sessions the GitHub tools can
merge (for example `mcp__github__merge_pull_request`): never call them.

## Steps

1. **Find the delivery.** PR head SHA, base, CI state and the session's report (PR body):
   `gh pr view <n> --json headRefOid,baseRefName,body,statusCheckRollup` and `gh pr checks`, or
   the session's GitHub tools when there is no `gh`. `orch.py ready` shows pushed branches.
2. **Start the round.**

   ```bash
   python3 SKILL_DIR/scripts/orch.py review-start <WP> --pr <url> --ref <PR head sha> [--since <old sha>]
   ```

   Always pass `--ref` with the PR head SHA from step 1. Without it the default is
   `origin/<package branch>` (never a local branch, which may hold unpushed commits of a session
   sharing the repository); a differing local branch is reported as a warning. `review-start`
   fetches `origin` first and so updates the module repository's remote-tracking refs; a failing
   fetch stops it (`--no-fetch` reviews the refs as they are). The plugin counts the rounds itself (`orchestration/reviews.json`); `--round` is
   only checked against the count. A round started again before `review-finish` (the reviewer crashed)
   keeps its number and costs nothing, also after one new head. Past the limit (`review_policy.max_rounds`,
   default 3) it refuses. It sets `REVIEW`, writes the report skeleton `reports/<wp>-review-<date>[-rN].md`, and prints
   the automatic findings (files outside the allowed paths, shared paths undeclared or without the
   lock, a stale merge-base and which of the branch's files the base changed since, the
   repository's `checks`), the diff size, the disposable clone command, and for a resubmission
   the revision diff command (`git range-diff <base>..<old> <base>..<new>` after a rebase,
   `git diff old new` otherwise). The clone runs the repository's `review_setup` (not
   `worktree_setup`, which is written for session worktrees) with `ORCH_MAIN_CHECKOUT` set to the
   main checkout, and the module's `tests`.
3. **First submission: the reviewer.** Build the brief from
   [../review-brief.md](../review-brief.md): package path, PR, SHA, base, clone command,
   automatic findings, the session's claims, and **specific risk questions** from the checklists
   that match the diff. Send it to the `orchestrator-reviewer` agent where the client has plugin
   agents; otherwise to a general subagent with the same brief, or do the review yourself in the
   same order. Pass the `reviewer` role model and effort from `orch.py roles` explicitly in the
   Agent call (a subagent without a model inherits the orchestrator's), and start a **new**
   subagent for every round: never continue an earlier reviewer with `SendMessage`. An external
   reviewer process (`codex exec`, `claude -p`) is a new process every round too; register it with
   `orch.py autonomy register-run --wp <WP> --role review --round <n> --cli <cli> --model <m>
   --pid <pid> --result-file <file> --head <full sha> --coordinator <id> --generation <g>`, and
   `next --json` reports `review_completed` with its verdict when it exits. When live sessions
   reach `session_policy.max_live`, `next --json` queues the review instead. Forward clarifications from the session as claims to verify. Facts that need MCP
   tools (GitHub tools without `gh`, databases, logs) are collected by you and put into the brief:
   the plugin agents have only Read, Grep, Glob and Bash.
   **Cloud sessions:** plugin agents are not loaded, so the reviewer is a general subagent that may
   hold GitHub tools with write access. Its brief allows only reading GitHub tools (get, list,
   search) and forbids `merge_pull_request`, `update_pull_request_branch`, `push_files`,
   `create_or_update_file`, `create_branch`, creating or updating pull requests, reviews and
   comments.
3a. **Escalation.** Before the last rework (round 2 of 3; at most round 3) `review-start` prints and
   writes into the report a conditional restart on the `models.escalate` model (default `opus`), since the
   resubmission is not read yet; a `REVISE` from that round on opens the owner item, once. The restart: locally the printed `claude --resume <session>` command, which
   repeats the dispatch flags (`--permission-mode`, `--settings`, `--name`, the package worktree) and
   changes only the model and effort;
   in the cloud, in the same session, choose the model in the list or send `/model <escalate>`.
   The orchestrator never changes a module session's model itself and never asks the session to.
4. **Resubmission: yourself.** Read the revision diff and CI; they are usually a few lines. Check
   each REVISE item against the new code and that nothing else changed unexpectedly. Delegate
   only when the revision is large.
5. **Rate, then let the policy decide.** Every finding carries an impact (`critical`, `high`, `medium`,
   `low`), a likelihood with its basis and an origin (`pr`, `base`, `unrelated`) by
   [severity.md](../severity.md). `review-finish` maps the rating to a decision by `review_policy`:

   | Finding | Default decision |
   |---|---|
   | origin `pr`, impact critical or high | fixed now, always |
   | origin `pr`, impact medium or low, likelihood `very_high` | fixed now (`fix_if_likely`) |
   | other origin `pr` | review backlog (`deferred: ask` asks the owner) |
   | origin `base` or `unrelated` | review backlog; critical and high also become an owner item |

   - Check the ratings, not only the findings: a rating without a real scenario or basis is wrong. Correct it
     with `--reclassify F-1=medium/low --reason "<fact the reviewer missed>"`; both ratings stay recorded.
     Never lower a rating to end the review. Facts from logs beat reasoning: collect them for the brief.
   - An automatic finding that matters (outside paths, shared path without the lock, stale merge-base with
     overlapping files) goes into the findings block as a rated finding too.
   - A product question found in the review goes to the owner as P-n ("Owner questions" of the report).
6. **Finish the round.** `orch.py review-finish <WP> --sha <full head> --from <result>` checks that the
   result is of this package, round and SHA, that the SHA is the PR head, and that the ` ```json findings `
   block is complete: every finding rated, every earlier finding with a status, every unmet criterion named by
   a finding. Every
   criterion of the package needs a result by its id: met, not met or not checked. An incomplete result goes
   back to the reviewer; do not rate for them. The outcome:
   - `REVISE`: at least one finding is to be fixed and a round is left. It writes
     `reports/<wp>-revise-r<N>.md` with only those findings and the "Not required" list: send this page.
   - `ACCEPTED`: nothing is left to fix, or the last round is used. In the second case the rest goes to
     `review-backlog.md` and the program goes on; deferred critical and high findings block production (gate
     P3), not the stand. With `on_limit: ask` the package is `BLOCKED (review limit: P-n)` instead: after the
     owner's answer run `orch.py review-decide <WP> --fix F-1,F-3 | --defer --decision D-n`. `--fix` after
     the last round adds exactly one round; before it the rework uses the rounds that are left.
   - The reviewer's own ACCEPTED or REVISE is advice; a difference is printed and written into the report.

   It fills the report (decision, previous findings, findings to fix, "Not required", acceptance criteria,
   the reviewer's report verbatim). `set <WP> status REVISE` is refused in REVIEW, and `accept` needs a
   finished round at that SHA. With `reference_ui`, a `deviation:` line becomes an owner item. Fill what is
   still a placeholder by point edits: `accept` refuses a report with template placeholders. Do not retell
   the reviewer's report to the owner.
   **After acceptance.** A new head that only merges the base or regenerates files needs no review:
   `orch.py review-confirm <WP> --sha <full>` proves it commit by commit and accepts. A merge with a
   resolved conflict needs a review of the delta, which uses no round when only the conflicted files were
   changed by hand; any other commit on top is a revision and uses one. After a merge the count goes on: only
   a failed verification (a `verify` report with FAIL) opens a new cycle. The ledger has a current copy in
   `.orch-backup/reviews.last.json`, used when the file is missing; with neither, restore it from Git:
   `review-start` refuses to guess. The round limit never overrides the gates: red CI or a
   conflict still stops the merge.
   **Coordinator acceptance.** For a package class the owner allowed (`coordinator_acceptance:
   {decision: D-n, classes: [...], suites: {"<glob>": ["<suite>"]}}`), `review-start
   --coordinator-acceptance` writes an acceptance report instead: commands with exit codes, a
   directed breakage, the suites the path map requires (each marked `- [x]`). `accept` checks the
   class, the exit codes and the suites; G1 and G2 stay.
7. **Record and hand over.**
   - REVISE (`review-finish` has set it): message line
     `[TAG] REVISE <WP> :: <sha> :: PR #N - k items, the rest accepted. Findings: reports/<wp>-revise-r<N>.md`
     with the items, "not required", and "changes in the same branch, section 'Resubmission n', do not
     merge". Send it where messaging reaches the session; for a cloud session or without
     messaging, give the owner the text to paste into that session.
   - ACCEPTED: `orch.py accept <WP> <PR head sha> --report reports/<file>` (the reviewed revision,
     also noted in the package's PR cell) and `orch.py merge add <WP> --pr <url>`.
     - With `delivery.merge: owner`: an owner item with the merge command
       (`orch.py owner add R "Merge: gh pr merge <n> --repo <owner/repo> --merge ; expected: merged"`);
       the owner merges, `owner` mode verifies and runs `merge done`.
     - With `delivery.merge: orchestrator` (the default confirmed at init): no owner item; the `deliver` mode
       delivers the package (`orch.py deliver --check`, then `--apply`).
   - `orch.py lint` and `orch.py commit "<program>: review <WP> <verdict>"`.

## Backlog of findings

`orch.py findings list` shows the open rows, the strongest first. `findings wave RB-1,RB-2 --module <id>` makes a
fix package from them: propose such a wave when a stage ends or before a production release. `findings set RB-n
--status done|rejected --evidence "..."` closes a row; a critical or high one names the fix package
(`--wp WP-X`), and production opens when that package is released, not when it is written; rejecting a critical or high one and letting it stay open on
production (`--waive-prod D-n`) need the owner's decision. `orch.py review-policy show` prints the policy;
`review-policy set max_rounds=5 --decision D-n` changes it, only by the owner's decision.

## Result for the owner

The decision in one line, the findings to fix or the merge command, what went to the backlog, and the report link. Nothing
unverified is presented as verified: if tests could not run, say so first.
