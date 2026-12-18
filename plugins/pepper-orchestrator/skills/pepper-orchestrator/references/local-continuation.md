# Local Codex continuation

This contract governs ordinary local Codex sessions. Read it at init, plan and resume.
The separate private-owner runtime is selected only when the owner explicitly asks for it.
Its version pin and isolated permissions apply to that runtime alone.

## Initialize and restore

Follow the [Codex initialization checklist](codex-init.md). It covers the shared
Claude init questions and the explicit local access, continuation and worker
routing choices. Stored choices survive /clear and restart. For a 0.15 workspace
resolve missing decisions with `autonomy configure-local` before using new roles.
The watcher must be started and observed separately.

Claim the actual coordinator thread and live client/server PID with evidence of
their binding, then enable. A coordinator can run in the program checkout or a
configured module's main checkout. Use the local daemon's announced socket. Test
thread observation and use the delivery and start confirmations from the transport.
An installed newer CLI is checked by its operations, not by the private-owner pin.
After /clear, inspect the old coordinator and outstanding assignments. Recover
ownership with evidence that the former coordinator stopped writing, retaining
unknown sends and reservations. Resume the watcher, consume pending signals,
then recompute next. Never erase the registry to restart.

## Plan and execute

A plan-only request ends with a ready-to-paste prompt for this same chat:
“Approve the plan for PROGRAM at ABSOLUTE_WORKSPACE and start its ready packages
with the saved continuation setting.” Substitute real values. If the user already
approved execution, run the available actions immediately.

Mark research packages with `| Execution | research |` ([research contract](research.md)).
After plan approval, set the first eligible packages READY. Research dependencies
are accepted reports (ACCEPTED or DONE). Respect the program's resource limits.

For enabled continuation, execute `next --json` after every lifecycle change.
`continue_research` means resume the named package and its saved progress, using
scoped research agents or `autonomy launch --wp WP --coordinator THREAD
--generation N` for a new local session. `launch` uses that same command for a code
package. The coordinator starts these sessions itself. Do not ask the owner to
open a terminal when the available transport can start the session.

For an ordinary local workspace with configured worker roles, choose the CLI,
model and effort for each assignment. Use `--cli codex|claude --model ID --effort
LEVEL --reason TEXT` on `autonomy launch` and `autonomy review`. Use the configured
starting provider as the first choice. Score the task's complexity, risk and
previous findings, and switch providers as appropriate within the allowed list.
Use actual provider model IDs and Claude aliases, checking availability in the
selected CLI, and record the choice via the command. An unavailable capability
is an actionable result. Claude workers use structured CLI results and no
MCP servers by default. If the work depends on Codex-only tooling, route it
to an eligible Codex worker or report the missing capability.

The launcher reserves the package and worktree before dispatch. It records the
Codex thread/turn or Claude session/receipt. Use `autonomy result --wp WP
--role implement` before treating a completed worker as READY. A failed or
unknown start retains its reservation. Use `autonomy reconcile-launch --role
implement|review --wp WP --coordinator THREAD --generation N --evidence TEXT`
on the original assignment. Never resend while the previous writer is unknown.

After `review-start WP --pr URL --json`, call `autonomy review --wp WP --head
FULL_SHA --coordinator THREAD --generation N` with the worker/model choices.
Use `--since OLD_FULL_SHA` on revision rounds. The reviewer gets a detached
clone at that SHA. Inspect `autonomy result --wp WP --role review`; verify the
report and PR head yourself before accepting or asking for revisions. If a
review failed or was interrupted and its terminal result is recorded, resolve
the cause and repeat the review with `--retry` at the same head. For an
automatic `revise` action, save the scoped findings in a file and call
`autonomy launch` with `--revision-file FILE` and the next provider/model
choices. The launcher first checks that the previous writer and reviewer ended.
The action's `session` field follows `session_policy`: `resume` continues the
previous worker session (same CLI and model, round ended within
`executor_resume_minutes`), `fresh` starts a new one; pass `--session` to
override, and give a fresh session the `orch.py brief` file. A review is always
a new session.

The watcher observes completion and wakes the coordinator. For research,
check the actual result against the acceptance criteria, request any permitted
revision, then mark accepted reports ACCEPTED and DONE.
Research reports do not require fictional PR, merge or production stages.
For code packages follow the established review, delivery and verification gates.
Run next again immediately after acceptance. Stop only at the goal, an actual
owner decision, a resource limit or a demonstrated operation failure. A `stalled`
action is yours to handle: inspect the session, then nudge, restart or reassign it.

## Every response has an operational next step

If work continues, name the active package and say that the owner need do nothing.
If input is needed, ask the concrete question. If a manual launch/restart is truly
required, give one complete command with actual paths, say whether to paste it in
this chat or a terminal, and state the expected result. A phase summary alone is
insufficient. Preserve the selected permission flags in any restart command.
Never say “could not enable” after only reading status or help. Report the exact
operation attempted and its result. Check `autonomy status` after enable/resume.
Claim running continuation only after the watcher is alive and observation succeeds.
Manual mode waits for the requested step and always supplies the next ready prompt.

## Bounded collection and acceptance

Research packages, partial acceptance, the control tick and bounded goals follow the
client-neutral [research contract](research.md). Continue the current turn toward the frozen
deliverable. Elapsed time is a control tick that ends in a decision; it never opens a wave
beyond the recorded budget. A paused owner remains paused until explicit authorization to
resume. No instruction to continue authorizes endless research or spending beyond limits.

A scoped diagnostic request applies to its response. Later owner instructions
update the authorized scope without an additional permission ritual.

## 30-minute self-check

An enabled ordinary local Codex program uses the existing local watcher. In
addition to ordinary lifecycle events, it schedules a self-check every 30
minutes, including when there is no actionable change. If the coordinator is
busy, deliver one due check when it can accept a turn. Keep the due time and
pending request across watcher restarts. Pause and closure stop the timer.

Consume the signal and inspect the current package, progress evidence, stalled
workers, exact waits, and eligible work. Start the in-scope work the scheduler
allows. Write the short status to the owner chat and record the same text
with `autonomy self-check --signal ID --report-file FILE --coordinator THREAD
--generation N`. Report even when every package is waiting. If `consume`
returns an outstanding self-check ID after recovery, finish that report.
