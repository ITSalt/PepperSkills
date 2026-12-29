"""What the full run of the repository checks consists of, for scripts/test-check-parts.py.

These inventories are written by hand on purpose. Do not derive them from check.sh, check.yml or
test-packages.py: a comparison of a list with itself cannot notice what is missing from both.
Everything is named exactly. The check fails for a file, step, machine, command or suite that is not
here, and for an entry here that no longer exists.
"""
SUITES = 'plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts'
COMPLIANCE = 'plugins/pepper-ru-web-compliance/skills/pepper-ru-web-compliance/scripts'

# Commands of scripts/check.sh. The parts of the full run divide them between machines.
COMMANDS = f"""
python scripts/test-offline-guard.py
python scripts/test-private-traces.py
python scripts/check-private-traces.py
python scripts/test-ci-scope.py
python scripts/test-check-parts.py
python scripts/test-github-templates.py
python scripts/sync-orchestrator-modes.py --check
python scripts/sync-skill-versions.py --check
python scripts/sync-plugin-manifests.py --check
python scripts/test-openai-listing.py
python scripts/sync-plugin-metadata.py --check
python scripts/build-chat-prompts.py --check
python scripts/test-chat-prompts.py
python {COMPLIANCE}/gen_checklist.py --check
python {COMPLIANCE}/selftest.py
python {COMPLIANCE}/test_modernization.py
python {COMPLIANCE}/test_report_quality.py
python {COMPLIANCE}/test_network_evidence.py
python {COMPLIANCE}/test_audit_transport.py
python plugins/pepper-prompt-engineer/skills/pepper-prompt-engineer/scripts/run_evals.py --check-only
python {SUITES}/selftest.py
python {SUITES}/runtime_selftest.py
python {SUITES}/reliability_selftest.py
python {SUITES}/autonomy_selftest.py
python {SUITES}/regression_selftest.py
python {SUITES}/review_selftest.py
python {SUITES}/continuation_selftest.py
python {SUITES}/research_selftest.py
python {SUITES}/owner_selftest.py
python scripts/test-orchestrator-mcp-probe.py
python scripts/test-orchestrator-private-stdio.py
python scripts/test-orchestrator-git-grants.py
python scripts/test-orchestrator-macos-stdio.py
python scripts/test-orchestrator-private-autonomy-probe.py
python plugins/pepper-ru-web-compliance/submission/run_tests.py --out QA_DIR/submission
bash scripts/test-install-links.sh
python scripts/test-install-docs.py
python scripts/test-install-skill.py
bash scripts/build-skills.sh
bash scripts/build-plugins.sh
python scripts/sync-compat-archives.py --check
python scripts/test-packages.py skill
python scripts/test-packages.py skill-selftest
python scripts/test-packages.py plugin
python scripts/test-packages.py plugin-selftest
python scripts/test-packages.py codex
python scripts/test-packages.py archives
python scripts/test-plugin-components.py
python scripts/test-build-readonly.py
""".strip().splitlines()
# The suites that run from the built archives, by path inside them.
ORCHESTRATOR_SUITES = ['selftest.py', 'runtime_selftest.py', 'reliability_selftest.py', 'autonomy_selftest.py',
                       'regression_selftest.py', 'review_selftest.py', 'continuation_selftest.py',
                       'research_selftest.py', 'owner_selftest.py']
COMPLIANCE_SUITES = ['selftest.py', 'test_modernization.py', 'test_report_quality.py', 'test_network_evidence.py']
ARCHIVE_SUITES = {
    'pepper-creative-mode.zip': [],
    'pepper-creative-mode.plugin.zip': [],
    'pepper-orchestrator.zip': [f'scripts/{name}' for name in ORCHESTRATOR_SUITES],
    'pepper-orchestrator.plugin.zip': [
        *(f'skills/pepper-orchestrator/scripts/{name}' for name in ORCHESTRATOR_SUITES),
        'codex/skills/pepper-orchestrator/scripts/autonomy_selftest.py',
        'codex/skills/pepper-orchestrator/scripts/owner_selftest.py'],
    'pepper-prompt-engineer.zip': ['scripts/run_evals.py'],
    'pepper-prompt-engineer.plugin.zip': ['skills/pepper-prompt-engineer/scripts/run_evals.py'],
    'pepper-ru-web-compliance.zip': [f'scripts/{name}' for name in COMPLIANCE_SUITES],
    'pepper-ru-web-compliance.plugin.zip': [
        *(f'skills/pepper-ru-web-compliance/scripts/{name}' for name in COMPLIANCE_SUITES),
        'submission/run_tests.py'],
}
# Files that archives carry and no run from an archive includes, by exact path, with the reason. Two
# kinds need no entry: byte-identical copies of a suite that runs from the same archive, and of PROGRAMS.
_SOURCES_ONLY = 'needs the sources: check.sh runs it from the repository, it never ran from an archive'
_BROWSER = 'needs a browser and local sockets, which the offline run prohibits'
_TOOL = 'not a test: the generator, which check.sh runs from the repository with --check'
ARCHIVE_NOT_RUN = {
    ('pepper-ru-web-compliance.zip', 'scripts/gen_checklist.py'): _TOOL,
    ('pepper-ru-web-compliance.plugin.zip', 'skills/pepper-ru-web-compliance/scripts/gen_checklist.py'): _TOOL,
    ('pepper-ru-web-compliance.zip', 'scripts/test_audit_transport.py'): _SOURCES_ONLY,
    ('pepper-ru-web-compliance.zip', 'scripts/test_browser_scenarios.py'): _BROWSER,
    ('pepper-ru-web-compliance.zip', 'scripts/test_gateway_network.py'): _BROWSER,
    ('pepper-ru-web-compliance.zip', 'scripts/test_network_browser.py'): _BROWSER,
    ('pepper-ru-web-compliance.zip', 'scripts/test_relay_network.py'): _BROWSER,
    ('pepper-ru-web-compliance.plugin.zip',
     'skills/pepper-ru-web-compliance/scripts/test_audit_transport.py'): _SOURCES_ONLY,
    ('pepper-ru-web-compliance.plugin.zip',
     'skills/pepper-ru-web-compliance/scripts/test_browser_scenarios.py'): _BROWSER,
    ('pepper-ru-web-compliance.plugin.zip',
     'skills/pepper-ru-web-compliance/scripts/test_gateway_network.py'): _BROWSER,
    ('pepper-ru-web-compliance.plugin.zip',
     'skills/pepper-ru-web-compliance/scripts/test_network_browser.py'): _BROWSER,
    ('pepper-ru-web-compliance.plugin.zip',
     'skills/pepper-ru-web-compliance/scripts/test_relay_network.py'): _BROWSER,
}
# Test files of the repository that the full run does not start, with the reason.
_PAID = 'explicit acceptance with a paid model and a live GitHub repository'
_GATEWAY = 'runs in .github/workflows/ru-audit-gateway.yml'
NOT_RUN = {
    'scripts/test-orchestrator-autonomy-live-claude.py': _PAID,
    'scripts/test-orchestrator-autonomy-live.py': _PAID,
    'scripts/test-orchestrator-private-autonomy-live.py': _PAID,
    'scripts/test-orchestrator-owner-console-live.py': _PAID,
    'scripts/test-orchestrator-local-continuation.py': 'needs a running local Codex',
    'scripts/test-orchestrator-native.py': 'started by scripts/test-orchestrator-windows.ps1',
    f'{COMPLIANCE}/test_browser_scenarios.py': _GATEWAY,
    f'{COMPLIANCE}/test_gateway_network.py': _GATEWAY,
    f'{COMPLIANCE}/test_network_browser.py': _BROWSER,
    f'{COMPLIANCE}/test_relay_network.py': 'opt-in acceptance with local HTTPS servers, needs sockets',
    'services/ru-audit-gateway/gateway_test.go': _GATEWAY,
    'services/ru-audit-gateway/relay_test.go': _GATEWAY,
    'services/ru-audit-gateway/test-firewall.sh': _GATEWAY,
}
# Code that is not a test, by directory: tools, modules, live probes and records of past acceptance.
PROGRAMS = {
    'docs/validation/evidence/orchestrator-0140-release-20261031':
        'cleanup-zero-model-threads.py compare-archives.py',
    'docs/validation/evidence/orchestrator-private-owner-0140-20261031':
        'executed-claude-driver.py executed-codex-driver.py executed-console-probe.py '
        'executed-project-config-probe.py exporter.py',
    'docs/validation/evidence/orchestrator-private-stdio-macos-20261031': 'executed-probe-v1.py',
    SUITES:
        'acceptance.py autonomy.py claude_adapter.py claude_worker.py codex_adapter.py codex_transport.py '
        'delivery.py exec_worker.py id_allocator.py module_prepare.py orch.py owner_main.py '
        'owner_observation.py plugin_report.py private_owner.py program_setup.py project_instructions.py '
        'release.py research.py review_clone.sh review_policy.py runtime_commands.py safe_edit.py '
        'session_policy.py session_settings.py stall.py state_io.py streams.py verification.py',
    'plugins/pepper-prompt-engineer/skills/pepper-prompt-engineer/scripts': 'validate.py',
    COMPLIANCE:
        'audit.py audit_transport.py collect.py detect.py network_evidence.py processing_basis.py '
        'registries.py render.py report_evidence.py report_provenance.py review_contract.py',
    'scripts':
        'check.sh ci_inventory.py ci_scope.py install-skill.sh link-path.sh link-skill.sh package.py '
        'probe-orchestrator-codex-mcp.py probe-orchestrator-git-grants.py probe-orchestrator-macos-stdio.py '
        'probe-orchestrator-private-stdio.py probe-orchestrator-project-config.py',
    'scripts/offline_guard': 'sitecustomize.py',
    'services/ru-audit-gateway': 'api.go entrypoint.sh main.go network.go relay.go state.go',
    'services/ru-audit-gateway/deploy': 'loadtool.go monitor-load.py prepare-load.sh renew-certificate.sh',
}
PROGRAMS = {f'{directory}/{name}' for directory, names in PROGRAMS.items() for name in names.split()}
# Every other file must be data: one of these, not executable and without an interpreter line.
DATA_SUFFIXES = set('.conf .example .html .jpg .json .log .md .mod .nft .pdf .pem .png .skill .sum .svg .toml '
                    '.txt .yaml .yml'.split())
DATA_NAMES = {'.dockerignore', '.gitattributes', '.gitignore', 'CODEOWNERS', 'Dockerfile', 'LICENSE', 'SHA256SUMS'}
# Symbolic links to files that are listed under their own path.
LINKS = {
    'pepper-creative-mode/anthropic', 'pepper-creative-mode/openai', 'pepper-prompt-engineer/anthropic',
    'pepper-prompt-engineer/chat-prompt.md', 'pepper-prompt-engineer/chat-prompt.template.md',
    'pepper-ru-web-compliance/anthropic', 'pepper-ru-web-compliance/openai',
}
# Pepper Vault has its own workflow, pepper-vault.yml, and a change there gets the short run, which
# could not ask for an entry here. These are DIRECTORIES of ci_scope.py.
OWN_CHECKS = ('products/pepper-vault/', 'docs/pepper-vault/')

# Jobs of check.yml, the machines of those with a matrix, and every step of the jobs that run tests:
# (kind, command or action, condition, shell). A `setup` step prepares the machine.
JOBS = ['compare-packages', 'composition', 'macos-py312', 'macos-py312-parts', 'orchestrator-runtime', 'scope',
        'ubuntu-py310', 'ubuntu-py310-parts', 'ubuntu-py312', 'ubuntu-py312-parts']
RUNTIME_MACHINES = [{'name': 'ubuntu-latest', 'os': 'ubuntu-latest', 'suites': 'all'},
                    {'name': 'macos-latest', 'os': 'macos-latest', 'suites': 'all'},
                    {'name': 'windows-latest, autonomy', 'os': 'windows-latest', 'suites': 'autonomy'},
                    {'name': 'windows-latest, others', 'os': 'windows-latest', 'suites': 'others'}]
PART_MACHINES = [{'machine': 1, 'parts': 'source selftest skill'},
                 {'machine': 2, 'parts': 'plugin skill-selftest plugin-selftest packages'}]
PART_SYSTEMS = {'ubuntu-py310-parts': 'ubuntu-latest', 'ubuntu-py312-parts': 'ubuntu-latest',
                'macos-py312-parts': 'macos-latest'}
LINUX = "runner.os == 'Linux'"
WINDOWS = "runner.os == 'Windows'"
OTHERS = "matrix.suites != 'autonomy'"
AUTONOMY = "matrix.suites != 'others'"
WINDOWS_OTHERS = f'{WINDOWS} && {OTHERS}'
LINE_ENDINGS = r"""
git ls-files --eol | awk -F '\t' '
  { total++ }
  $1 ~ /^i\/lf / { lf++ }
  $1 ~ /^i\/lf +w\/(crlf|mixed) / && $1 !~ /eol=crlf/ { bad++; print "LF in the index, CRLF in the working copy: " $2 }
  END {
    printf "Line endings: examined %d tracked files, %d with LF in the index, %d converted\n", total, lf, bad
    if (!total) { print "::error::git ls-files --eol listed no files"; exit 1 }
    if (bad) { print "::error::Checkout converted LF files to CRLF; core.autocrlf must be false before actions/checkout"; exit 1 }
  }'
""".lstrip()
RUNTIME_STEPS = [
    ('setup', 'git config --global core.autocrlf false', WINDOWS, None),
    ('setup', 'actions/checkout', None, None),
    ('test', LINE_ENDINGS, WINDOWS, 'bash'),
    ('setup', 'actions/setup-python python-version=3.12', None, None),
    ('test', f'python {SUITES}/runtime_selftest.py', OTHERS, None),
    ('test', f'python {SUITES}/reliability_selftest.py', OTHERS, None),
    ('test', f'python {SUITES}/autonomy_selftest.py', AUTONOMY, None),
    ('test', f'python {SUITES}/regression_selftest.py', OTHERS, None),
    ('test', f'python {SUITES}/review_selftest.py', OTHERS, None),
    ('test', f'python {SUITES}/owner_selftest.py', OTHERS, None),
    ('test', 'python scripts/test-orchestrator-mcp-probe.py', OTHERS, None),
    ('test', 'python scripts/test-orchestrator-git-grants.py', OTHERS, None),
    ('test', 'python scripts/test-orchestrator-macos-stdio.py', OTHERS, None),
    ('test', 'python scripts/test-orchestrator-private-autonomy-probe.py', OTHERS, None),
    ('setup', 'npm install --global @openai/codex@0.154.0', WINDOWS_OTHERS, None),
    ('test', './scripts/test-orchestrator-windows.ps1', WINDOWS_OTHERS, 'pwsh'),
    ('test', 'python scripts/archive-hashes.py', WINDOWS_OTHERS, None),
]
PART_STEPS = [
    ('setup', 'actions/checkout', None, None),
    ('setup', 'actions/setup-python python-version=${{ env.PYTHON_VERSION }}', None, None),
    ('setup', 'sudo apt-get update\nsudo apt-get install -y zsh\n', LINUX, None),
    ('setup', 'python -m pip install --disable-pip-version-check -r scripts/requirements-build.txt', None, None),
    ('test', 'bash scripts/check-parts.sh ${{ matrix.parts }}', None, None),
    ('test', """hashes="$(python scripts/archive-hashes.py)"
test -n "$hashes"
printf 'hashes-%s<<EOF\\n%s\\nEOF\\n' '${{ matrix.machine }}' "$hashes" >> "$GITHUB_OUTPUT"
""", None, None),
]
