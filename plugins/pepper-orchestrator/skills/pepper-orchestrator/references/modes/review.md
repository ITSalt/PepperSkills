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
   python3 SKILL_DIR/scripts/orch.py review-start <WP> --pr <url> --ref <PR head sha> [--since <old sha> --round <n>]
   ```

   Always pass `--ref` with the PR head SHA from step 1. Without it the default is
   `origin/<package branch>` (never a local branch, which may hold unpushed commits of a session
   sharing the repository); a differing local branch is reported as a warning. `review-start`
   fetches `origin` first and so updates the module repository's remote-tracking refs; a failing
   fetch stops it (`--no-fetch` reviews the refs as they are). It sets `REVIEW`, writes the report skeleton `reports/<wp>-review-<date>[-rN].md`, and prints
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
3a. **Escalation.** From round 3 `review-start` prints and writes into the report a conditional
   restart on the `models.escalate` model (default `opus`), since the resubmission is not read yet;
   setting the package to `REVISE` again from round 3 (the same items came back) opens the owner
   item, once. The restart: locally the printed `claude --resume <session>` command, which
   repeats the dispatch flags (`--permission-mode`, `--settings`, `--name`, the package worktree) and
   changes only the model and effort;
   in the cloud, in the same session, choose the model in the list or send `/model <escalate>`.
   The orchestrator never changes a module session's model itself and never asks the session to.
4. **Resubmission: yourself.** Read the revision diff and CI; they are usually a few lines. Check
   each REVISE item against the new code and that nothing else changed unexpectedly. Delegate
   only when the revision is large.
5. **Decide.** Every finding is a blocker or a non-blocker
   ([definition](../review-brief.md#blocker-or-not)).
   - `REVISE` only with a blocker of this PR: a regression against the base, a violated acceptance
     criterion, a permissions, money, migration or data risk, or an automatic finding that matters
     (outside paths, shared path without the lock, stale merge-base with overlapping files). A
     defect that already exists on the base is not a blocker of this PR. While the PR is open and
     the session is alive, one REVISE round beats a follow-up package.
   - `ACCEPTED` when no blocker remains; non-blockers go to "Non-blockers (backlog)".
   - A product question found in the review goes to the owner as P-n (section "Owner questions" of
     the report). When the fix is small and only needs the owner's consent, make it a
     **conditional REVISE item** ("do X unless the owner answers P-n otherwise") instead of a
     follow-up package; a large or unclear one stays a question and, if needed, a new package.
6. **Write the report.** `orch.py review-finish <WP> --round <n> --sha <full head> --from <result>`
   checks that the result is of this package, round and SHA and that the SHA is the PR head; it
   writes the decision line, copies the reviewer's sections with the report's headings (previous
   findings, REVISE items, "Not required", owner questions, non-blockers, acceptance criteria by
   AC-n, reference / ours), appends the reviewer's report verbatim and sets REVISE when the verdict
   is REVISE. With `reference_ui`, a `deviation:` line becomes an owner item. Fill what is still a
   placeholder by point edits: `accept` refuses a report with template placeholders. Do not retell
   the reviewer's report to the owner.
   **Coordinator acceptance.** For a package class the owner allowed (`coordinator_acceptance:
   {decision: D-n, classes: [...], suites: {"<glob>": ["<suite>"]}}`), `review-start
   --coordinator-acceptance` writes an acceptance report instead: commands with exit codes, a
   directed breakage, the suites the path map requires (each marked `- [x]`). `accept` checks the
   class, the exit codes and the suites; G1 and G2 stay.
7. **Record and hand over.**
   - REVISE: `orch.py set <WP> status REVISE --evidence reports/<file>`; message line
     `[TAG] REVISE <WP> :: <sha> :: PR #N - k items, the rest accepted. Report: <path>` with the
     items, "not required", and "changes in the same branch, section 'Resubmission n', do not
     merge". Send it where messaging reaches the session; for a cloud session or without
     messaging, give the owner the text to paste into that session.
   - ACCEPTED: `orch.py accept <WP> <PR head sha> --report reports/<file>` (the reviewed revision,
     also noted in the package's PR cell) and `orch.py merge add <WP> --pr <url>`.
     - With `delivery.merge: owner` (the default): an owner item with the merge command
       (`orch.py owner add R "Merge: gh pr merge <n> --repo <owner/repo> --merge ; expected: merged"`);
       the owner merges, `owner` mode verifies and runs `merge done`.
     - With `delivery.merge: orchestrator` (an owner decision): no owner item; the `deliver` mode
       delivers the package (`orch.py deliver --check`, then `--apply`).
   - `orch.py lint` and `orch.py commit "<program>: review <WP> <verdict>"`.

## Result for the owner

The decision in one line, the REVISE items or the merge command, and the report link. Nothing
unverified is presented as verified: if tests could not run, say so first.
