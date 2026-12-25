# Pepper Orchestrator

> With the plugin installed in Codex CLI, type `$pep`, select `$pepper-orchestrator:plan`, then describe your task. The picker lists all 13 modes and the main skill. With the standalone skill ZIP, invoke the main skill and type the mode after a space.

> In 0.16.1, Codex loads the entire skill entrypoint. Client-specific instructions are in the [Codex workflow](skills/pepper-orchestrator/references/codex.md) and [Claude workflow](skills/pepper-orchestrator/references/claude.md).

> Since 0.14.0: explicit private-owner launch for autonomous Codex scheduling on Linux/macOS with workspace-write and on-request approvals. See [setup, permissions and recovery](skills/pepper-orchestrator/references/private-owner.md) and the [acceptance report](../../docs/validation/pepper-orchestrator-0.14.0-private-owner.md). Native Codex 0.165.0 is required for this mode.

> Local session reuse and autonomous dispatch remain opt-in. Existing CLI/manual and Claude Code workflows are retained; Windows has core/native smoke coverage only. See the [changelog](CHANGELOG.md).

> **Preview (0.23.0).** Modes `init`, `plan`, `dispatch`, `review`, `verify`, `deliver`, `release`, `resume`, `owner`, `decide`,
> `close`, `reopen`, `report`;
> streams in one repository with worktrees and locks; cloud sessions; generated session settings.
> Formats and commands may change before 1.0.0.

Portable Agent Plugin for the single-orchestrator (hub-and-spoke) method: one orchestrator
session plans work that spans several repositories, writes work packages for module sessions,
verifies their results and keeps all state in versioned Markdown files. Merge, deploy, production
and database writes stay with the owner, as ready one-line commands.

Installation and update models: [English guide](../../docs/installation-and-updates.md) ·
[Русская версия](../../docs/installation-and-updates.ru.md).

```text
/plugin marketplace add ITSalt/PepperSkills
/plugin install pepper-orchestrator@pepperskills
```

## Codex private owner on Linux/macOS

Download the [0.23.0 preview release](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.23.0) and verify the ZIP against `SHA256SUMS`. Live private-owner acceptance was recorded for 0.14.0; the private-owner guide describes that separate runtime. Follow the [private-owner guide](skills/pepper-orchestrator/references/private-owner.md) to install outside module worktrees, declare the fixed coordinator/modules and run a zero-model preflight before launch. This explicitly starts its own App Server; it does not attach to an existing desktop chat.

Git preparation stays inside each module sandbox. The owner grants each exact native permission request through the owner console; permissions are scoped to the turn. Merge, deployment and production decisions remain with the owner. Upgrading a running owner requires stopping it and an explicit migration; `--resume` requires unchanged code/configuration.

## Codex CLI on Windows

[Download 0.23.0 preview](https://github.com/ITSalt/PepperSkills/releases/tag/pepper-orchestrator-v0.23.0).
Use Python 3.12+, Git, GitHub CLI (`gh`) and Codex CLI (tested: 0.154.0).
In PowerShell, install the native plugin:

```powershell
codex plugin marketplace add ITSalt/PepperSkills
codex plugin add pepper-orchestrator@pepperskills
codex plugin list --json
```

Restart Codex and ask: "Use Pepper Orchestrator. Initialize a Codex program with
local module sessions and shell powershell." The owner launches the commands
printed by dispatch. The model remains your configured default. Codex has its own
[workflow](skills/pepper-orchestrator/references/codex.md); the short commands and
Claude permission settings described below belong to Claude Code.

To update an existing installation, run `codex plugin marketplace upgrade pepperskills`
and `codex plugin add pepper-orchestrator@pepperskills`, then restart Codex and check
version 0.23.0. Preserve customized files. A manual ZIP installation and a Windows
acceptance checklist are in the [Windows guide](WINDOWS.md).

## Use

Say "plan X by the single-orchestrator concept", or use the short commands:

| Command | What it does |
|---------|--------------|
| `/pepper-orchestrator:init <program>` | workspace `features/<program>/` and `orch.yaml` |
| `/pepper-orchestrator:plan <task>` | facts -> plan -> work packages -> owner questions |
| `/pepper-orchestrator:dispatch <WP>` | checks overlaps and locks, prints the start command |
| `/pepper-orchestrator:review <WP> [PR]` | automatic findings, reviewer agent, verdict, report |
| `/pepper-orchestrator:deliver <WP>` | trusted delivery (confirmed at init): gates, merge, stand, verification |
| `/pepper-orchestrator:release --plan\|--check\|--apply` | production by a release sheet (by your decision): gates P1-P7, promote, prod verification |
| `/pepper-orchestrator:verify <WP> --env test\|prod` | deploy run, served version, verify commands, live scenario |
| `/pepper-orchestrator:resume` | read state, reconcile with reality, next step |
| `/pepper-orchestrator:owner` | owner queue as commands; on "done" verify and close |
| `/pepper-orchestrator:decide <text>` | record D-n / A-n / Q-n or open an owner question P-n |
| `/pepper-orchestrator:close [result]` | goal reached: completion check, closeout report, archive |
| `/pepper-orchestrator:reopen <reason>` | reopen a closed program whose goal is not reached |
| `/pepper-orchestrator:report [what]` | report a defect of the plugin: anonymized record, Issue after your yes |

Version 0.23.0 is a preview (stages 2a-2e, 3a, 3b, 3e, 3c, 3d). Modules can be whole repositories or areas and
domains of one repository: each stream runs in its own worktree (`claude -w`), shared paths and
resources are held by locks, merges into one repository go through a queue. `review` runs a
read-only reviewer agent with a disposable clone on the first submission and reads the revision diff
on resubmissions. `verify` checks the stand and production by facts. The retro mode and PreToolUse
guards come in later versions; until then the skill follows the concept for those steps by
instructions.

## Typical workflows

Locally use the short commands (`/pepper-orchestrator:plan ...`); in a cloud session, where plugin
commands are not installed, call `/pepper-orchestrator <mode> ...` or use a phrase.

1. **New program, separate home repository.** `init <program>` (confirm the shown settings) -> `plan <task>` -> answer the
   owner questions with `decide` -> `dispatch <WP>` -> the owner starts the module session with the
   printed command or prompt -> the session opens a PR -> `resume` finds it -> `review <WP>` ->
   the orchestrator merges by the gates (or you do, when you kept that level: "R-n done" to `owner`).
2. **New program in the cloud, one repository.** Start a cloud session on the base branch and run
   `/pepper-orchestrator init <program> --in-repo <repo-id>`: it creates and pushes branch
   `orch/<program>`. From then on **every** orchestrator cloud session starts on
   `orch/<program>` (choose the branch when starting the session).
3. **Every next session.** Run `resume`: locally in the home repository, in the cloud on
   `orch/<program>`. `init` is not needed again; on an existing workspace the skill switches to
   `resume` by itself. The first message for a new session is in
   `orchestration/bootstrap-prompt.md`.
4. **A plan already exists.** Give its text or path to `plan`: it turns it into work packages. Running
   `plan` again is a re-plan: IDs are kept, packages are added or cancelled.
5. **New work in an existing program.** `plan <task>`, not `init`.
6. **Module sessions.** `dispatch` prints a terminal command (`claude -w <slug>` for a stream of a
   shared repository) or a prompt for a new cloud session on the base branch. The module delivers a
   PR with the package id in its body. The orchestrator learns readiness from a READY message
   where messaging works, otherwise from the PR and the pushed branch (`resume`, `orch.py ready`).
7. **Owner queue.** `owner` shows actions and questions as commands; "R-3 done" makes the
   orchestrator verify and close; `decide <text>` records the owner's answers.
8. **Parallel streams in one repository.** Modules can be areas or domains of one repository with
   their own paths; shared paths and resources are taken by locks, merges go through a queue
   (concept, sections 7 and 12).
9. **Update.** Locally in a terminal `claude plugin update pepper-orchestrator@pepperskills`, or in a
   session `/plugin` -> Installed -> the plugin -> Update now; auto-update is off by default for
   third-party marketplaces such as this one. In the cloud change the comment line of the
   setup-script fragment below, so the environment rebuilds.
10. **Goal reached -> `close`.** One program, one goal: when the completion condition in
    `PLAN.md` holds, run `close` (it checks packages, PRs, locks and owner items by facts; carry
    leftovers with `orch.py owner carry <id> "<reason>"`), then start the next goal as a new
    program with `init`. In-repo, the owner runs the printed tag and branch-deletion commands.
11. **Checking the stand and production by facts.** After you merge (and the stand or production
    deploys), `verify <WP> --env test` checks the deploy run for the merge commit, the version the
    environment serves (`version_url`) and the repository's read-only `verify_test` commands, then
    walks the package's acceptance criteria as a live scenario. PASS gives `VERIFIED_TEST` (after a
    release, `--env prod` gives `PROD`); FAIL keeps the status and writes a defect to `bugs/`.
    `orch.py verify --list` shows what waits; only `VERIFIED_TEST` packages go into a release.
12. **A stream got a refusal.** The session does not work around it: it sends
    `QUESTION <WP> :: denied: <exact text> :: ref=<command>`. The orchestrator answers on the facts:
    a narrow rule that is missing (a test command, a generator) goes into `orch.yaml` and
    `orch.py settings <module>`, then the session is restarted with the same command (or you answer
    the prompt in its window); an action only the owner does (merge, deploy, production) becomes an
    owner item. "Classifier unavailable" is not a verdict: the session retries later.
13. **Trusted delivery.** You confirm at `init` who merges and deploys; the default is the orchestrator
    (change: `decide`, then `orch.py delivery set <level> owner|orchestrator --decision D-n`; programs
    created before 0.23.0 without a `delivery` block keep you). The orchestrator delivers each accepted package: `orch.py accept <WP> <sha> --report <review>` pins the reviewed revision,
    `deliver --check` shows gates G1-G10 by facts (accepted revision, PR head, checks, mergeable, merge
    queue and locks, repository checks, blocking owner items, graph check, still enabled and no hold),
    `deliver --apply` merges with the repository's own method (never `--admin`), waits for the stand
    deploy run, verifies it and sets `VERIFIED_TEST`. A failure puts delivery on hold with a defect and
    the REVISE text; `orch.py hold "<reason>"` or `delivery.<level>: owner` stops it at any time.
    Every delivery is a row in `release/deliveries.md` (in your language, with prod and rollback
    columns).
14. **Trusted release.** You confirm production and production migrations at `init` too; the default is the
    orchestrator, `--delivery prod=owner` keeps both with you. In a program without a `delivery` block
    production stays yours until you hand it over, best after two clean batches on the stand (`decide`, then
    `orch.py delivery set prod orchestrator --decision D-n`, and `prod_migrations` separately). `orch.py release --plan`
    writes `release/release-sheet-<date>.md` (the `VERIFIED_TEST` packages, the SHA each passed the
    stand at, migrations, open defects, steps you could also run yourself); `release --check` shows
    gates P1-P7 by facts (the same SHA as the stand and nothing the stand never saw, all packages
    `VERIFIED_TEST`, no open high defect, migrations reviewed and backed up or your item, release
    window and daily limit, still enabled and no hold); `release --apply` promotes by a PR
    integration -> prod (or a fast-forward push from a clean clone), waits for the prod deploy run,
    verifies every package and sets `PROD`, with an FYI line in your queue. A failure holds every
    delivery; `rollback_prod` runs only for a batch without migrations, otherwise you get the
    rollback command. The orchestrator never rolls back a database. With `release_policy:
    per_package` every package gets its own sheet right after `VERIFIED_TEST`.
15. **The plugin broke - report it.** When the plugin itself is wrong (a script error, a wrong
    generated rule), the orchestrator keeps the program going with a workaround and runs `report`:
    `orch.py report --check` writes an anonymized `bugs/PLUGIN-BUG-<n>.md` (names of your program,
    modules, sessions and repositories, paths, addresses, e-mails, tokens and the terms of your
    gitignored `.private-terms.local` become placeholders) and shows the Issue text. After your
    explicit yes, `orch.py report --apply --confirmed` comments on a matching Issue in
    ITSalt/PepperSkills or opens a new one (labels `bug`, `from-agent`, `needs-triage`); with
    `bug_reports: auto` and your decision D-n it sends without asking. Security problems go through
    SECURITY.md. `resume` lists the reports and says when a newer plugin version is available.

## Session permissions and permission mode

- **Permission mode.** `init` asks which mode the program's sessions run in (`auto` recommended,
  or `acceptEdits`, `default`, `dontAsk`, `bypassPermissions`) and writes `permission_mode`.
- **Settings files.** `orch.py settings all` writes `orchestration/settings/<module>.json` for every
  local module and `orchestrator.json`: narrow allow rules (reading the repository and the
  workspace, `cat`/`grep`/`rg`/`sed -n`/..., git status/diff/log/add/commit/switch, `gh pr
  create`, the module's tests, checks and worktree setup verbatim), deny rules (merge, force
  pushes and pushes to the base in their usual forms, `gh workflow run`, `gh release`, production
  MCP servers and deploy commands, editing the orchestrator workspace, forbidden methodology commands as
  `Skill(<name>)`), owner checkpoints as ask rules (`checkpoints`, default `deploy_test`),
  `autoMode.environment` (`$defaults` plus the trusted repository) and
  `crossSessionInbound: accept`. There is no allow rule for `git push`: a `*` tail would also match
  `<branch>:<base>` and force flags, so pushes go to the classifier (or ask you with the `push`
  checkpoint). The command is idempotent; your own additions go to
  `<name>.local.json`, which it never touches and `dispatch` never passes.
- **Start commands.** `dispatch` adds `--permission-mode <mode> --settings <absolute path>` to every
  local start command and refuses while the file is missing; `init` prints the orchestrator's
  command: `cd <workspace> && claude --name <program>-coord --permission-mode <mode> --settings
  orchestration/settings/orchestrator.json`. Cloud sessions take their permissions from the cloud
  environment.
- **Message delivery.** Without `crossSessionInbound: accept`, messages between sessions of
  different permission classes (bypass against auto, acceptEdits, dontAsk, default) wait for your
  approval in the receiver's window and are dropped after 5 minutes. Alternative for all your
  sessions: `/config` -> "Messages from your other sessions" -> accept. The protocol never relies on
  messages: READY is also found by the PR and the pushed branch.
- **Worktrees without secrets.** `worktree_setup` holds dependency installs and generation only.
  The gitignored files a worktree needs go into `.worktreeinclude` in the repository root (Claude
  Code copies them into each new worktree; `init` proposes its content as an owner question), and
  on macOS and Linux `.claude/settings.local.json` is read from the main checkout by every worktree (on
  Windows it is not; the session rules always come from `--settings`). `lint` warns about
  `cp`/`rsync`/`ln` of `.env*`, secret, key or certificate directories and `.claude/`.
- **On-demand locks.** A resource `{name: ci-gate, mode: on-demand}` is not held for the whole
  package: the session sends `LOCK ci-gate`, the orchestrator takes it with `orch.py lock acquire`
  (or queues the package), and `UNLOCK` or READY gives it back; `lint` warns about a lock held longer
  than `lock_stale_hours` (default 4).
- Rules are guard rails for the usual command forms (`git -C . push` is not `git push`), not a
  security boundary: branch protection and hooks are.

## Windows

- **Rule paths.** Settings files use the form Claude Code documents for Windows: paths are normalized
  to POSIX before matching, so `C:\projects\x` becomes `//c/projects/x` in `Read`/`Edit` rules.
  Network (UNC) paths are refused: map the share to a drive letter or work from a local clone.
- **Commands.** Bash rules match the command text, so run the scripts with forward slashes, exactly
  as the rules write them: `python3 C:/.../scripts/orch.py ...`; the orchestrator's settings also
  allow `python ...` and `py -3 ...` (on Windows `python3` may be missing).
- **Shell.** `init` asks on Windows whether you start sessions from PowerShell or bash and writes
  `shell: powershell` for PowerShell; `init` and `dispatch` then print `cd "<dir>"; claude ...`.
- **Worktrees.** On Windows a worktree does not read `.claude/settings.local.json` of the main
  checkout; the plugin passes every session's rules with `--settings`, so nothing is to be copied.
- Output and process text are UTF-8 whatever the code page (since 0.9.1): `PYTHONUTF8` and
  `PYTHONIOENCODING` are no longer needed.
- Native Windows CI covers the shared runtime, Codex plugin installation and PowerShell launches.
  PowerShell-specific forms of Claude Bash permission rules remain outside this release.

## Models and environment

- **Session kind.** `init` asks you whether module sessions run locally (recommended) or in the
  cloud; cloud needs the name of your cloud environment. An orchestrator running in the cloud
  works only with cloud sessions.
- **Implementer model.** Each work package has Model, Effort and Model reason, filled from
  `orch.yaml` (`models.implement`, module `model`/`effort`); the orchestrator recommends `opus` +
  `high` for risky packages (`orch.py model <WP> opus --effort high --reason "..."`). Local start
  commands carry `--model`/`--effort`; cloud packages come with a block naming the environment,
  model and effort and a claude.ai/code prefill link. Before the last rework the orchestrator
  suggests a restart on `models.escalate`.
- **Do not** type `/model <name>` with an argument in a local session to switch a module: it
  becomes your default for every new session. Use the start flags or the `/model` picker with `s`.
  Do not set `ANTHROPIC_MODEL` in a cloud environment shared with the orchestrator, and keep
  secrets out of environment variables.
- **Subagent roles.** `orch.yaml` `roles` sets the model and effort of every subagent role:
  `scout`, `analyst` and `verifier` default to `sonnet`, `reviewer` and `critic` to `opus` + `high`
  (`orch.py roles` prints the table). The orchestrator passes them on every call, so a subagent
  never silently inherits the orchestrator's model.
- **Review policy (0.23.0).** The reviewer rates every finding by impact (critical, high, medium, low),
  real-life likelihood (from logs or reasoning) and origin on [one scale](skills/pepper-orchestrator/references/severity.md).
  Critical and high findings of the PR are always fixed; weaker ones only when they happen almost always, otherwise
  they go to `review-backlog.md` and become a separate fix wave (`orch.py findings wave`). A package gets at most
  3 review rounds, counted by the script. What is left then goes to the backlog and the program moves on, or waits
  for you. Deferred critical and high findings block production until fixed or waived by your decision. All of it
  is `review_policy` in `orch.yaml`.
- **Confirmed setup (0.23.0).** `init` shows every setting with its default and creates nothing without your
  answer. By default the orchestrator merges, deploys the stand, releases to production and runs production
  migrations through the gates; keep any level with `--delivery prod=owner`. Existing programs keep their settings.
- **Fixes (0.22.1).** Launched workers no longer block the next launch and continue after an answered
  question; launched worktrees get the `.worktreeinclude` files; lock queues survive an acquire;
  deploy and rollback commands get `ORCH_SHA`, `ORCH_WP` and `ORCH_ENV`.
- **Closing and ergonomics (0.22.0).** An owner-approved batch (`deliver --batch ... --decision D-n`)
  merges in order, deploys the stand once and still verifies each package. Owner revision documents
  become tracked items (`revisions import|set|summary`). `close` collects backlog candidates from
  review non-blockers, assumptions to revisit and open revisions. Also: `inflight`, fallback models
  after limits and refusals, analysts plus a critic in planning, customer questions closed by
  `decide --question`, `decide --file`, the `HOLD` status.
- **Review and acceptance quality (0.21.0).** Acceptance criteria keep plan IDs (`[AC-n]`) and are
  frozen at dispatch: only a decision naming `WP-X AC-n` narrows one. `review-finish` closes a round
  from the reviewer's result at the PR head and fills the report; `accept` refuses a report with
  template placeholders. Also: coordinator acceptance for owner-allowed package classes, a trial
  merge with the base at review, shared ledgers through fragments (`ledger apply`), generated files
  proved by regeneration, `scope add`, `answer`, and path-closure hints.
- **Claude Code coordinator launches (0.20.0).** After the owner approves worker CLIs
  (`autonomy configure-local --agent-cli codex --agent-cli claude ... --evidence`), a Claude Code
  coordinator starts executors and reviewers with `autonomy launch` / `autonomy review`: `codex exec`
  or `claude -p` in the prepared worktree or a disposable review clone, observed and stopped by
  process identity, with the verdict on the first line of the result.
- **Short sessions (0.19.0).** `session_policy` in `orch.yaml`: one coordinator session per wave or
  per day (`orch.py handoff` writes `orchestration/handoff.md`, the next session resumes from it);
  an executor continues its previous session only within an hour of that round, otherwise starts
  fresh from `orch.py brief`; every review round is a new session; `max_live` (default 8) limits
  live sessions of all roles. Processes the coordinator starts itself (`codex exec`, `claude -p`)
  are recorded with `autonomy register-run` and stopped only with `autonomy stop`.

## Cloud sessions

Cloud sessions (claude.ai/code) do not install plugins from project settings, and a session must
not write to `.claude/`. Give them the skill through the cloud environment's **setup script**,
which runs before Claude starts; files it writes stay in the environment:

```bash
# pepper-orchestrator skill (PepperSkills); change this comment to refresh the cached environment.
# A failure here must not block the environment: the subshell reports it and setup continues.
(
  set -e
  pepper_dir="$HOME/.cache/pepperskills"
  if [ -d "$pepper_dir/.git" ]; then
    git -C "$pepper_dir" pull --ff-only -q
  else
    git clone -q --depth 1 https://github.com/ITSalt/PepperSkills "$pepper_dir"
  fi
  bash "$pepper_dir/scripts/install-skill.sh" pepper-orchestrator
) || echo "pepper-orchestrator: skill not installed; setup continues" >&2
```

A non-zero exit of a setup script stops every session of the environment from starting, so the
fragment never fails: a clone or install error is printed and setup goes on without the skill.
`install-skill.sh` is idempotent: it copies `plugins/<name>/skills/<name>` into
`~/.claude/skills/<name>` (or `--dest`) and prints the version. The environment is cached after
the first run, so the skill is refreshed when the setup script changes or the cache expires.

In a cloud session there are no plugin commands: call `/pepper-orchestrator <mode> <arguments>`
(for example `/pepper-orchestrator resume`) or use a phrase. A cloud program keeps its workspace
in the repository on branch `orch/<program>` (`init --in-repo`), module sessions are cloud sessions
started from the prompt `dispatch` prints, and readiness is found by branches and pull requests.

## When it fits

At least two repositories or roles, more than one session of work, production and regression risk,
owner decisions along the way. For one change in one repository it is overhead. Details and
boundaries: [concept](skills/pepper-orchestrator/references/concept.md).

## Layout

| Surface | Location | Portability |
| --- | --- | --- |
| Skill (core) | `skills/pepper-orchestrator/` | any agent that reads files and runs Python 3 |
| Workspace CLI | `skills/pepper-orchestrator/scripts/orch.py`, `safe_edit.py` | standard library + git |
| Templates (en, ru) | `skills/pepper-orchestrator/templates/` | portable |
| Verification | `scripts/verification.py`, `templates/<lang>/verify-report.md` -> `reports/verify-*.md` | standard library + git; gh for runs |
| Session settings | `scripts/session_settings.py`, `templates/settings/*.json` -> `orchestration/settings/*.json` | Claude Code settings format |
| Short commands | `commands/` | Claude Code adapter |
| Agents `orchestrator-reviewer`, `orchestrator-verifier`, `orchestrator-scout` | `agents/` | Claude Code adapter; elsewhere the same brief goes to any subagent |
| Plugin manifest | `plugin.json` | canonical; client manifests are generated |

Clients without cross-session messaging work too: the owner relays the one-line pointers, and
`resume` learns about pull requests from `gh pr list`.

Self-test: `python3 skills/pepper-orchestrator/scripts/selftest.py`.

## Codex CLI and shared local runtime

Codex uses its own skill entrypoint, native roles, launch arguments and Git worktree
preparation. Claude commands and agent methodology remain supported. Both clients
share atomic local ID reservations and recoverable state writes. See the
[Codex workflow](skills/pepper-orchestrator/references/codex.md) and
[runtime and migration guide](skills/pepper-orchestrator/references/runtime.md).
The same program switches clients sequentially; mixed writers and distributed
numbering are outside this preview.
