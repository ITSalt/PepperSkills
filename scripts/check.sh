#!/usr/bin/env bash
# Complete offline release checks; install scripts/requirements-build.txt first.
# --repository-only runs just the checks that read every tracked file, with no dependencies.
set -euo pipefail
case "$#:${1-}" in
  0:) repository_only=false ;;
  1:--repository-only) repository_only=true ;;
  *) echo 'usage: check.sh [--repository-only]' >&2; exit 2 ;;
esac
cd "$(dirname "$0")/.."
PYTHON="${PYTHON:-python3}"
export PYTHONDONTWRITEBYTECODE=1
export PYTHON
before="$(git diff --binary HEAD | "$PYTHON" -c 'import hashlib,sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest())')"
before_status="$(git status --porcelain=v1 --untracked-files=all --ignored -- . ':(exclude)dist')"
qa_dir="$(mktemp -d -t pepperskills-check.XXXXXX)"
trap 'rm -rf "$qa_dir"' EXIT
export PEPPERSKILLS_NETWORK_AUDIT_LOG="$qa_dir/network-attempts.log"
export PYTHONPATH="$(pwd)/scripts/offline_guard${PYTHONPATH:+:$PYTHONPATH}"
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
"$PYTHON" scripts/test-offline-guard.py
"$PYTHON" scripts/test-private-traces.py
"$PYTHON" scripts/check-private-traces.py
if "$repository_only"; then
  verify_no_side_effects
  exit
fi
"$PYTHON" scripts/test-ci-scope.py
"$PYTHON" scripts/test-github-templates.py
skill="plugins/pepper-ru-web-compliance/skills/pepper-ru-web-compliance"
"$PYTHON" scripts/sync-orchestrator-modes.py --check
"$PYTHON" scripts/sync-skill-versions.py --check
"$PYTHON" scripts/sync-plugin-manifests.py --check
"$PYTHON" scripts/test-openai-listing.py
"$PYTHON" scripts/sync-plugin-metadata.py --check
"$PYTHON" scripts/build-chat-prompts.py --check
"$PYTHON" scripts/test-chat-prompts.py
"$PYTHON" "$skill/scripts/gen_checklist.py" --check
"$PYTHON" "$skill/scripts/selftest.py"
"$PYTHON" "$skill/scripts/test_modernization.py"
"$PYTHON" "$skill/scripts/test_report_quality.py"
"$PYTHON" "$skill/scripts/test_network_evidence.py"
"$PYTHON" "$skill/scripts/test_audit_transport.py"
"$PYTHON" plugins/pepper-prompt-engineer/skills/pepper-prompt-engineer/scripts/run_evals.py --check-only
"$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/selftest.py
"$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/runtime_selftest.py
"$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/reliability_selftest.py
"$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/autonomy_selftest.py
"$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/regression_selftest.py
"$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/review_selftest.py
"$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/continuation_selftest.py
"$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/research_selftest.py
"$PYTHON" plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts/owner_selftest.py
"$PYTHON" scripts/test-orchestrator-mcp-probe.py
"$PYTHON" scripts/test-orchestrator-private-stdio.py
"$PYTHON" scripts/test-orchestrator-git-grants.py
"$PYTHON" scripts/test-orchestrator-macos-stdio.py
"$PYTHON" scripts/test-orchestrator-private-autonomy-probe.py
"$PYTHON" plugins/pepper-ru-web-compliance/submission/run_tests.py --out "$qa_dir/submission"
bash scripts/test-install-links.sh
"$PYTHON" scripts/test-install-docs.py
"$PYTHON" scripts/test-install-skill.py
bash scripts/build-skills.sh
bash scripts/build-plugins.sh
"$PYTHON" scripts/sync-compat-archives.py --check
"$PYTHON" scripts/test-packages.py
"$PYTHON" scripts/test-plugin-components.py
"$PYTHON" scripts/test-build-readonly.py
verify_no_side_effects
