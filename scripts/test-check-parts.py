#!/usr/bin/env python3
"""The parts of check.sh make the complete run, CI starts all of them, and a failed part fails.

The inventories below are written by hand on purpose. Do not derive them from check.sh, check.yml or
test-packages.py: a comparison of a list with itself cannot notice what is missing from both.
"""
from collections import Counter
import contextlib
import copy
import io
import importlib.util
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import yaml

ROOT = Path(__file__).resolve().parent.parent
JOBS = yaml.safe_load((ROOT / '.github/workflows/check.yml').read_text(encoding='utf-8'))['jobs']
SYSTEMS = ('ubuntu-py310', 'ubuntu-py312', 'macos-py312')
SUITES = 'plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts'
COMPLIANCE = 'plugins/pepper-ru-web-compliance/skills/pepper-ru-web-compliance/scripts'
BUILDS = {'bash scripts/build-skills.sh', 'bash scripts/build-plugins.sh'}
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
# Test files that the archives carry but no run from an archive ever included: the Codex copy repeats
# the canonical skill, the others run from the sources only or need a browser or a network.
NOT_FROM_ARCHIVES = re.compile(
    r'codex/skills/pepper-orchestrator/scripts/(?!autonomy_|owner_)\w*selftest\.py|'
    r'(skills/pepper-ru-web-compliance/)?scripts/'
    r'test_(audit_transport|browser_scenarios|gateway_network|network_browser|relay_network)\.py')
# Commands of orchestrator-runtime, with the Windows machine that runs them, and its machines.
RUNTIME = {
    f'python {SUITES}/runtime_selftest.py': 'others',
    f'python {SUITES}/reliability_selftest.py': 'others',
    f'python {SUITES}/autonomy_selftest.py': 'autonomy',
    f'python {SUITES}/regression_selftest.py': 'others',
    f'python {SUITES}/review_selftest.py': 'others',
    f'python {SUITES}/owner_selftest.py': 'others',
    'python scripts/test-orchestrator-mcp-probe.py': 'others',
    'python scripts/test-orchestrator-git-grants.py': 'others',
    'python scripts/test-orchestrator-macos-stdio.py': 'others',
    'python scripts/test-orchestrator-private-autonomy-probe.py': 'others',
    './scripts/test-orchestrator-windows.ps1': 'others',
    'python scripts/archive-hashes.py': 'others',
}
WINDOWS_ONLY = {'./scripts/test-orchestrator-windows.ps1', 'python scripts/archive-hashes.py'}
RUNTIME_MACHINES = [('macos-latest', 'all'), ('ubuntu-latest', 'all'),
                    ('windows-latest', 'autonomy'), ('windows-latest', 'others')]
# Need a paid model, a real client, a browser or a network, so they never were in check.sh.
MANUAL = {'scripts/test-orchestrator-autonomy-live-claude.py', 'scripts/test-orchestrator-autonomy-live.py',
          'scripts/test-orchestrator-local-continuation.py', 'scripts/test-orchestrator-native.py',
          'scripts/test-orchestrator-owner-console-live.py', 'scripts/test-orchestrator-private-autonomy-live.py',
          *(f'{COMPLIANCE}/test_{name}.py' for name in
            ('browser_scenarios', 'gateway_network', 'network_browser', 'relay_network'))}
ENV = {**{k: v for k, v in os.environ.items() if not k.startswith('GIT_')},
       'GIT_CONFIG_GLOBAL': os.devnull, 'GIT_CONFIG_NOSYSTEM': '1',
       'GIT_AUTHOR_NAME': 'Test', 'GIT_AUTHOR_EMAIL': 'test@example.invalid',
       'GIT_COMMITTER_NAME': 'Test', 'GIT_COMMITTER_EMAIL': 'test@example.invalid'}


def bash(script, *args, **env):
    return subprocess.run(['bash', str(script), *args], env={**ENV, 'PYTHON': 'python', **env},
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)


def commands(*args, script=ROOT / 'scripts/check.sh'):
    result = bash(script, '--list', *args)
    assert result.returncode == 0, result.stdout
    return result.stdout.splitlines()


def composition_problems(jobs, listed=commands):
    """What the full run of these workflow jobs leaves out, repeats or adds against the inventories."""
    problems = []
    complete = Counter(COMMANDS)
    if Counter(listed()) != complete:
        problems.append(f'check.sh: {sorted((Counter(listed()) - complete) + (complete - Counter(listed())))}')
    for system in SYSTEMS:
        legs = jobs[f'{system}-parts']['strategy']['matrix']['include']
        counts = Counter(line for leg in legs for part in leg['parts'].split() for line in listed('--part', part))
        for line in sorted(set(counts) | set(complete)):
            if not counts[line] or counts[line] != complete[line] and line not in BUILDS:
                problems.append(f'{system}: runs {counts[line]} times: {line}')
    runtime = jobs['orchestrator-runtime']
    legs = runtime['strategy']['matrix']['include']
    if sorted((leg['os'], leg['suites']) for leg in legs) != RUNTIME_MACHINES:
        problems.append('orchestrator-runtime: machines')
    steps = {}
    for step in runtime['steps']:
        if step.get('run', '').startswith(('python ', './')):
            steps.setdefault(step['run'], []).append(step.get('if'))
    for run in sorted(set(steps) | set(RUNTIME)):
        windows = "runner.os == 'Windows' && " if run in WINDOWS_ONLY else ''
        other = {'autonomy': 'others', 'others': 'autonomy'}.get(RUNTIME.get(run))
        if steps.get(run) != [f"{windows}matrix.suites != '{other}'"]:
            problems.append(f'orchestrator-runtime: {run}')
    return problems


def packages():
    spec = importlib.util.spec_from_file_location('packages', ROOT / 'scripts/test-packages.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Listed(dict):
    """Remembers the listings of check.sh: the omission tests ask for the same ones many times."""

    def __missing__(self, args):
        self[args] = commands(*args)
        return self[args]


LISTED = Listed()


class Composition(unittest.TestCase):
    def test_full_run_is_complete(self):
        self.assertEqual(composition_problems(JOBS), [])

    def test_a_part_without_a_machine_is_noticed(self):
        # The systems share one matrix through a YAML alias, as in a real edit of the workflow.
        legs = JOBS['macos-py312-parts']['strategy']['matrix']['include']
        parts = [(number, part) for number, leg in enumerate(legs) for part in leg['parts'].split()]
        self.assertEqual(len(parts), 7)
        for number, part in parts:
            with self.subTest(part):
                jobs = copy.deepcopy(JOBS)
                leg = jobs['macos-py312-parts']['strategy']['matrix']['include'][number]
                leg['parts'] = ' '.join(p for p in leg['parts'].split() if p != part)
                problems = composition_problems(jobs, lambda *a: LISTED[a])
                for system in SYSTEMS:
                    self.assertTrue([p for p in problems if p.startswith(f'{system}: runs 0 times')], system)

    def test_a_machine_that_is_gone_is_noticed(self):
        for job in ('macos-py312-parts', 'orchestrator-runtime'):
            for number in range(len(JOBS[job]['strategy']['matrix']['include'])):
                with self.subTest((job, number)):
                    jobs = copy.deepcopy(JOBS)
                    del jobs[job]['strategy']['matrix']['include'][number]
                    self.assertTrue(composition_problems(jobs, lambda *a: LISTED[a]))

    def test_a_missing_runtime_step_is_noticed(self):
        for run in RUNTIME:
            with self.subTest(run):
                jobs = copy.deepcopy(JOBS)
                steps = jobs['orchestrator-runtime']['steps']
                steps[:] = [step for step in steps if step.get('run') != run]
                problems = composition_problems(jobs, lambda *a: LISTED[a])
                self.assertEqual(problems, [f'orchestrator-runtime: {run}'])

    def test_a_missing_command_is_noticed(self):
        for gone in COMMANDS:
            with self.subTest(gone):
                problems = composition_problems(JOBS, lambda *a: [c for c in LISTED[a] if c != gone])
                self.assertEqual(len(problems), 1 + len(SYSTEMS), problems)

    def test_a_command_outside_every_part_is_refused(self):
        text = (ROOT / 'scripts/check.sh').read_text(encoding='utf-8')
        with tempfile.TemporaryDirectory(prefix='check-parts-') as raw:
            script = Path(raw) / 'scripts/check.sh'
            script.parent.mkdir()
            for label in ('unknown', "'source unknown'", "''"):
                with self.subTest(label):
                    script.write_text(text.replace('run selftest ', f'run {label} '), encoding='utf-8')
                    for args in ((), ('--part', 'source')):
                        result = bash(script, '--list', *args)
                        self.assertEqual(result.returncode, 2, result.stdout)
                        self.assertIn('unknown part', result.stdout)

    def test_every_test_file_is_in_the_complete_run(self):
        files = [*ROOT.glob('scripts/test-*.py'), *ROOT.glob('scripts/test-*.sh'),
                 *ROOT.glob(f'{SUITES}/*selftest.py'), *ROOT.glob(f'{COMPLIANCE}/*test*.py')]
        files = {path.relative_to(ROOT).as_posix() for path in files}
        self.assertLessEqual(MANUAL, files)
        words = {word for line in commands() for word in line.split()}
        self.assertEqual(files - words, MANUAL)

    def test_usage(self):
        for args in (('--part',), ('--part', ''), ('--part', 'other'), ('--part', 'source selftest'),
                     ('--part', 'source', 'selftest'), ('source',)):
            self.assertEqual(bash(ROOT / 'scripts/check.sh', *args).returncode, 2, args)
        self.assertEqual(bash(ROOT / 'scripts/check-parts.sh').returncode, 2)


class Archives(unittest.TestCase):
    """Compares the suites that test-packages.py selects from real archives with the inventory."""

    @classmethod
    def setUpClass(cls):
        temporary = tempfile.TemporaryDirectory(prefix='check-archives-')
        cls.addClassCleanup(temporary.cleanup)
        cls.dist = Path(temporary.name) / 'dist'
        subprocess.run([sys.executable, str(ROOT / 'scripts/package.py'), '--kind', 'all', '--output-root',
                        str(cls.dist)], check=True, stdout=subprocess.DEVNULL)
        cls.expected = Counter(f'suite {archive}: {path}'
                               for archive, paths in ARCHIVE_SUITES.items() for path in paths)

    def selected(self, module, *calls):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            for groups in calls or [[]]:
                module.main(['--list', *groups], dist=self.dist)
        return Counter(output.getvalue().splitlines())

    def test_check_sh_runs_every_suite_once(self):
        calls = [line.split()[2:] for line in commands() if 'scripts/test-packages.py' in line]
        self.assertTrue(all(calls), 'a call without a group would repeat every suite')
        self.assertEqual(self.selected(packages(), *calls), self.expected)
        self.assertEqual(self.selected(packages()), self.expected)
        self.assertEqual(sum(self.expected.values()), 31)

    def test_inventory_covers_every_test_file_of_the_archives(self):
        archives = {path.name: path for path in self.dist.rglob('*.zip')}
        self.assertEqual(set(archives), set(ARCHIVE_SUITES))
        for name, path in archives.items():
            with self.subTest(name), zipfile.ZipFile(path) as archive:
                files = {entry.split('/', 1)[1] for entry in archive.namelist()}
                tests = {f for f in files if re.search(r'(^|/)(\w*selftest|test_\w+|run_evals|run_tests)\.py$', f)}
                self.assertEqual({f for f in tests if not NOT_FROM_ARCHIVES.fullmatch(f)}, set(ARCHIVE_SUITES[name]))

    def test_an_omitted_suite_is_noticed(self):
        # Each list of test-packages.py, each entry: exactly the runs of that entry are missing.
        module, lost = packages(), Counter()
        for names, folder in (('SUITES', r'(skills/[\w-]+/)?scripts/'), ('CODEX_SUITES', r'codex/.*/'),
                              ('SUBMISSION_SUITES', 'submission/')):
            for gone in getattr(module, names):
                with self.subTest((names, gone)):
                    rest = tuple(name for name in getattr(module, names) if name != gone)
                    with patch.object(module, names, rest):
                        missing = self.expected - self.selected(module)
                    pattern = re.compile(r'suite \S+: ' + folder + re.escape(gone))
                    self.assertTrue(missing)
                    self.assertEqual(missing, Counter(line for line in self.expected if pattern.fullmatch(line)))
                    lost += missing
        self.assertEqual(lost, self.expected)

    def test_an_omitted_group_is_noticed(self):
        module = packages()
        for gone in module.GROUPS:
            with self.subTest(gone):
                rest = [[group] for group in module.GROUPS if group != gone]
                self.assertTrue(self.expected - self.selected(module, *rest))


class Runner(unittest.TestCase):
    """Runs the real check-parts.sh over a small check.sh."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix='check-parts-')
        self.addCleanup(temporary.cleanup)
        self.temp = Path(temporary.name)
        self.repo = self.temp / 'repo'
        (self.repo / 'scripts').mkdir(parents=True)
        (self.temp / 'tmp').mkdir()
        shutil.copy(ROOT / 'scripts/check-parts.sh', self.repo / 'scripts')
        (self.repo / '.gitignore').write_text('dist\n', encoding='utf-8')
        (self.repo / 'scripts/check.sh').write_text('''set -eu
cd "$(dirname "$0")/.."
case "$2" in
  meet-*) # Passes only if the other part runs at the same time.
    touch "$MEETING/$2"
    for _ in $(seq 300); do [ "$(ls "$MEETING" | wc -l)" -eq 2 ] && break; sleep 0.1; done
    [ "$(ls "$MEETING" | wc -l)" -eq 2 ] ;;
  state-*) echo "state $PWD $HOME $TMPDIR"; test ! -e "$HOME/mark"; touch "$HOME/mark" ;;
  fail) echo 'the reason'; exit 1 ;;
  killed) kill -9 $$ ;;
  intrude) mkdir "$TARGET/dist"; echo mine > "$TARGET/dist/a.zip" ;;
  build*) mkdir dist; echo same > dist/a.zip ;;
  other-build) mkdir dist; echo other > dist/a.zip ;;
esac
''', encoding='utf-8')
        for args in (('init', '-q'), ('add', '-A'), ('commit', '-q', '-m', 'fixture')):
            subprocess.run(['git', *args], cwd=self.repo, env=ENV, check=True)

    def parts(self, *names):
        return bash(self.repo / 'scripts/check-parts.sh', *names, TMPDIR=str(self.temp / 'tmp'),
                    MEETING=str(self.temp / 'meeting'), TARGET=str(self.repo))

    def test_parts_run_together(self):
        (self.temp / 'meeting').mkdir()
        result = self.parts('meet-1', 'meet-2')
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_parts_share_nothing(self):
        result = self.parts('state-1', 'state-2')
        self.assertEqual(result.returncode, 0, result.stdout)
        states = [line.split()[2:] for line in result.stdout.splitlines() if '] state ' in line]
        self.assertEqual(len({path for state in states for path in state}), 6, result.stdout)
        for _, _, temporary in states:  # macOS limits the path of a Unix socket to 104 bytes.
            self.assertLessEqual(len(temporary) - len(str(self.temp / 'tmp')), 16, temporary)

    def test_one_bad_part_fails_the_machine(self):
        for bad in ('fail', 'killed'):
            for names in ((bad, 'build'), ('build', bad), ('build', bad, 'build-2')):
                with self.subTest(names):
                    result = self.parts(*names)
                    self.assertEqual(result.returncode, 1, result.stdout)
                    self.assertIn(f'part {bad}: FAILED', result.stdout)
                    self.assertIn('part build: passed', result.stdout)
                    self.assertFalse((self.repo / 'dist').exists())
        self.assertIn('[fail] the reason', self.parts('fail').stdout)

    def test_archives(self):
        result = self.parts('build', 'other-build')
        self.assertEqual(result.returncode, 1, result.stdout)
        self.assertIn('built different archives', result.stdout)
        result = self.parts('state', 'build', 'build-2')
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertEqual((self.repo / 'dist/a.zip').read_text(encoding='utf-8'), 'same\n')

    def test_foreign_archives_are_refused(self):
        old = self.repo / 'dist/pepper-old/1.0.0/pepper-old.zip'
        old.parent.mkdir(parents=True)
        old.write_text('old\n', encoding='utf-8')
        result = self.parts('build')
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertIn('dist already holds files that this run did not build', result.stdout)
        self.assertNotIn('passed', result.stdout)
        self.assertEqual([p for p in (self.repo / 'dist').rglob('*') if p.is_file()], [old])
        self.assertEqual(old.read_text(encoding='utf-8'), 'old\n')

    def test_archives_that_appear_during_the_run_are_refused(self):
        result = self.parts('build', 'intrude')
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertEqual((self.repo / 'dist/a.zip').read_text(encoding='utf-8'), 'mine\n')

    def test_uncommitted_changes_are_refused(self):
        (self.repo / 'new.txt').write_text('new\n', encoding='utf-8')
        result = self.parts('build')
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertIn('commit the changes first', result.stdout)

    def tearDown(self):
        self.assertEqual(list((self.temp / 'tmp').iterdir()), [], 'temporary directories left behind')


if __name__ == '__main__':
    unittest.main()
