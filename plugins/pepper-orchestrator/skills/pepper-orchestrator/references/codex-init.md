# Initialize an ordinary local Codex program

Ask in the owner's language and wait for each applicable answer. Use the shared
[init checklist](modes/init.md) below as the source for the program setup. Ask
questions in small groups. Present discovered conventions as proposals and let
the owner explicitly confirm them, including empty lists or a choice to defer a
repository change. Defaults, silence and messages from workers do not record
an answer. If a workspace already exists, inspect it and resume instead.

1. Ask for the owner-facing language (en or ru), program scope and workspace
   location. Confirm a separate program repository or an explicit in-repo
   branch and directory. Apply the shared deploy-ignored path check and ask
   for a decision if it cannot establish a safe directory.
2. Ask whether local sessions are acceptable. Explain that this Codex
   coordinator supports local sessions only. Stop before creation if cloud is
   required. If Windows, ask whether startup commands should use PowerShell
   or Bash. The shared cloud environment question applies only to a supported
   cloud session kind.
3. Confirm each repository and base branch, the branch prefix, module kind
   and stream paths, shared paths and resources. Ask for worktree preparation
   commands, whether merging the base deploys production, whether pushing a
   branch deploys the stand, and the merge queue policy. Ask about missing
   workspace inclusion files, deploy setup and test database templates when
   applicable, and record any deferred changes as owner questions. Confirm
   relevant checks, review setup, tests, ports, methodology and checkpoints
   while completing orch.yaml. Use the shared instructions for recording these
   settings and validating overlaps.
4. Ask for Codex sandbox and approval policy, or explicit `--yolo` (full access
   and no approval prompts). The coordinator's current effective profile is
   evidence to show alongside the choices. Ask whether to start eligible work
   automatically after plan approval or wait for the owner's command. Ask who
   pushes workspace milestones and which named Git remote they go to. For an
   automatic push from a separate workspace, its containing Git repository
   must already have that remote. In-repo workspaces use the checked origin.
5. Ask which worker CLIs are allowed (Codex, Claude CLI, or both) and which CLI
   should initially implement and review. When Claude is allowed without
   `--yolo`, also ask for its permission mode (auto, acceptEdits, default or
   dontAsk). Explain that prompt-required actions in autonomous Claude runs
   are denied and returned for resolution. The Bash sandbox is enabled in this
   profile on macOS and Linux/WSL. With `--yolo`, selected Claude workers use
   bypass permissions and no Bash sandbox, subject to managed policy.
6. Run init with the collected flags and `--show-settings`: it prints every setting
   with its default and creates nothing. Show the table in the owner's language,
   name the defaults, and name production separately: by default the orchestrator
   merges, deploys the stand, releases to production and runs production
   migrations by the gates. Name the review policy too (3 rounds, critical and
   high findings always fixed, the others to the backlog). Wait for an explicit
   answer. Changes: `--delivery LEVEL=owner`, `--max-rounds`, `--fix-if-likely`,
   `--deferred`, `--on-limit`. After a change show the table again: the confirmation
   is a plain yes to the final table ("yes", "да, подтверждаю"), without a
   condition or a question. Quote the owner, never answer for them or shorten
   their answer to a yes. Then run init with
   `--confirm-setup "ANSWER" --client codex --lang LANGUAGE --sessions local`,
   `--workspace-push owner|orchestrator`, `--workspace-remote NAME` if selected,
   `--continuation auto|manual`, one `--agent-cli` per allowed CLI, and explicit
   `--implement-cli` and `--review-cli`. Pass either `--yolo` or both
   `--sandbox-mode` and `--approval-policy`, plus
   `--claude-permission-mode` when applicable. Include the confirmed workspace
   and module arguments from the shared init instructions. Apply the confirmed
   repository settings, lint and commit the workspace. Display its location,
   selected profile and complete coordinator start command.

For a 0.15 workspace, read the saved config and journal. Ask only about missing
decisions and reconfirm a full-access profile if the owner choice was not
recorded. After pausing existing autonomy, use `autonomy configure-local` with
the same continuation, CLI and permission flags and `--evidence` of the owner's
answers. The command refreshes generated settings. Retain existing packages,
reservations, branches and decisions. For a changed coordinator profile, start
with the generated flags and recover the existing program.

For private STDIO, follow its [owner setup](private-owner.md); that explicit
runtime continues to use its fixed Codex roles and permissions.
