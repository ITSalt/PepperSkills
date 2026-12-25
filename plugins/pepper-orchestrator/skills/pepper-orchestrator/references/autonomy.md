# Opt-in local autonomy: Codex CLI and Claude Code (0.15.0 preview)

For explicit private-STDIO owner launch on Linux/macOS, follow
[private owner setup and recovery](private-owner.md) ([Русский](private-owner.ru.md)).
Use its typed tools rather than detached shell commands for active owner operations.
Linux/macOS private-owner live acceptance passed with native Codex 0.165.0; measured profiles, artifact hashes and limits are recorded in the repository validation reports.

One coordinator chooses work; independent module sessions implement it. `next` is
read-only. A local watcher observes facts and wakes the existing coordinator; it
never dispatches, creates an executor, merges or deploys. Both clients share this
core; the transport differs and is described per client below. Existing programs
remain disabled after upgrade. One client per program, one host, local sessions only.

## Enable and resume

Run from the program's coordinator session. Bind its actual thread ID and the PID
of its live client/server process, with evidence that they belong together:

```bash
python3 scripts/orch.py --workspace /absolute/program autonomy claim \
  --coordinator THREAD --pid PID --evidence 'verified this client/server owns THREAD'
python3 scripts/orch.py --workspace /absolute/program autonomy enable \
  --coordinator THREAD --generation GENERATION
```

Use the generation returned by claim. Defaults: `session_reuse=auto`, two active
or reserved module slots, a 600-second action recheck. Overrides on enable/resume:
`--session-reuse auto|ask|never`, `--max-parallel-sessions N`, `--interval-seconds N`.
`--stall-minutes N` (default 45) sets when an executor without activity becomes a
`stalled` action. Review/scout/verifier subagents do not occupy module slots. Ordinary
observation samples every five seconds without model calls. A changed fact wakes the
coordinator at once; an unhandled action is raised again after the recheck interval
(owner-only waits every sixth interval). The coordinator's own commits are not facts.
Empty ticks stay quiet. Every wakeup is a control tick: follow
[the research contract](research.md#the-control-tick) and end it in a decision.

### Codex transport

The transport must observe the same live runtime that owns the thread. By default
it connects to the running Codex CLI daemon with `codex app-server proxy`; it does
not start a replacement daemon. If sessions use an explicit local App Server,
set `codex.remote: unix:///absolute/server.sock` (macOS/Linux) or loopback
`ws://127.0.0.1:PORT` in orch.yaml. Queue and observation use that same endpoint.
Only local endpoints are supported. A separate stdio server reading stored history
cannot prove that another server's thread is idle and is not used for autonomy.
Accepted live on macOS. On Linux the workspace-write sandbox of the coordinator denies the App
Server socket and `/proc`: `next` reports observation errors and nothing is dispatched. Do not
relax the sandbox for it; use the owner-launch path there.

### Claude Code transport

Requires Claude Code 2.1.236+ (cross-session messaging with `notify_when_idle`).
`THREAD` is the session ID and `PID` the session process: inside the coordinator run
`echo $CLAUDE_CODE_SESSION_ID $CLAUDE_PID`; `claude agents --json` must list the same
pair with the program workspace as cwd, or claim is refused.

- **Observation** is model-free: `claude agents --json` (PID, session ID, name, cwd,
  `idle|busy|waiting`). `waiting` (permission prompt, input, a held peer message) is
  busy, never idle. Model and effort are not observable: `session attach` records the
  owner-confirmed launch values with `--model`/`--effort`, and a WP that requires a
  model is reused only when they match. An invisible in-session `/model` stays a limit.
- **Delivery** is the coordinator's own `SendMessage` tool, not the CLI. `dispatch --json`
  (or `session send --assignment`) commits the send intent and returns
  `send_required` with `to`, `message` and the `session sent` command. Call
  `SendMessage` once with `notify_when_idle: true`, then record the tool result:
  `--outcome queued` for "in that session's inbox", `--outcome not_sent` only for an
  explicit `Not sent` or a declined delivery notice, anything else `outcome_unknown`.
  "In the inbox" is not a start. A byte-identical repeat is dropped by the client.
- **Same permission class.** A session in another permission mode class holds peer
  messages for its human (`waiting` / permission prompt) and may let them expire.
  Run the coordinator and module sessions with the program's `permission_mode` and
  the generated settings files (`crossSessionInbound: accept`).
- **Start proof.** `session transition` checks `CLAUDE_CODE_SESSION_ID`, the identity of the
  `CLAUDE_PID` process against the attachment and that this process is an ancestor of the
  transition itself, and stores them in the receipt. Run it as its own Bash call, exactly as
  given: the module's allow rule matches that command only. A Bash sandbox that hides the
  session process makes the transition refuse (no false start); the owner then decides.
  Tracked `.claude/` or `.mcp.json` changes in the new base require owner preparation.
  `session started --assignment ID --evidence '<the STARTED message>'` accepts that
  receipt plus the actual branch; the relayed message is stored as supporting evidence.
- **Watcher** runs inside the coordinator under its Monitor tool: `autonomy enable|resume`
  returns `monitor_required` with a command; start exactly one Monitor with it and
  `timeout_ms` 1800000. Silent ticks print nothing; each printed line is one actionable
  signal, an observation error or the stop. Monitor expires after at most 30 minutes:
  on the expiry notice run `autonomy resume` again and start the returned command
  (one model turn per expiry), then run `next --json` as a control tick. A second watcher process is refused. Without Monitor,
  a 10-minute `CronCreate` job that runs `autonomy status`/`next --json` is the fallback;
  check `CronList` on resume before creating one (recurring jobs expire after 7 days).
- **Compaction.** Slash commands inside messages are never executed. `session compact`
  marks the session as compacting and returns an owner instruction to type `/compact`
  in that window; the module's PostCompact hook (in the generated settings) writes a
  receipt, and a second `session compact` call confirms it. Until then reuse is blocked.
  `/clear` is never automated; when context is unsafe, prepare a new owner-launched session.

## Resume and watcher

`autonomy resume --coordinator THREAD --generation N` restores a missing watcher.
Only one watcher per program runs. After machine reboot, resume is required; no
system service is installed. Inspect `autonomy status` for pending signals/errors.
`autonomy pause` stops new assignments/wakeups; it does not stop existing workers.
Close and client switching also stop autonomous continuation.

A hard minimum between two wakeups is `autonomy enable --min-wake-seconds N` (default 0: off). A
changed set of actions cannot bypass it and nothing is observed inside it; the 30-minute
self-check waits for it too. The watcher writes each tick only over the exact state it read, so a
consume or a self-check record that lands during slow observations is never overwritten.

## External runs (0.19.0)

A coordinator that starts executors or reviewers itself (`codex exec`, `claude -p`, a wrapper
script), including a Claude Code coordinator, registers each run after its start:

```bash
python3 scripts/orch.py --workspace /absolute/program autonomy register-run \
  --wp WP-APP-01 --role implement --round 2 --cli codex --model MODEL --effort high \
  --pid PID --result-file /absolute/WP-APP-01-r2.last.md [--session-id ID] \
  --coordinator THREAD --generation N
# review: --role review --head FULL_SHA [--since OLD_SHA]
```

It needs a claimed coordinator, not enabled autonomy. The record holds the PID and its start
identity, CLI, model, effort, round and result file; a still-running previous run of the same
role refuses a second writer, and a review session ID that already reviewed the package is
refused (one review round, one new session). `autonomy review` needs an open round: run
`review-start` first; past the round limit both refuse. `next --json` then reports per run: live (waiting),
`answer_question` (the first non-empty result line contains `QUESTION`), `dead_without_result`
(the process exited, the file is empty), `review_result`, `revise` with the session advice, or
`review_completed` with the verdict; `stalled` covers registered runs even with autonomy paused.
`autonomy ack --wp WP --role R --evidence TEXT` marks the current result handled: it is not raised
again until the file changes or the package status changes, across restarts. A question is answered
with `orch.py answer <WP> --decision D-n --text "..."`: `next --json` then offers `continue_answered`,
and `autonomy launch --wp WP --revision-file reports/<wp>-answer-r<n>.md` continues the worker with
exactly that answer; a changed file is refused. The package goes back to `IN_PROGRESS` and keeps its
round. `autonomy stop`
stops a run by identity ([runtime](runtime.md#processes)).

## Fallback models (0.22.0)

`models.fallback` in `orch.yaml` maps a model to the models to try next, for example
`{opus: [sonnet], gpt-5.5: [gpt-5.4]}`. When an external or launched run ends on a limit or a
refusal (rate or usage limit, quota, overload, content filter, refusal in its result or error log),
`next --json` offers `fallback` with the next model and a ready `autonomy launch` (or `review`)
command; the choice is still recorded by that launch command. A run that ends for any other reason
never falls back.

## Claude Code coordinator launches (0.20.0)

A Claude Code coordinator starts executors and reviewers itself after the owner approves the
worker CLIs once:

```bash
python3 scripts/orch.py --workspace /absolute/program autonomy configure-local --continuation auto \
  --agent-cli codex --agent-cli claude --implement-cli codex --review-cli claude \
  --sandbox-mode workspace-write --claude-permission-mode auto --evidence "owner approved ..."
```

This writes the `claude:` block of `orch.yaml` (`agent_cli`, `implement_cli`, `review_cli`,
`sandbox_mode` of `codex exec`, `claude_permission_mode` of `claude -p`, `yolo`). Then `next --json`
offers `launch` for READY packages and `autonomy launch` / `autonomy review` work as for a Codex
coordinator: the same reservation, locks, prepared worktree (or disposable review clone), journal
and status. The prepared worktree gets the files listed in `.worktreeinclude` of the main checkout that
Git ignores in both places, as with `claude -w` (never over an existing file, never through a symlink);
review clones never get them. The worker runs as `codex exec` (reviews `--sandbox read-only`) or `claude -p`
(reviews without edit tools) in its own process group under a small wrapper that records the end
(`exit.json`); the final message goes to a result file whose first line carries READY, QUESTION,
BLOCKED, ACCEPTED or REVISE. The run is then an external run: `next --json` resolves it,
`autonomy ack` and `autonomy stop` apply. `claude -p` workers keep their session ID, so a revision
within the resume window continues it (`--resume`); `codex exec` revisions start fresh.

## Session economy (0.19.0)

`next --json` also returns `live_sessions` (executing packages, running reviews and declared
subagents against `session_policy.max_live`, default 8) and `coordinator_rotation` (advice to hand
the coordinator over after compactions, idle time or at a quiet point; the AUTONOMY signal repeats
it). Over the live limit, new dispatches and reviews wait. For a revision, `revise` carries
`session`: `resume` with the previous session ID while its round ended within
`session_policy.executor_resume_minutes` (default 60), otherwise `fresh` with an `orch.py brief`
command. `autonomy launch --revision-file F [--session auto|resume|fresh]` follows the advice: the
same CLI and model continue the previous Codex thread (`thread/resume`) or Claude session
(`--resume`); reviews always start a new session. `orch.py handoff` writes
`orchestration/handoff.md` for the next coordinator session, which reads it first in `resume`.

## Discover, attach and reuse

`session discover` reads live thread candidates in repository worktrees (Codex: the
App Server; Claude: `claude agents --json`). Names and cwd help locate candidates but
never authorize them. Attach one explicitly:

```bash
python3 scripts/orch.py --workspace /absolute/program session attach \
  --wp WP-APP-01 --thread MODULE_THREAD --worktree /absolute/worktree \
  --pid CLIENT_OR_SERVER_PID --evidence 'verified launch settings and process binding'
# Claude: also --model M --effort E as launched; the session needs a unique /rename name.
```

The PID confirmation records host and precise process start identity. Thread
creation identity, observed model/effort, program configuration, launch descriptor
and config-file hashes are bound to it. Unknown launch permissions/MCP settings
must be checked and confirmed once for that process; the API does not expose all
of them. Model/effort metadata is configured state, not per-turn execution proof.
Invisible in-session changes remain a limitation. Changed process, cwd, settings,
model/effort or configuration requires reconfirmation. Legacy `register` remains
available but does not make an old session trusted for automatic reuse.

Reuse requires a loaded idle session (approval/input waits are busy), its own
clean linked worktree in the configured Git checkout, no other registered writer,
and the previous package merged. The exact local HEAD must match the full accepted
PR head and live merged PR facts; a squash merge or deleted remote branch does not
make `HEAD...base` a lost-work test. Held locks/mandatory integration work still
block reuse. ACCEPTED alone is insufficient.

## Coordinator continuation

Research packages (`Execution: research`) follow [the research contract](research.md) with
either executor: `define_research`, `continue_research` within the round budget,
`review_research` once results return, `finalize_research` after an accepted or partial
verdict. For Claude, `continue_research` means the coordinator's own subagents: record
`research start` before them and `research result` for each answer. `/goal`, `/loop` and
`ScheduleWakeup` are welcome with a measurable condition and a limit
([goals and loops](research.md#goals-and-loops-claude-code)).

On resume, READY, review/verification results, lock/dependency changes and watcher
signals, run `next --json`. Use its compatible wave, then re-evaluate before every
assignment. Perform existing review/verify/delivery gates first where required.
Do not ask the owner to type `/dispatch`.

```bash
python3 scripts/orch.py --workspace /absolute/program next --json
python3 scripts/orch.py --workspace /absolute/program dispatch WP-APP-02 --dry-run --json
python3 scripts/orch.py --workspace /absolute/program dispatch WP-APP-02 --json \
  --coordinator THREAD --generation N
```

Results distinguish blocked, reuse candidate, needs new terminal, assigned,
queued, started and unknown outcome. For a new terminal, the coordinator invokes
`dispatch WP --owner-launch --coordinator THREAD --generation N` to reserve the
slot/locks and print the final owner launch command. The owner runs only that
command. `ask` leaves reuse for an explicit policy decision; `never` always uses
the new-terminal path. Do not silently change the owner's selected policy.

Dispatch atomically reserves the session, slot, locks and stable assignment ID,
then queues TASK outside the state transaction. Queue success is not start.
The recipient reads the full WP and instructions, preserves a short handover,
then runs the supplied `session transition` command **in its current worktree**.
It verifies the old HEAD, fetches the base, switches to the new branch and prepares
it. It writes only a technical runtime receipt, not coordinator documents. The
recipient echoes `STARTED assignment_id=...`. The coordinator runs
`session started --assignment ID --coordinator THREAD --generation N`; this reads
the assistant acknowledgement, receipt and actual branch before IN_PROGRESS.
Repeated TASK/transition continues the same assignment, not a new job.

For split preparation use `session assign --wp WP`, then `session send
--assignment ID`, with coordinator/generation flags. A read-only scout may gather
heavy environment/MCP facts; its report cannot override current CLI checks.

## Recovery and context

`session reconcile --assignment ID --coordinator THREAD --generation N` checks
recipient output and Git. A user-message echo is not an acknowledgement. Unknown
sends retain reservation and locks; neither automatic retry nor OWNER HANDOVER is
safe. A sender returning after an early STARTED never lowers the assignment state.
A reserved assignment with no send intent may transfer to the new coordinator.

`autonomy release` ends coordinator ownership. `autonomy recover` requires a new
process/session binding plus `--previous-stopped` with concrete owner-confirmed
recovery evidence. Lease expiry alone never authorizes takeover. Old generations
cannot allocate/send. Reconcile their pending sends before replacement work.

For a not-yet-started assignment, `session cancel --assignment ID --evidence ...`
with coordinator/generation flags requires the confirmed recipient process to be
gone and its thread idle/notLoaded. It marks the assignment cancelled, preserves
the outbox, releases its locks and returns DISPATCHING to READY. Do not use it to
discard work from a started package. Stale queued TASK fails its cancelled-ID check.

A crash during branch switching resumes actual Git facts. A crashed setup command
is not replayed blindly. Inspect effects, then use `session recover-transition
--assignment ID --evidence ...` with coordinator/generation flags while the
recipient is idle, and send a targeted instruction to retry that same transition.
Do not create a replacement assignment.

`session compact --thread MODULE_THREAD --coordinator THREAD --generation N`
(Codex) uses `thread/compact/start` on the owning server and requires a completed
contextCompaction event. It subscribes only to an already-loaded idle runtime,
without model/permission overrides. Unknown completion blocks reuse until checked
and explicitly reconfirmed with attach. Never send literal `/compact` as proof,
never automate `/clear`; prepare a new owner-launched session if context is unsafe.

Ordinary wakeups are keyed on coordinator actions and observation errors. Worker
turn history, unrelated Git progress and PR check timestamps do not bypass
`interval_seconds`. A changed action, delivery-relevant PR fact or observation
error can wake the coordinator on the next poll. Owner-only reminders use six
times the interval. The last notification key and reminder deadline survive
watcher restarts. An upgrade from legacy watcher state can emit one early signal
when its saved observation fingerprint has changed. Codex's independent
30-minute self-check can share a signal with a due reminder.

Watcher signals contain a stable ID. The coordinator runs the provided
`autonomy consume --signal ID --coordinator THREAD --generation N` before acting.
It checks current pause/closed state; a stale signal grants no authority. Busy
coordinators accumulate one coalesced signal, not repeated turns. A crash after
send intent keeps the pending signal; inspect recipient history and consume that
ID on resume rather than sending another wakeup blindly.

Periodic Git/PR/CI/file/session observation is allowed. Empty “how is it going?”
messages are not. Report owner decisions, permission waits, observation failures,
real deadlocks and completion; ordinary pending CI is a wait, not a deadlock.
Merge/stand/PROD delegation, database restrictions, sandbox and approvals remain
unchanged. No new product initiatives or automatic terminal creation are allowed.


## Historical Linux observation and rejected MCP bridge

Legacy Linux autonomy remains unavailable in the historical workspace-write/on-request observation profile; the explicit private owner is a separate mode.
A hidden PID namespace can report ENOENT for a live host process; denied access is
not evidence of exit. Cancellation now distinguishes live, positively proven exited
and unavailable observation. The last state retains the assignment, outbox, slot and
locks. Old Linux confirmations lack PID-namespace evidence: reattach/recover explicitly;
do not force-cancel or use lease expiry as a substitute for observation.

A maintainer's isolated STDIO prototype found thread/turn metadata in CLI 0.154.0 and
0.165.0, but that metadata is not a session credential. In the macOS test profile a
module shell could reach the same App Server and use `mcpServer/tool/call` with forged
metadata naming the coordinator. The MCP process still had the correct native parent.
No privileged bridge is shipped. A safe caller-binding API/boundary must be proven
before host operations are implemented. Do not relax sandbox/approvals, enable legacy
Landlock, expose raw RPC, or start a second resume process to work around this refusal.
The explicit paid repository probe is `scripts/probe-orchestrator-codex-mcp.py`;
it exposes only a read-only metadata tool and never dispatches work.
