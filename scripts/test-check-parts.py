#!/usr/bin/env python3
"""The parts of check.sh make the complete run, CI starts all of them, and a failed part fails.

The inventories are in ci_inventory.py. Whatever is not listed there fails the check, by name.
"""
from collections import Counter
import contextlib
import functools
import hashlib
import importlib.util
import io
import json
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

import ci_inventory as inventory
from ci_inventory import ARCHIVE_SUITES, COMMANDS

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = yaml.safe_load((ROOT / '.github/workflows/check.yml').read_text(encoding='utf-8'))
JOBS = WORKFLOW['jobs']
BUILDS = {'bash scripts/build-skills.sh', 'bash scripts/build-plugins.sh'}
LISTS = 'scripts/ci_inventory.py'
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


def difference(where, expected, actual, advice):
    """Name everything that is on one side only."""
    expected, actual = (side if isinstance(side, Counter) else Counter(list(side)) for side in (expected, actual))
    return ([f'{where}: missing: {item}. Restore it, or change {advice} in {LISTS}'
             for item in (expected - actual).elements()]
            + [f'{where}: unknown: {item}. Add it to {advice} in {LISTS}' for item in (actual - expected).elements()])


def described(step):
    """A step without its name and environment; anything the inventory cannot express stays visible."""
    known = {'name', 'id', 'env', 'if', 'shell', 'run', 'uses', 'with'}
    action = ' '.join([step.get('uses', '').split('@')[0],
                       *(f'{key}={value}' for key, value in step.get('with', {}).items())])
    rest = {key: value for key, value in step.items() if key not in known}
    if step.get('env', {}) not in ({}, {'PYTHONDONTWRITEBYTECODE': '1'}):
        rest['env'] = step['env']
    return (step.get('run') or action, step.get('if'), step.get('shell'), *([str(rest)] if rest else []))


def job_problems(name, job, machines, steps, advice):
    problems = difference(f'{name} machines', map(str, machines),
                          map(str, job['strategy']['matrix']['include']), advice[0])
    unknown = set(job) - {'name', 'needs', 'if', 'strategy', 'runs-on', 'outputs', 'steps'}
    unknown -= {'env'} if name in inventory.PART_SYSTEMS else set()  # Compared in test-ci-scope.py.
    unknown |= set(job['strategy']) - {'fail-fast', 'matrix'} | set(job['strategy']['matrix']) - {'include'}
    problems += [f'{name}: unknown setting: {key}' for key in sorted(unknown)]
    expected, actual = [step[1:] for step in steps], [described(step) for step in job['steps']]
    found = difference(f'{name} steps', expected, actual, advice[1])
    if not found and expected != actual:
        found = [f'{name} steps: the order differs from {advice[1]} in {LISTS}']
    return problems + found


def composition_problems(jobs, listed=commands):
    """What the full run of these workflow jobs leaves out, repeats or adds against the inventories."""
    problems = difference('check.yml jobs', inventory.JOBS, jobs, 'JOBS')
    problems += difference('check.sh', COMMANDS, listed(), 'COMMANDS')
    for name, system in inventory.PART_SYSTEMS.items():
        job = jobs[name]
        problems += difference(f'{name} system', [system], [job['runs-on']], 'PART_SYSTEMS')
        problems += job_problems(name, job, inventory.PART_MACHINES, inventory.PART_STEPS,
                                 ('PART_MACHINES', 'PART_STEPS'))
        ran = Counter(line for leg in job['strategy']['matrix']['include'] for part in leg['parts'].split()
                      for line in listed('--part', part))
        ran.update({line: 1 - ran[line] for line in BUILDS if ran[line]})  # Repeated in several parts.
        problems += difference(f'{name} commands', COMMANDS, ran, 'COMMANDS')
    runtime = jobs['orchestrator-runtime']
    problems += difference('orchestrator-runtime system', ['${{ matrix.os }}'], [runtime['runs-on']], 'RUNTIME_MACHINES')
    return problems + job_problems('orchestrator-runtime', runtime, inventory.RUNTIME_MACHINES,
                                   inventory.RUNTIME_STEPS, ('RUNTIME_MACHINES', 'RUNTIME_STEPS'))


def is_data(path, content, executable):
    name = Path(path).name
    known = name in inventory.DATA_NAMES or Path(path).suffix in inventory.DATA_SUFFIXES
    return known and not executable and not content.startswith(b'#!')


def repository():
    """{path: (mode, content)} of every file of the repository, also of those not yet added to Git."""
    def git(*args):
        return subprocess.run(['git', *args, '-z'], cwd=ROOT, env=ENV, check=True,
                              stdout=subprocess.PIPE).stdout.decode('utf-8').split('\0')[:-1]
    files = {}
    for path in git('ls-files', '--cached', '--others', '--exclude-standard'):
        full = ROOT / path
        if full.is_symlink():
            files[path] = ('link', os.readlink(full).encode())
        elif full.is_file():
            files[path] = ('executable' if os.access(full, os.X_OK) else 'file', full.read_bytes())
    return files


def started():
    """Files that the commands and the steps of the full run start."""
    lines = COMMANDS + [step[1] for step in inventory.RUNTIME_STEPS + inventory.PART_STEPS if step[0] == 'test']
    words = {word.strip('"$()').removeprefix('./') for line in lines for word in line.split()}
    return {word for word in words if '/' in word and Path(word).suffix in ('.py', '.sh', '.ps1')}


def repository_problems(files):
    lists = {'COMMANDS or the steps': started(), 'NOT_RUN': set(inventory.NOT_RUN),
             'PROGRAMS': inventory.PROGRAMS, 'LINKS': inventory.LINKS}
    problems, listed = [], Counter(path for paths in lists.values() for path in paths)
    problems += [f'{path}: is in several lists of {LISTS}' for path, count in listed.items() if count > 1]
    for name, paths in lists.items():
        problems += [f'{path}: does not exist, remove it from {name} in {LISTS}' for path in sorted(paths - set(files))]
    problems += [f'{prefix}: has no files, remove it from OWN_CHECKS in {LISTS}' for prefix in inventory.OWN_CHECKS
                 if not any(path.startswith(prefix) for path in files)]
    problems += [f'{name}: NOT_RUN in {LISTS} needs a reason' for name, reason in inventory.NOT_RUN.items() if not reason]
    for path, (kind, content) in files.items():
        if path.startswith(inventory.OWN_CHECKS):
            continue
        if (kind == 'link') != (path in inventory.LINKS):
            problems.append(f'{path}: unknown symbolic link, see LINKS in {LISTS}')
        elif path not in listed and not is_data(path, content, kind == 'executable'):
            problems.append(f'{path}: unknown file. Run a test from scripts/check.sh and add the command to COMMANDS in '
                            f'{LISTS}; name one that cannot run there in NOT_RUN with the reason, and a file that is '
                            'not a test in PROGRAMS. A new kind of data belongs to DATA_SUFFIXES or DATA_NAMES')
    return problems


@functools.lru_cache(maxsize=None)
def digest(content):
    return hashlib.sha256(content).hexdigest()


def archive_problems(archives, selected, files):
    """Compare {archive: {path: content}} and the suites selected from them with the inventories."""
    expected = [f'suite {archive}: {path}' for archive, paths in ARCHIVE_SUITES.items() for path in paths]
    problems = difference('archives', ARCHIVE_SUITES, archives, 'ARCHIVE_SUITES')
    problems += difference('test-packages.py', expected, selected, 'ARCHIVE_SUITES')
    programs = {digest(files[path][1]) for path in inventory.PROGRAMS if path in files}
    for (archive, path), reason in inventory.ARCHIVE_NOT_RUN.items():
        if path not in archives.get(archive, {}):
            problems.append(f'{archive}: {path}: does not exist, remove it from ARCHIVE_NOT_RUN in {LISTS}')
        if not reason or path in ARCHIVE_SUITES.get(archive, []):
            problems.append(f'{archive}: {path}: ARCHIVE_NOT_RUN in {LISTS} needs a reason and a file that does not run')
    for archive, contents in archives.items():
        suites = [path for path in ARCHIVE_SUITES.get(archive, []) if f'suite {archive}: {path}' in selected]
        copies = {digest(contents[path]) for path in suites if path in contents}
        for path, content in contents.items():
            if (path in ARCHIVE_SUITES.get(archive, []) or (archive, path) in inventory.ARCHIVE_NOT_RUN
                    or is_data(path, content, False) or digest(content) in copies | programs):
                continue
            problems.append(f'{archive}: {path}: unknown file. Run a test through scripts/test-packages.py and add it to '
                            f'ARCHIVE_SUITES in {LISTS}; name one that cannot run there in ARCHIVE_NOT_RUN with the '
                            'reason, and a file that is not a test in PROGRAMS')
    return problems


def load(path):
    spec = importlib.util.spec_from_file_location('loaded', ROOT / path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def packages():
    return load('scripts/test-packages.py')


def ci_scope():
    return load('scripts/ci_scope.py')


def build(repository_root, output):
    subprocess.run([sys.executable, str(ROOT / 'scripts/package.py'), '--kind', 'all', '--repo-root',
                    str(repository_root), '--output-root', str(output)], check=True, stdout=subprocess.DEVNULL)


def contents(dist):
    """{archive: {path inside it: content}}"""
    archives = {}
    for path in dist.rglob('*.zip'):
        with zipfile.ZipFile(path) as archive:
            archives[path.name] = {name.split('/', 1)[1]: archive.read(name) for name in archive.namelist()}
    return archives


def selected(module, dist, *calls):
    """The suites that these calls of test-packages.py would run."""
    output = io.StringIO()
    with contextlib.redirect_stdout(output):
        for groups in calls or [[]]:
            module.main(['--list', *groups], dist=dist)
    return Counter(output.getvalue().splitlines())


class Listed(dict):
    """Remembers the listings of check.sh: the omission tests ask for the same ones many times."""

    def __missing__(self, args):
        self[args] = commands(*args)
        return self[args]


LISTED = Listed()
FILES = repository()


def cached(*args):
    return LISTED[args]


class Sweep(unittest.TestCase):
    def sweep(self, count, cases):
        """Every case gives problems that name everything it broke; exactly `count` cases ran."""
        ran = 0
        for problems, *names in cases:
            ran += 1
            with self.subTest(names[0]):
                for name in names:
                    self.assertTrue([p for p in problems if str(name) in p], f'{name} is not named in {problems}')
        self.assertGreater(ran, 0, 'the sweep ran no case')
        self.assertEqual(ran, count)


class Composition(Sweep):
    MATRICES = ('orchestrator-runtime', *inventory.PART_SYSTEMS)

    def test_full_run_is_complete(self):
        self.assertEqual(composition_problems(JOBS), [])
        self.assertEqual(set(map(str, WORKFLOW)), {'name', 'True', 'permissions', 'jobs'})  # True is `on`.

    def test_sweep_without_cases_fails(self):
        with self.assertRaisesRegex(AssertionError, 'ran no case'):
            self.sweep(0, [])

    def changed(self, change):
        """The problems of the workflow after a change; JSON gives every system its own copy of the matrix."""
        jobs = json.loads(json.dumps(JOBS))
        change(jobs)
        return composition_problems(jobs, cached)

    def test_a_part_without_a_machine_is_noticed(self):
        def cases():
            for system in inventory.PART_SYSTEMS:
                for number, leg in enumerate(JOBS[system]['strategy']['matrix']['include']):
                    for part in leg['parts'].split():
                        def change(jobs):
                            target = jobs[system]['strategy']['matrix']['include'][number]
                            target['parts'] = ' '.join(p for p in leg['parts'].split() if p != part)
                        lost = [line for line in cached('--part', part) if line not in BUILDS]
                        yield (self.changed(change), system, *(f'{system} commands: missing: {c}.' for c in lost))
        self.sweep(3 * 7, cases())

    def test_a_machine_that_is_gone_is_noticed(self):
        def cases():
            for name in self.MATRICES:
                for number, leg in enumerate(JOBS[name]['strategy']['matrix']['include']):
                    def change(jobs):
                        del jobs[name]['strategy']['matrix']['include'][number]
                    yield self.changed(change), f'{name} machines: missing: {leg}'
        self.sweep(4 + 3 * 2, cases())

    def test_a_missing_step_is_noticed(self):
        def cases():
            for name in self.MATRICES:
                for number, step in enumerate(JOBS[name]['steps']):
                    def change(jobs):
                        del jobs[name]['steps'][number]
                    yield self.changed(change), f'{name} steps: missing: {described(step)}'
        self.sweep(17 + 3 * 6, cases())

    def test_a_changed_step_is_noticed(self):
        changes = {'if': 'false', 'shell': 'sh', 'run': 'true', 'continue-on-error': True, 'env': {'A': 'b'},
                   'working-directory': 'scripts', 'timeout-minutes': 1}
        def cases():
            for name in self.MATRICES:
                for number, step in enumerate(JOBS[name]['steps']):
                    for key, value in changes.items():
                        def change(jobs):
                            jobs[name]['steps'][number][key] = value
                        yield self.changed(change), f'{name} steps: missing: {described(step)}'
        self.sweep((17 + 3 * 6) * len(changes), cases())

    def test_other_changes_of_a_job_are_noticed(self):
        def cases():
            for name in self.MATRICES:
                for key in ('defaults', 'continue-on-error', 'container'):
                    yield self.changed(lambda jobs: jobs[name].update({key: {}})), f'{name}: unknown setting: {key}'
                yield self.changed(lambda jobs: jobs[name].update({'runs-on': 'other'})), f'{name} system: missing'
                yield self.changed(lambda jobs: jobs[name]['steps'].reverse()), f'{name} steps: the order'
                yield (self.changed(lambda jobs: jobs[name]['steps'].append({'run': 'new test'})),
                       f"{name} steps: unknown: ('new test'")
            yield self.changed(lambda jobs: jobs.update(extra={})), 'jobs: unknown: extra'
        self.sweep(4 * 6 + 1, cases())

    def test_a_missing_command_is_noticed(self):
        def cases():
            for gone in COMMANDS:
                problems = composition_problems(JOBS, lambda *args: [c for c in cached(*args) if c != gone])
                yield (problems, *(f'{where}: missing: {gone}.' for where in
                                   ('check.sh', *(f'{name} commands' for name in inventory.PART_SYSTEMS))))
        self.sweep(49, cases())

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
        self.assertEqual(repository_problems(FILES), [])
        self.assertEqual(inventory.OWN_CHECKS, ci_scope().DIRECTORIES)

    def test_an_unknown_file_is_noticed(self):
        directories = sorted({os.path.dirname(path) for path in started() | set(inventory.NOT_RUN) | inventory.PROGRAMS})
        def cases():
            for directory in ['.github', 'tests', 'plugins/pepper-new/codex', 'products/other', *directories]:
                for name in ('new_selftest.py', 'ordinary_name.py', 'suite.mjs', 'without_suffix'):
                    path = f'{directory}/{name}'
                    yield repository_problems({**FILES, path: ('file', b'assert False')}), f'{path}: unknown file'
            for path, entry in {'a.md': ('executable', b''), 'b.txt': ('file', b'#!/bin/sh\n')}.items():
                yield repository_problems({**FILES, path: entry}), f'{path}: unknown file'
            yield repository_problems({**FILES, 'c.md': ('link', b'scripts')}), 'c.md: unknown symbolic link'
        self.sweep((4 + 11) * 4 + 3, cases())

    def test_an_entry_without_its_file_is_noticed(self):
        entries = [*started(), *inventory.NOT_RUN, *inventory.PROGRAMS, *inventory.LINKS]
        self.sweep(len(entries), ((repository_problems({p: f for p, f in FILES.items() if p != path}),
                                   f'{path}: does not exist') for path in entries))
        self.sweep(2, ((repository_problems({p: f for p, f in FILES.items() if not p.startswith(prefix)}),
                        f'{prefix}: has no files') for prefix in inventory.OWN_CHECKS))

    def test_usage(self):
        for args in (('--part',), ('--part', ''), ('--part', 'other'), ('--part', 'source selftest'),
                     ('--part', 'source', 'selftest'), ('source',)):
            self.assertEqual(bash(ROOT / 'scripts/check.sh', *args).returncode, 2, args)
        self.assertEqual(bash(ROOT / 'scripts/check-parts.sh').returncode, 2)


class Archives(Sweep):
    """Compares the suites that test-packages.py selects from real archives with the inventory."""

    @classmethod
    def setUpClass(cls):
        temporary = tempfile.TemporaryDirectory(prefix='check-archives-')
        cls.addClassCleanup(temporary.cleanup)
        cls.temp = Path(temporary.name)
        cls.dist = cls.temp / 'dist'
        build(ROOT, cls.dist)
        cls.archives = contents(cls.dist)
        cls.calls = [line.split()[2:] for line in commands() if 'scripts/test-packages.py' in line]
        cls.expected = Counter(f'suite {archive}: {path}'
                               for archive, paths in ARCHIVE_SUITES.items() for path in paths)

    def selected(self, module, *calls):
        return selected(module, self.dist, *calls)

    def test_check_sh_runs_every_suite_once(self):
        self.assertTrue(all(self.calls), 'a call without a group would repeat every suite')
        self.assertEqual(self.selected(packages(), *self.calls), self.expected)
        self.assertEqual(self.selected(packages()), self.expected)
        self.assertEqual(sum(self.expected.values()), 31)

    def test_inventory_covers_every_file_of_the_archives(self):
        self.assertEqual(archive_problems(self.archives, self.selected(packages(), *self.calls), FILES), [])

    def broken(self, archive=None, path=None, content=None, gone=None):
        """The problems after a change: `path` of `archive` gets `content` or goes, or a suite is not selected."""
        archives = {name: dict(files) for name, files in self.archives.items()}
        if path and content is None:
            del archives[archive][path]
        elif path:
            archives[archive][path] = content
        return archive_problems(archives, self.expected - Counter([gone]), FILES)

    def test_a_suite_that_does_not_run_is_noticed(self):
        self.sweep(31, ((self.broken(gone=suite), f'missing: {suite}.') for suite in self.expected))

    def test_an_unknown_file_in_an_archive_is_noticed(self):
        # In every directory with code, whatever the name; in archives without code, in a new one.
        def cases():
            for archive, files in self.archives.items():
                directories = {os.path.dirname(path) for path, content in files.items()
                               if not is_data(path, content, False)} | {'new'}
                for directory in sorted(directories):
                    for name in ('new_selftest.py', 'ordinary_name.py', 'suite.mjs'):
                        yield (self.broken(archive, f'{directory}/{name}', b'assert False'),
                               f'{archive}: {directory}/{name}: unknown file')
        self.sweep((8 + 8) * 3, cases())  # Eight archives, eight directories with code.

    def test_an_exemption_without_its_file_is_noticed(self):
        self.sweep(12, ((self.broken(archive, path), f'{archive}: {path}: does not exist')
                        for archive, path in inventory.ARCHIVE_NOT_RUN))

    def test_a_copy_counts_only_while_it_is_identical_and_the_original_runs(self):
        archive, folder = 'pepper-orchestrator.plugin.zip', 'skills/pepper-orchestrator/scripts'
        run = ARCHIVE_SUITES[archive]
        copies = [path.split('/')[-1] for path in run if f'codex/{path}' not in run and not path.startswith('codex/')]
        def cases():
            for name in copies:
                copy = f'codex/{folder}/{name}'
                self.assertEqual(self.archives[archive][copy], self.archives[archive][f'{folder}/{name}'])
                yield self.broken(archive, copy, b'assert False'), f'{archive}: {copy}: unknown file'
                yield self.broken(gone=f'suite {archive}: {folder}/{name}'), f'{archive}: {copy}: unknown file'
        self.sweep(7 * 2, cases())

    def test_a_selftest_of_the_codex_adapter_alone_is_noticed(self):
        # F-4 through the real builder: the file has no canonical counterpart.
        root = self.temp / 'adapter'
        shutil.copytree(ROOT / 'plugins', root / 'plugins', ignore=shutil.ignore_patterns('__pycache__'))
        shutil.copy(ROOT / 'LICENSE', root)
        path = 'codex/skills/pepper-orchestrator/scripts/adapter_selftest.py'
        source = root / 'plugins/pepper-orchestrator' / path
        source.parent.mkdir(parents=True, exist_ok=True)
        source.write_text('raise SystemExit(1)\n', encoding='utf-8')
        build(root, root / 'dist')
        problems = archive_problems(contents(root / 'dist'), selected(packages(), root / 'dist', *self.calls), FILES)
        self.assertEqual([p.split(': unknown')[0] for p in problems], [f'pepper-orchestrator.plugin.zip: {path}'])
        self.assertIn('ARCHIVE_SUITES in scripts/ci_inventory.py', problems[0])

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
        runs = {group: self.selected(module, [group]) for group in module.GROUPS}
        for gone in module.GROUPS:
            with self.subTest(gone):
                rest = sum((run for group, run in runs.items() if group != gone), Counter())
                self.assertTrue(self.expected - rest)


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
