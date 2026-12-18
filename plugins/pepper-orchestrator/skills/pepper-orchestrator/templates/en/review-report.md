# Review — {{WP}} (PR {{PR}}, `{{SHA}}` -> `{{BASE}}`) — {{DATE}}

Round {{ROUND}}. Diff: {{STAT}} ({{FILES}} files).

**Decision: `<ACCEPTED | REVISE> {{WP}}`** — <one line: why>. REVISE only with a blocker of this PR.

## Acceptance criteria

{{CRITERIA}}
{{REFERENCE}}
## Previous findings

<round 2 and later: every finding of the previous round -> fixed | still open | withdrawn, with
evidence; the new findings below come from the revision delta. Round 1: "none">

## REVISE items (blockers)

<numbered: `file:line` -> failure scenario -> requirement it breaks; blocker class: regression |
acceptance | permissions | money | migration | data>

### Not required

<what the session must not add or change in this round>

## Owner questions

<P-n raised in this review: question, options, recommendation; conditional REVISE items name
the P-n they depend on>

## Non-blockers (backlog)

<numbered, one line each with `file:line`: improvements, style, defects that already exist on the
base, accepted deviations. They never cause REVISE; `close` collects them for the backlog>

## Automatic findings

{{AUTO}}

Revision diff (resubmissions): {{REVISION}}

---

## Reviewer report (verbatim)

<the reviewer's report exactly as returned; for a resubmission reviewed by the orchestrator itself,
the diff reading and CI instead>
