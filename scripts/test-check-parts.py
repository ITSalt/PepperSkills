#!/usr/bin/env python3
"""The parts of check.sh make the complete run, CI starts all of them, and a failed part fails."""
from collections import Counter
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parent.parent
JOBS = yaml.safe_load((ROOT / '.github/workflows/check.yml').read_text(encoding='utf-8'))['jobs']
SYSTEMS = ('ubuntu-py310', 'ubuntu-py312', 'macos-py312')
SUITES = 'plugins/pepper-orchestrator/skills/pepper-orchestrator/scripts'
COMPLIANCE = 'plugins/pepper-ru-web-compliance/skills/pepper-ru-web-compliance/scripts'
BUILDS = {'bash scripts/build-skills.sh', 'bash scripts/build-plugins.sh'}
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


def machines(system):
    return [leg['parts'].split() for leg in JOBS[f'{system}-parts']['strategy']['matrix']['include']]


def difference(complete, parts, listed=commands):
    """Commands of the complete run that no part runs, and commands that run more often than there."""
    counts = Counter(line for part in parts for line in listed('--part', part))
    missing = [line for line in complete if line not in counts]
    return missing, [line for line, n in counts.items() if line not in BUILDS and n > complete.count(line)]


def packages():
    spec = importlib.util.spec_from_file_location('packages', ROOT / 'scripts/test-packages.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Composition(unittest.TestCase):
    def test_every_system_runs_every_command(self):
        complete = commands()
        self.assertEqual(len(complete), len(set(complete)))
        for system in SYSTEMS:
            with self.subTest(system):
                self.assertEqual(difference(complete, sum(machines(system), [])), ([], []))

    def test_a_part_without_a_machine_is_noticed(self):
        parts = sum(machines('macos-py312'), [])
        for part in parts:
            with self.subTest(part):
                missing, _ = difference(commands(), [p for p in parts if p != part])
                self.assertTrue(missing)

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

    def test_every_suite_of_the_archives(self):
        module = packages()
        groups = [line.split()[2:] for line in commands() if 'scripts/test-packages.py' in line]
        self.assertEqual(sorted(sum(groups, [])), sorted(module.GROUPS))
        self.assertTrue(all(groups), 'a call without a group would repeat every suite')
        self.assertLessEqual({path.name for path in ROOT.glob(f'{SUITES}/*selftest.py')}, set(module.SUITES))

    def test_windows_machines_divide_every_step(self):
        steps = JOBS['orchestrator-runtime']['steps']
        legs = JOBS['orchestrator-runtime']['strategy']['matrix']['include']
        suites = [leg['suites'] for leg in legs if leg['os'].startswith('windows')]
        self.assertEqual(sorted(suites), ['autonomy', 'others'])
        self.assertEqual({leg['suites'] for leg in legs if not leg['os'].startswith('windows')}, {'all'})
        tests = [step for step in steps if step.get('run', '').startswith('python ')]
        self.assertEqual(len(tests), 11)
        for step in tests:
            condition = step['if'].replace("runner.os == 'Windows' && ", '')
            skipped = 'others' if 'autonomy_selftest.py' in step['run'] else 'autonomy'
            self.assertEqual(condition, f"matrix.suites != '{skipped}'", step['name'])

    def test_usage(self):
        for args in (('--part',), ('--part', ''), ('--part', 'other'), ('--part', 'source selftest'),
                     ('--part', 'source', 'selftest'), ('source',)):
            self.assertEqual(bash(ROOT / 'scripts/check.sh', *args).returncode, 2, args)
        self.assertEqual(bash(ROOT / 'scripts/check-parts.sh').returncode, 2)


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
  build*) mkdir dist; echo same > dist/a.zip ;;
  other-build) mkdir dist; echo other > dist/a.zip ;;
esac
''', encoding='utf-8')
        for args in (('init', '-q'), ('add', '-A'), ('commit', '-q', '-m', 'fixture')):
            subprocess.run(['git', *args], cwd=self.repo, env=ENV, check=True)

    def parts(self, *names):
        return bash(self.repo / 'scripts/check-parts.sh', *names, TMPDIR=str(self.temp / 'tmp'),
                    MEETING=str(self.temp / 'meeting'))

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

    def test_uncommitted_changes_are_refused(self):
        (self.repo / 'new.txt').write_text('new\n', encoding='utf-8')
        result = self.parts('build')
        self.assertEqual(result.returncode, 2, result.stdout)
        self.assertIn('commit the changes first', result.stdout)

    def tearDown(self):
        self.assertEqual(list((self.temp / 'tmp').iterdir()), [], 'temporary directories left behind')


if __name__ == '__main__':
    unittest.main()
