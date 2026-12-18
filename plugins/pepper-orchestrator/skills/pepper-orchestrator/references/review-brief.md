# Review brief and risk checklists

The brief is the reviewer's whole input (concept section 13). It is self-sufficient, names the
risks of this package, and asks specific questions. "Check everything" produces long reports
without findings.

## Brief template

```text
Review PR <url> of work package <WP> at head <sha> against <base>.
Package: <absolute path of the WP file>. Repository: <path or URL>. Report skeleton: <report path>.

Rules: read only (git show, read-only gh); do not enter the module session's working directory;
tests only in the disposable clone below; never merge, approve or comment; no database clients or
ssh through Bash; claims of the session are claims to verify.
[Cloud, general subagent with GitHub tools: only get, list and search tools; never
merge_pull_request, update_pull_request_branch, push_files, create_or_update_file, create_branch,
pull request creation or update, reviews or comments.]

Facts collected by the orchestrator with MCP tools (database SELECT results, CI, logs):
  <facts, or "none">

Disposable clone and tests:
  <clone command printed by orch.py review-start>
Mutations: rerun with --keep, change the clone, rerun the tests, then --cleanup.
Use only the clone-path your own run printed. Exit code 2 (HEAD mismatch, unknown SHA): stop and
report the expected and actual SHA; do not review another revision.

Automatic findings already found (verify, do not repeat blindly):
  <list from orch.py review-start>

Claims of the session to verify (from the PR body / report):
  1. <claim>

Specific risk questions for this package:
  1. <question from the checklists below, made concrete with names from the diff>

Round <N>. [Round 2 and later: previous findings, each to be marked fixed | still open | withdrawn:
  1. <finding of the previous round>
Review the delta from <previous reviewed sha>; reopen earlier code only for a regression.]

Every finding is a blocker or a non-blocker (definition below). REVISE only with a blocker of this
PR; a defect that already exists on the base is a non-blocker, reported with the base evidence.

Acceptance criteria by ID (each: met | not met | not checked, with evidence):
  <AC-n lines from the package; with reference_ui, pairs "reference / ours" and `deviation:` lines>

Use the report's headings so review-finish copies your sections: "## Previous findings",
"## REVISE items (blockers)", "### Not required", "## Owner questions", "## Non-blockers (backlog)",
"## Acceptance criteria" (and "## Reference / ours").

Answer in the reviewer report format: verdict on the first line (package, round, full head SHA);
previous findings with their status; scope item -> where -> status; answers to the risk questions;
blockers with file:line, failure scenario and the requirement they break; non-blockers one line
each; deviations; CI, size, tests, mutations; cleanup.
```

## One round, one new session

Every review round runs in a new session: a new reviewer subagent, a new `autonomy review` run or a
new external process registered with `autonomy register-run --role review`. Never continue the
previous round's reviewer (no `SendMessage` to it, no `--resume`): its context holds the old diff
and its own earlier conclusions. The input of a later round is this brief with the previous
findings and the revision delta, nothing else. `register-run` refuses a review session ID that
already reviewed the package.

## Blocker or not

A finding is a **blocker** only when this PR, at this head, does one of these:

- **regression**: something the base allowed or showed breaks, disappears or behaves differently
  without the package asking for it (red checks included);
- **acceptance**: an acceptance criterion of the package is not met or has no test or live check;
- **permissions**: who may read or change data widens or narrows without the package asking;
- **money**: amounts, prices, balances or payments can come out wrong;
- **migration**: a migration is unsafe, irreversible without saying so, or out of order;
- **data**: data can be lost, corrupted, leaked, or shown from a fixture instead of the server.

Everything else is a **non-blocker**: improvements, style, naming, missing nice-to-have tests,
defects that exist on the base, risky optional items. Non-blockers go to the report's backlog
section; they never cause REVISE. A full audit on every round is not a review: a later round checks
the previous findings and the delta.

## Always ask

- If the package has a Specification or Graph row: did the implementer update the graph (the PR
  report carries the output of the methodology's status command)? Write `graph: checked` in the
  review report, or a finding; a mismatch between the graph and the package is a REVISE item.
  `orch.py deliver` refuses a merge without `graph: checked` (gate G9).
- What did the base allow or show that the change removes? Name each removed branch, state,
  transition, permission, UI action or API field, and whether the package asked for its removal.
- Does every acceptance criterion have a test or a live check, and does the test fail when the key
  line of the fix is removed (mutation)?
- Are the declared deviations acceptable, and are there undeclared ones?
- Did the branch touch files outside its allowed paths, or shared paths without the lock?

## Checklists by change type

Pick the lists that match the diff; turn each item into a question with concrete names.

### State machines and statuses

- List the transitions on the base and after the change: which ones disappeared, which became
  reachable from new states.
- Is any state now terminal that was not, or reachable with no way out (irreversible)?
- Are guards duplicated in several places (database constraint, backend, UI) and still consistent?
- Do existing rows in every state still behave (data written before the change)?

### Database migrations

- Numbering and order against the base at merge time; a migration that the deploy would skip or
  apply out of order.
- Replacing constraints or enums: are all old values still allowed (a full replacement written from
  an old branch drops values added since)?
- Backfill and defaults for existing rows; locks and runtime on large tables; reversibility.
- Functions and views: the live definition after the migration, not only the file.
- Verdict line for the release: `migrations: safe, reversible` only when both hold (write what does
  not hold otherwise); with `prod_migrations: orchestrator` `orch.py release` ships migrations only
  with this line in the report (gate P4).

### Registries and shared types

- Error codes, route registration, generated trees, exports, navigation: duplicates, missing
  entries, ordering conflicts with parallel branches.
- A type declared in several places (backend, shared package, database check): all updated
  together, with a test that they agree.

### UI

- Actions that were available and are now hidden or disabled; empty, loading and error states;
  role-dependent visibility.
- Texts and labels against the package; accessibility of new controls; screenshots or live checks
  when the package asks for them.

### Permissions and data access

- Row-level policies, role checks and API guards: who gained or lost access; server-side checks
  behind every UI restriction.
- Secrets, tokens and personal data in code, logs, fixtures or the PR body.

### Integrations and background work

- Retries, idempotency, timeouts, ordering of events; what happens on partial failure.
- Configuration and environment variables: defaults, missing values, differences between TEST and
  PROD.
