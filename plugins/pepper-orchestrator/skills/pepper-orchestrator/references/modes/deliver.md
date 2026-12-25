# Mode: deliver

Follow [the shared delivery and final acceptance contract](../delivery-safety.md).
Automatic PASS alone never grants VERIFIED_TEST/PROD; complete `verify finalize`.

Trusted delivery: the orchestrator merges an accepted package and runs the stand, the way the owner
would, only when the owner handed these levels over by a decision. Argument: `<WP>`, or `--check
<WP>` for the gates only.

## Who delivers

`orch.py delivery show` tells it. A program created since 0.23.0 has the answer of init: by default the
orchestrator holds all four levels, confirmed by the owner in D-1; do not ask again. A program without a
`delivery` block, or with a level the owner kept, leaves that level with the owner. To hand such a level
over, ask with `decide` (P-n, owner format):

> Should the orchestrator merge accepted packages and run the stand for you? (a) merge and stand:
> the orchestrator merges each accepted PR with the repository's method, waits for the stand deploy,
> verifies it by facts and stops at the first failure (recommended for a new program after two clean
> batches); (b) merge only: you deploy and verify the stand; (c) nothing: you merge and deploy, as
> now. Production is a separate decision later (`release` mode).

Record the answer (`orch.py decide D "..." --closes P-n`), then
`orch.py delivery set merge orchestrator --decision D-n` (and `stand`). D-1 hands over only
the levels it names. A level goes back with `orch.py delivery set <level> owner`. Where a merge deploys
production (`base_deploys: prod`), `deliver` also needs the `prod` level and no open critical or high
deferred finding of the package; a package with migrations is backed up and merged there by the owner,
because `deliver` makes no backup. Then `orch.py settings orchestrator` and a restart of the
orchestrator with its start command: the settings follow the levels (run and PR facts, the stand
commands verbatim); the plugin never edits a running session. `gh pr merge` stays denied in every
session: a merge happens only inside `orch.py deliver --apply`, never by a direct call.

The deploy command must be non-interactive: a script that asks for a TTY confirmation fails under
`deliver` (stdin is closed) and the level stays the owner's; never work around the confirmation.

## Steps for a package

1. **Accept the revision.** After a review verdict ACCEPTED:
   `orch.py accept <WP> <PR head sha> --report reports/<wp>-review-<date>.md`. `deliver` merges only
   this SHA; new commits after the review need a new review (gate G2).
2. **Merge queue.** With `merge_policy: sequential`, `orch.py merge add <WP> --pr <url>`; only the head
   of the queue is delivered, and only after the previous merge is `VERIFIED_TEST` (or
   `--after-failure D-n` once: a decision recorded in decisions.md, written to the journal and the ledger).
   **Feature integration (0.20.0).** When packages merge into a feature or integration branch and
   are verified together, the owner decides it once instead of an `--after-failure` per merge:
   `orch.py delivery set feature-integration on --decision D-n` (needs `merge: orchestrator`;
   `off` restores the wait). G5 then lets the next merge go without the previous `VERIFIED_TEST`;
   the queue order, the locks and every other gate stay; the ledger says "feature integration by
   D-n". After the group, run `orch.py verify <WP> --env test` and the live finalization for each
   merged package: nothing reaches `VERIFIED_TEST` or production without it.
   **Batch (0.22.0).** Only by an owner decision: `orch.py deliver --apply --batch WP1,WP2,...
   --decision D-n` (`--check --batch` first). Every package passes its own gates; merges go in the
   queue order and the first failure stops the batch; inside the batch G5 does not wait for the
   previous member's verification; the stand is deployed once, on the last merge; the composition
   (packages, merge SHAs) goes to `release/batch-<date>-<n>.md`; then `verify <WP> --env test` for
   each package: nothing reaches `VERIFIED_TEST` without its own verification.
3. **Gates.** `orch.py deliver --check <WP>` (`--json` for machines) prints G1-G10 with facts, then
   "Next, in order" with a ready command for every red gate (G1 accept, G2 a review of the new head
   with `--since`, G3 the checks, G4 a base-merge-only note for a conflict, G5 the queue head and
   its next step, G9 the exact line, G10 the delivery setting) and a summary line
   `deliver --check <WP>: ready | N red (...)`. A `mergeable: UNKNOWN` (GitHub has not computed it
   yet) is polled up to `ORCH_MERGEABLE_POLLS` times (default 5) before G4 decides. The queue is
   reordered only by an explicit `merge drop`/`merge add` with an owner decision, never skipped.
   Gates: G1 accepted with a report; G2
   PR head = accepted SHA; G3 every reported check passed or skipped (a failure to read the checks is red, never "no checks";
   only `nonblocking_checks` named with source and D-n are excluded, and shown); G4 open, mergeable, base = integration branch, title with
   `[TAG]` and the package id; G5 queue head and locks free; G6 repository `checks`; G7 no owner item
   of the package marked "blocks delivery", referenced decisions recorded; G8 checked by GitHub at
   merge time; G9 "graph: checked" in the review report when the package has a Specification; G10
   delivery still handed over and no hold (orch.yaml re-read before every action).
4. **Deliver.** `orch.py deliver --apply <WP>` when every gate is green: `gh pr merge <n> --repo <origin>
   --<merge_method> --match-head-commit <accepted SHA> [--delete-branch]` (never `--admin`, never
   auto-merge); only an actually merged PR with its merge commit gives status `MERGED`, the merge queue row, a row in
   `release/deliveries.md`, the journal. With `stand: orchestrator`: waits for the deploy run of the
   merge SHA by `deploy_test_mode`: `workflow` waits for the run (`deploy_workflows`, `gh run watch`,
   `run_timeout`), `command` runs `deploy_test`, `automatic` checks the served SHA, `owner` stops
   after the merge with the owner's step; an ambiguous configuration refuses before the merge. Then
   `orch.py verify <WP> --env test`; automatic PASS stays VERIFYING. Run the live scenario and `verify finalize` before VERIFIED_TEST.
   A deploy run still in progress at verification ends with exit code 2: the package stays `MERGED`,
   no hold, no rollback; run `verify` again later. When GitHub has not reported the merge commit yet,
   `deliver` stops before the stand with a ledger row "merge SHA unknown".
   An invalid `orch.yaml` (for example a `merge_method` other than merge, squash or rebase, or a
   trusted level without a recorded decision) refuses every delivery.
5. **Refusals and failures.** A red gate refuses and journals the reason. GitHub refusing the merge
   (an approval needed, a red required check) becomes an owner item with the owner's command, never a
   bypass. A failed run or verification puts delivery **on hold** (`delivery.hold`), writes a defect,
   runs `rollback_test` only after a completed stand deployment whose verification failed (never
   when the deploy did not start or its outcome is unknown: read the facts, then `delivery reconcile
   <WP> --decision D-n` as [delivery-safety](../delivery-safety.md) describes), and prints the REVISE text for the module session; the queue
   stands until `orch.py unhold "<reason>"` after the analysis (the orchestrator or the owner). The
   owner stops everything at any time with `orch.py hold "<reason>"` or `delivery.<level>: owner`.

Everything runs only through the commands of `orch.yaml`; nothing else is started. Still never ask a
module session to merge or deploy.
