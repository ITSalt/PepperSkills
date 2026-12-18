# {{WP}} — {{WP_TITLE}}

| Field | Value |
|-------|-------|
| Stream | {{MODULE}} ({{KIND}}) |
| Repository | {{REPO}} |
| Base branch | {{BASE}} |
| Line | {{LINE}} |
| Work branch | `{{BRANCH}}` |
| Worktree | {{WORKTREE}} |
| PR title | `[{{TAG}}] {{WP}}: {{WP_TITLE}}` |
| Session | `{{SESSION}}` |
| Model | {{MODEL}} |
| Effort | {{EFFORT}} |
| Model reason | {{MODEL_REASON}} |
| Mode | <methodology the session follows in its repository> |
| Methodology commands allowed | {{METHOD_ALLOWED}} |
| Methodology commands forbidden | {{METHOD_FORBIDDEN}} |
| Allowed paths | {{PATHS}} |
| Conditional paths | <backticked tests the session may fix only when they fail because of this package; none> |
| Must not rewrite | <existing code, markup or contracts the package keeps as they are; none> |
| Shared paths touched | <declare backticked paths before dispatch. For any on-demand path, get LOCK before editing and keep it through review-start.> |
| Migrations | <no, or yes and the numbering rule> |
| Resources (locks) | <backticked resources from the list below, or none> |
| Test DB and ports | {{TEST_ENV}} |
| Own temporary DB | <yes: create and drop your own database for tests / no> |
| Base merge commit | <allowed: merging the base into the branch is fine / rebase only> |
| Class | <package class for coordinator acceptance (coordinator_acceptance.classes), or none> |
| Merge slot | <position in the merge queue, set when accepted> |
| Contract | <contract version, or none> |
| Depends on | <WP ids, or none> |
| Size | <S / M / L> |
| Specification | <optional: requirement, use case or task IDs from any source; none> |
| Graph | <specification graph nodes or methodology commands the implementer updates; none> |
| Decisions | <D-n this package relies on, or none> |

{{REPO_HINTS}}

## 0. Worktree preparation

{{WORKTREE_SETUP}}

When reusing an existing Codex or Claude Code session under an assignment ID, preserve a short
handover and run the TASK-supplied `session transition` from your current worktree.
Do not create another worktree/session or repeat implementation for the same ID.
Read the whole package and project instructions; echo the returned STARTED marker
(Claude Code: send it to the coordinator with SendMessage).
If preparation/context cannot be verified, stop and report the concrete blocker.


## 1. Facts

Why the package is needed: verified facts with `file:line`, SELECT results and report
links. Facts, not retelling.

## 2. Scope

1. <item>

### Not in scope

- merge, deployment, production, database writes
- other modules and the orchestrator workspace
- files outside the allowed paths; shared paths that are not declared above
- version bumps and release notes unless listed above

## 3. Acceptance criteria

1. [AC-1] <verifiable: test, measurement, live scenario, SELECT>

Criteria keep their AC-n from the plan. After dispatch only a decision naming "<WP> AC-n" may narrow
or remove one (`lint` checks it). At a fork the package does not settle, choose what is closest to
the reference or this package, record it as an assumption in the report and go on.

## 4. Delivery

{{DELIVERY}}

## 5. Start prompt

```text
{{START_PROMPT}}
```

### Start command

Start command (for the owner, run in a new terminal):

```bash
{{START_COMMAND}}
```

{{START_NOTE}}

## 6. If a permission is denied

{{IF_DENIED}}

## Resubmissions

<REVISE rounds: date, items, commit.>
