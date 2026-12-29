#!/usr/bin/env bash
# Complete offline release checks; install scripts/requirements-build.txt first.
# --part NAME runs one part of them. Parts are independent: any set of them may run at the same time
# in separate checkouts (scripts/check-parts.sh), and together they make the complete run.
# --repository-only runs just the checks that read every tracked file, with no dependencies.
# --list prints the commands of the complete run, or of one part, instead of running them.
set -euo pipefail
parts='repository source selftest skill skill-selftest plugin plugin-selftest packages'
usage() { echo "usage: check.sh [--list] [--repository-only | --part NAME]; parts: $parts" >&2; exit 2; }
part=
list=false
if [[ "${1-}" == --list ]]; then list=true; shift; fi
case "$#:${1-}" in
  0:) ;;
  1:--repository-only) part=repository ;;
  2:--part) part="$2"; [[ -n "$part" && "$part" != *' '* && " $parts " == *" $part "* ]] || usage ;;
  *) usage ;;
esac
# run "PARTS" COMMAND...: the parts that need this command; the complete run takes every command once.
run() {
  local label labels="$1"
  shift
  for label in ${labels:-none}; do
    if [[ " $parts " != *" $label "* ]]; then echo "check.sh: unknown part '$label' of: $*" >&2; exit 2; fi
  done
  if [[ -n "$part" && " $labels " != *" $part "* ]]; then return 0; fi
  if "$list"; then echo "$*"; else "$@"; fi
}
cd "$(dirname "$0")/.."
PYTHON="${PYTHON:-python3}"
export PYTHONDONTWRITEBYTECODE=1
export PYTHON
if "$list"; then
  qa_dir=QA_DIR
else
  before="$(git diff --binary HEAD | "$PYTHON" -c 'import hashlib,sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest())')"
  before_status="$(git status --porcelain=v1 --untracked-files=all --ignored -- . ':(exclude)dist')"
  qa_dir="$(mktemp -d -t pepperskills-check.XXXXXX)"
  trap 'rm -rf "$qa_dir"' EXIT
  export PEPPERSKILLS_NETWORK_AUDIT_LOG="$qa_dir/network-attempts.log"
  export PYTHONPATH="$(pwd)/scripts/offline_guard${PYTHONPATH:+:$PYTHONPATH}"
fi
verify_no_side_effects() {
  if [[ -s "$PEPPERSKILLS_NETWORK_AUDIT_LOG" ]]; then
    echo 'offline checks attempted network access:' >&2
    cat "$PEPPERSKILLS_NETWORK_AUDIT_LOG" >&2
    exit 1
  fi
  after="$(git diff --binary HEAD | "$PYTHON" -c 'import hashlib,sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest())')"
  after_status="$(git status --porcelain=v1 --untracked-files=all --ignored -- . ':(exclude)dist')"
  if [[ "$before" != "$after" ]]; then
    echo 'checks modified tracked source files' >&2
    git diff --stat HEAD >&2
    exit 1
  fi
  if [[ "$before_status" != "$after_status" ]]; then
    echo 'checks created or removed unexpected repository files' >&2
    git status --short >&2
    exit 1
  fi
}
run 'repository source' "$PYTHON" scripts/test-offline-guard.py
run 'repository source' "$PYTHON" scripts/test-private-traces.py
run 'repository source' "$PYTHON" scripts/check-private-traces.py
run source "$PYTHON" scripts/test-ci-scope.py
run source "$PYTHON" scripts/test-check-parts.py
run source "$PYTHON" scripts/test-github-templates.py
skill="plugins/pepper-ru-web-compliance/skills/pepper-ru-web-compliance"
run source "$PYTHON" scripts/sync-orchestrator-modes.py --check
run source "$PYTHON" scripts/sync-skill-versions.py --check
run source "$PYTHON" scripts/sync-plugin-manifests.py --check
run source "$PYTHON" scripts/test-openai-listing.py
run source "$PYTHON" scripts/sync-plugin-metadata.py --check
run source "$PYTHON" scripts/build-chat-prompts.py --check
run source "$PYTHON" scripts/test-chat-prompts.py
run source "$PYTHON" "$skill/scripts/gen_checklist.py" --check
run source "$PYTHON" "$skill/scripts/selftest.py"
run source "$PYTHON" "$skill/scripts/test_modernization.py"
run source "$PYTHON" "$skill/scripts/test_report_quality.py"
run source "$PYTHON" "$skill/scripts/test_network_evidence.py"
run source "$PYTHON" "$skill/scripts/test_audit_transport.py"
run source "$PYTHON" plugins/pepper-prompt-engineer/skills/pepper-prompt-engineer/scripts/run_evals.py --check-only
run selftest "$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/selftest.py
run source "$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/runtime_selftest.py
run source "$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/reliability_selftest.py
run source "$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/autonomy_selftest.py
run source "$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/regression_selftest.py
run source "$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/review_selftest.py
run source "$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/continuation_selftest.py
run source "$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/research_selftest.py
run source "$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/owner_selftest.py
run source "$PYTHON" scripts/test-orchestrator-mcp-probe.py
run source "$PYTHON" scripts/test-orchestrator-private-stdio.py
run source "$PYTHON" scripts/test-orchestrator-git-grants.py
run source "$PYTHON" scripts/test-orchestrator-macos-stdio.py
run source "$PYTHON" scripts/test-orchestrator-private-autonomy-probe.py
run source "$PYTHON" plugins/pepper-ru-web-compliance/submission/run_tests.py --out "$qa_dir/submission"
run source bash scripts/test-install-links.sh
run source "$PYTHON" scripts/test-install-docs.py
run source "$PYTHON" scripts/test-install-skill.py
# Every part that tests archives builds its own pair of them.
archive_parts='skill skill-selftest plugin plugin-selftest packages'
run "$archive_parts" bash scripts/build-skills.sh
run "$archive_parts" bash scripts/build-plugins.sh
run packages "$PYTHON" scripts/sync-compat-archives.py --check
run skill "$PYTHON" scripts/test-packages.py skill
run skill-selftest "$PYTHON" scripts/test-packages.py skill-selftest
run plugin "$PYTHON" scripts/test-packages.py plugin
run plugin-selftest "$PYTHON" scripts/test-packages.py plugin-selftest
run packages "$PYTHON" scripts/test-packages.py codex
run packages "$PYTHON" scripts/test-packages.py archives
run packages "$PYTHON" scripts/test-plugin-components.py
run packages "$PYTHON" scripts/test-build-readonly.py
if ! "$list"; then verify_no_side_effects; fi
