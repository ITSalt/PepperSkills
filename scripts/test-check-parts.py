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
PROBE = f'probe-{os.urandom(4).hex()}'  # In every path that a test makes up, so that no real file can have it.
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
    known = name in inventory.DATA_NAMES or Path(path).suffix.lower() in inventory.DATA_SUFFIXES
    return known and not executable and not content.startswith(b'#!')


def is_eval(path):
    """A file of an evaluation suite: data by its form, but something has to run it."""
    return 'evals' in Path(path.lower()).parent.parts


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


def with_space(paths):
    """The paths that splitting a line into words would break, the longest first."""
    return sorted((path for path in paths if ' ' in path), key=len, reverse=True)


def words_of(line, spaced):
    """The words of a command line. `--list` drops the quoting, so a known path with a space stays one word."""
    if not spaced:
        return line.split()
    return re.findall(rf'(?<!\S)(?:{"|".join(map(re.escape, spaced))})(?!\S)|\S+', line)


def suite_of(command):
    """The suite this command selects, read from its text; None unless it is a plain call of a runner."""
    for runner, suite in inventory.RUNNERS.items():
        head = f'python {runner}'
        if command != head and not command.startswith(f'{head} '):
            continue
        rest = command[len(head):]
        while rest:  # `--list` drops the quoting, so a value of --file ends at the next option. The last one wins.
            option = re.match(r' (?:--check-only|--file[ =](?P<file>.+?))(?= --|$)', rest)
            if not option:
                return None
            suite, rest = option['file'] or suite, rest[option.end():]
        return suite
    return None


def started():
    """Files that the commands and the steps of the full run start."""
    lines = COMMANDS + [step[1] for step in inventory.RUNTIME_STEPS + inventory.PART_STEPS if step[0] == 'test']
    spaced = with_space(FILES)
    words = {word.strip('"$()').removeprefix('./') for line in lines for word in words_of(line, spaced)}
    return {word for word in words if '/' in word and Path(word).suffix in ('.py', '.sh', '.ps1')}


def repository_problems(files):
    lists = {'COMMANDS or the steps': started(), 'NOT_RUN': set(inventory.NOT_RUN), 'EVALS': set(inventory.EVALS),
             'PROGRAMS': inventory.PROGRAMS, 'LINKS': inventory.LINKS}
    problems, listed = [], Counter(path for paths in lists.values() for path in paths)
    problems += [f'{path}: is in several lists of {LISTS}' for path, count in listed.items() if count > 1]
    for name, paths in lists.items():
        problems += [f'{path}: does not exist, remove it from {name} in {LISTS}' for path in sorted(paths - set(files))]
    problems += [f'{prefix}: has no files, remove it from OWN_CHECKS in {LISTS}' for prefix in inventory.OWN_CHECKS
                 if not any(path.startswith(prefix) for path in files)]
    problems += [f'{name}: NOT_RUN in {LISTS} needs a reason' for name, reason in inventory.NOT_RUN.items() if not reason]
    problems += [f'{path}: EVALS in {LISTS} names a command that is not in COMMANDS: {command}'
                 for path, command in inventory.EVALS.items() if command not in COMMANDS]
    problems += [f'{path}: EVALS in {LISTS} names a command that does not select it: {command}. It has to start a runner '
                 'of RUNNERS, with no option but --check-only and --file, and select this file'
                 for path, command in inventory.EVALS.items() if command in COMMANDS and suite_of(command) != path]
    problems += [f'{path}: does not exist, remove it from RUNNERS in {LISTS}'
                 for path in sorted({*inventory.RUNNERS, *inventory.RUNNERS.values()} - set(files))]
    problems += [f'{path}: rename the file. In the output of `--list` a space and `--` in its name look like an option'
                 for path in sorted({*files, *inventory.EVALS}) if is_eval(path) and ' --' in path]
    for path, (kind, content) in files.items():
        if path.startswith(inventory.OWN_CHECKS):
            continue
        if (kind == 'link') != (path in inventory.LINKS):
            problems.append(f'{path}: unknown symbolic link, see LINKS in {LISTS}')
        elif path not in listed and is_eval(path):
            problems.append(f'{path}: unknown evaluation suite. Run it from scripts/check.sh and add it to EVALS in {LISTS} '
                            'with that command, or to NOT_RUN with the reason why nothing can run it')
        elif path not in listed and not is_data(path, content, kind == 'executable'):
            problems.append(f'{path}: unknown file. If it is not a test, add this line to PROGRAMS in {LISTS}:\n{path}\n'
                            'Run a test from scripts/check.sh and add the command to COMMANDS; name one that cannot run '
                            'there in NOT_RUN with the reason. A new kind of data belongs to DATA_SUFFIXES or DATA_NAMES')
    return problems


@functools.lru_cache(maxsize=None)
def digest(content):
    return hashlib.sha256(content).hexdigest()


def archive_problems(archives, selected, files):
    """Compare {archive: {path: content}} and the suites selected from them with the inventories."""
    expected = [f'suite {archive}: {path}' for archive, paths in ARCHIVE_SUITES.items() for path in paths]
    plugins = [path.split('/')[1] for path in files if re.fullmatch(r'plugins/[^/]+/plugin\.json', path)]
    pairs = {f'{name}{suffix}' for name in plugins for suffix in ('.zip', '.plugin.zip')}
    problems = difference('archives', pairs | set(ARCHIVE_SUITES), archives, 'ARCHIVE_SUITES')
    problems += difference('test-packages.py', expected, selected, 'ARCHIVE_SUITES')
    programs = {digest(files[path][1]) for path in inventory.PROGRAMS if path in files}
    evals = {digest(files[path][1]) for path in {*inventory.EVALS, *inventory.NOT_RUN} if path in files and is_eval(path)}
    sources = {digest(content): path for path, (_, content) in files.items()}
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
                    or digest(content) in copies | programs):
                continue
            if is_eval(path):
                if digest(content) not in evals:
                    problems.append(f'{archive}: {path}: unknown evaluation suite. Add its source to EVALS in {LISTS}')
                continue
            if is_data(path, content, False):
                continue
            source = sources.get(digest(content), 'the path of its source')
            problems.append(f'{archive}: {path}: unknown file. If it is not a test, add this line to PROGRAMS in {LISTS}:\n'
                            f'{source}\nRun a test through scripts/test-packages.py and add it to ARCHIVE_SUITES; name '
                            'one that cannot run there in ARCHIVE_NOT_RUN with the reason')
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
    def assert_none(self, problems):
        """Print every problem in full: a contributor copies the missing line from here."""
        if problems:
            self.fail(f'{len(problems)} problems\n' + '\n'.join(problems))

    def sweep(self, count, cases):
        """`count` cases ran, and each gives problems that name what it broke, which no other case names."""
        ran = []
        for problems, *names in cases:
            ran.append(tuple(map(str, names)))
            with self.subTest(names[0]):
                for name in ran[-1]:
                    self.assertTrue([p for p in problems if name in p], f'{name} is not named in {problems}')
        self.assertTrue(ran, 'the sweep ran no case')
        self.assertEqual(len(ran), count)
        self.assertEqual(len(set(ran)), len(ran), 'several cases expect the same')


class Composition(Sweep):
    MATRICES = ('orchestrator-runtime', *inventory.PART_SYSTEMS)
    STEPS = len(inventory.RUNTIME_STEPS) + len(inventory.PART_SYSTEMS) * len(inventory.PART_STEPS)

    def test_full_run_is_complete(self):
        self.assert_none(composition_problems(JOBS))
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
                        yield (self.changed(change), f'{system} machines: missing: {leg}',
                               *(f'{system} commands: missing: {c}.' for c in lost))
        parts = [part for leg in inventory.PART_MACHINES for part in leg['parts'].split()]
        self.sweep(len(inventory.PART_SYSTEMS) * len(parts), cases())

    def test_a_machine_that_is_gone_is_noticed(self):
        def cases():
            for name in self.MATRICES:
                for number, leg in enumerate(JOBS[name]['strategy']['matrix']['include']):
                    def change(jobs):
                        del jobs[name]['strategy']['matrix']['include'][number]
                    yield self.changed(change), f'{name} machines: missing: {leg}'
        self.sweep(len(inventory.RUNTIME_MACHINES) + len(inventory.PART_SYSTEMS) * len(inventory.PART_MACHINES), cases())

    def test_a_missing_step_is_noticed(self):
        def cases():
            for name in self.MATRICES:
                for number, step in enumerate(JOBS[name]['steps']):
                    def change(jobs):
                        del jobs[name]['steps'][number]
                    yield self.changed(change), f'{name} steps: missing: {described(step)}'
        self.sweep(self.STEPS, cases())

    def test_a_changed_step_is_noticed(self):
        changes = {'if': 'false', 'shell': 'sh', 'run': 'true', 'continue-on-error': True, 'env': {'A': 'b'},
                   'working-directory': 'scripts', 'timeout-minutes': 1}
        def cases():
            for name in self.MATRICES:
                for number, step in enumerate(JOBS[name]['steps']):
                    for key, value in changes.items():
                        def change(jobs):
                            jobs[name]['steps'][number][key] = value
                        yield (self.changed(change), f'{name} steps: missing: {described(step)}',
                               f'{name} steps: unknown: {described({**step, key: value})}')
        self.sweep(self.STEPS * len(changes), cases())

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
        self.sweep(len(self.MATRICES) * 6 + 1, cases())

    def test_a_missing_command_is_noticed(self):
        def cases():
            for gone in COMMANDS:
                problems = composition_problems(JOBS, lambda *args: [c for c in cached(*args) if c != gone])
                yield (problems, *(f'{where}: missing: {gone}.' for where in
                                   ('check.sh', *(f'{name} commands' for name in inventory.PART_SYSTEMS))))
        self.sweep(len(COMMANDS), cases())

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
        self.assert_none(repository_problems(FILES))
        self.assertEqual(inventory.OWN_CHECKS, ci_scope().DIRECTORIES)

    def test_an_unknown_file_is_noticed(self):
        listed = started() | set(inventory.NOT_RUN) | inventory.PROGRAMS
        directories = sorted({os.path.dirname(path) for path in listed if not is_eval(path)}
                             | {'.github', PROBE, f'plugins/pepper-{PROBE}/codex', f'products/{PROBE}'})
        names = ('new_selftest.py', 'ordinary_name.py', 'suite.mjs', 'without_suffix')
        others = {f'{PROBE}/{PROBE}.md': ('executable', b''), f'{PROBE}/{PROBE}.txt': ('file', b'#!/bin/sh\n')}
        link = f'{PROBE}.md'
        def cases():
            for directory in directories:
                for name in names:
                    path = f'{directory}/{PROBE}-{name}'
                    yield (repository_problems({**FILES, path: ('file', b'assert False')}),
                           f'{path}: unknown file', f'\n{path}\n')
            for path, entry in others.items():
                yield repository_problems({**FILES, path: entry}), f'{path}: unknown file'
            yield repository_problems({**FILES, link: ('link', b'scripts')}), f'{link}: unknown symbolic link'
        self.sweep(len(directories) * len(names) + len(others) + 1, cases())

    def test_an_unknown_evaluation_suite_is_noticed(self):
        # F-6: next to the known suites, below them, and in a plugin that has none.
        directories = sorted({os.path.dirname(path) for path in FILES if is_eval(path)}
                             | {f'plugins/pepper-{PROBE}/evals', f'plugins/pepper-{PROBE}/Evals/deep'})
        names = ('regression.json', 'cases.yaml', 'README.md')
        paths = [f'{directory}/{PROBE}-{name}' for directory in directories for name in names]
        self.sweep(len(directories) * len(names), (
            (repository_problems({**FILES, path: ('file', b'{}')}), f'{path}: unknown evaluation suite')
            for path in paths))
        path = next(iter(inventory.EVALS))
        with patch.dict(inventory.EVALS, {path: 'python nothing.py'}):
            self.assertIn(f'{path}: EVALS in {LISTS} names a command that is not in COMMANDS',
                          repository_problems(FILES)[0])

    def test_a_suite_needs_a_runner_that_selects_it(self):
        runner, default = next(iter(inventory.RUNNERS.items()))

        def problems(path, command):
            with patch.dict(inventory.EVALS, {path: command}), patch(f'{__name__}.COMMANDS', [*COMMANDS, command]):
                found = repository_problems({**FILES, path: ('file', b'{}')})
            return [p for p in found if p.startswith(f'{path}: EVALS')]

        run = f'python {runner}'
        self.assertEqual(problems(default, f'{run} --check-only'), [])
        for name in ('holdout.json', 'held out.json'):
            path = f'{os.path.dirname(default)}/{name}'
            for command in (f'{run} --check-only --file {path}', f'{run} --file={path} --check-only',
                            f'{run} --file {default} --file={path}', f'{run} --file={default} --file {path}'):
                with self.subTest(command):
                    self.assertEqual(problems(path, command), [])
            for command in (
                    f'{run} --check-only',  # The command of another suite.
                    f'{run} --check-only --file {default}', f'{run} --file={path}.bak', f'{run} --file {path} more',
                    f'{run} --file {path} --file={default}', f'{run} --file={path} --file {default}',
                    f'{run} --file {path} --fil {default}', f'{run} --help --file {path}',
                    'python scripts/test-build-readonly.py',  # Copies the suite with the plugin.
                    'python scripts/test-check-parts.py', f'python scripts/package.py --file {path}'):
                with self.subTest(command):
                    self.assertEqual(len(problems(path, command)), 1)
        # F-5: the text of `--file PATH` does not tell where such a name ends, so the name itself is refused.
        for name in ('holdout.json --check-only', 'en -- fr.json'):
            path = f'{os.path.dirname(default)}/{name}'
            found = repository_problems({**FILES, path: ('file', b'{}')})
            self.assertTrue([p for p in found if p.startswith(f'{path}: rename the file')], found)
            with patch.dict(inventory.EVALS, {path: run}):
                self.assertTrue([p for p in repository_problems(FILES) if p.startswith(f'{path}: rename the file')])

    def test_an_entry_without_its_file_is_noticed(self):
        entries = [*started(), *inventory.NOT_RUN, *inventory.PROGRAMS, *inventory.LINKS, *inventory.EVALS]
        self.sweep(len(entries), ((repository_problems({p: f for p, f in FILES.items() if p != path}),
                                   f'{path}: does not exist') for path in entries))
        self.sweep(len(inventory.OWN_CHECKS), ((repository_problems({p: f for p, f in FILES.items() if not p.startswith(prefix)}),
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
        self.assertTrue(self.expected)

    def test_inventory_covers_every_file_of_the_archives(self):
        self.assert_none(archive_problems(self.archives, self.selected(packages(), *self.calls), FILES))

    def broken(self, archive=None, path=None, content=None, gone=None):
        """The problems after a change: `path` of `archive` gets `content` or goes, or a suite is not selected."""
        archives = {name: dict(files) for name, files in self.archives.items()}
        if path and content is None:
            del archives[archive][path]
        elif path:
            archives[archive][path] = content
        return archive_problems(archives, self.expected - Counter([gone]), FILES)

    def test_a_suite_that_does_not_run_is_noticed(self):
        self.sweep(len(self.expected), ((self.broken(gone=suite), f'missing: {suite}.') for suite in self.expected))

    def test_an_unknown_file_in_an_archive_is_noticed(self):
        # In every directory with code, whatever the name, and in a new one of every archive.
        directories = [(archive, directory) for archive, files in self.archives.items() for directory in sorted(
            {os.path.dirname(path) for path, content in files.items() if not is_data(path, content, False)} | {PROBE})]
        names = ('new_selftest.py', 'ordinary_name.py', 'suite.mjs')
        self.assertEqual({archive for archive, _ in directories}, set(self.archives))
        paths = [(archive, f'{directory}/{PROBE}-{name}') for archive, directory in directories for name in names]
        self.sweep(len(directories) * len(names), (
            (self.broken(archive, path, b'assert False'), f'{archive}: {path}: unknown file') for archive, path in paths))

    def test_an_unknown_evaluation_suite_in_an_archive_is_noticed(self):
        path = f'evals/{PROBE}.json'
        self.sweep(len(self.archives), ((self.broken(archive, path, b'{}'),
                                         f'{archive}: {path}: unknown evaluation suite') for archive in self.archives))

    def test_a_missing_archive_is_noticed(self):
        self.sweep(len(self.archives), (
            (archive_problems({name: files for name, files in self.archives.items() if name != gone}, self.expected, FILES),
             f'archives: missing: {gone}.') for gone in self.archives))

    def test_an_exemption_without_its_file_is_noticed(self):
        self.sweep(len(inventory.ARCHIVE_NOT_RUN), ((self.broken(archive, path), f'{archive}: {path}: does not exist')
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
                suite = f'suite {archive}: {folder}/{name}'
                yield self.broken(gone=suite), f'missing: {suite}.', f'{archive}: {copy}: unknown file'
        self.sweep(len(copies) * 2, cases())

    def test_a_selftest_of_the_codex_adapter_alone_is_noticed(self):
        # F-4 through the real builder: the file has no canonical counterpart.
        root = self.temp / 'adapter'
        shutil.copytree(ROOT / 'plugins', root / 'plugins', ignore=shutil.ignore_patterns('__pycache__'))
        shutil.copy(ROOT / 'LICENSE', root)
        path = f'codex/skills/pepper-orchestrator/{PROBE}/{PROBE}_selftest.py'
        source = root / 'plugins/pepper-orchestrator' / path
        source.parent.mkdir(parents=True, exist_ok=True)
        source.write_text('raise SystemExit(1)\n', encoding='utf-8')
        build(root, root / 'dist')
        problems = archive_problems(contents(root / 'dist'), selected(packages(), root / 'dist', *self.calls), FILES)
        self.assertEqual([p.split(': unknown')[0] for p in problems], [f'pepper-orchestrator.plugin.zip: {path}'])
        self.assertIn('add it to ARCHIVE_SUITES', problems[0])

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


class Contributions(unittest.TestCase):
    """Plays a contributor to other plugins on a copy of the repository and runs the classes above there."""

    SKILL = 'plugins/pepper-creative-mode/skills/pepper-creative-mode'
    PROMPT = 'plugins/pepper-prompt-engineer/skills/pepper-prompt-engineer'
    HARNESS = f'{PROMPT}/scripts/run_evals.py'

    @classmethod
    def setUpClass(cls):
        temporary = tempfile.TemporaryDirectory(prefix='check-contributions-')
        cls.addClassCleanup(temporary.cleanup)
        cls.root = Path(temporary.name)
        for path, (kind, content) in FILES.items():
            full = cls.root / path
            full.parent.mkdir(parents=True, exist_ok=True)
            if kind == 'link':
                full.symlink_to(content.decode())
            else:
                full.write_bytes(content)
                full.chmod(0o755 if kind == 'executable' else 0o644)
        # As on a system that ignores case: a new file that differs from a known one only in case stays unseen.
        for args in (('init', '-q'), ('config', 'core.ignorecase', 'true'), ('add', '-A', '-f'),
                     ('commit', '-q', '-m', 'copy')):
            cls.git(*args)

    @classmethod
    def git(cls, *args):
        subprocess.run(['git', *args], cwd=cls.root, env=ENV, check=True)

    def tearDown(self):
        self.git('reset', '-q', '--hard')
        self.git('clean', '-q', '-f', '-d', '-x')

    def write(self, *paths, content='print(1)\n'):
        for path in paths:
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text(content, encoding='utf-8')

    def plugin(self, name):
        self.write(f'plugins/{name}/plugin.json', content=json.dumps({'name': name, 'version': '0.0.1'}))
        self.write(f'plugins/{name}/skills/{name}/SKILL.md', f'plugins/{name}/LICENSE', content='# Text\n')

    def check(self, *names):
        """Run these tests of the copy at the same time and return what failed."""
        runs = [subprocess.Popen([sys.executable, 'scripts/test-check-parts.py', name], cwd=self.root, env=ENV,
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True) for name in names]
        outputs = [run.communicate()[0] for run in runs]
        return ''.join(output for run, output in zip(runs, outputs) if run.returncode)

    def replace(self, path, old, new):
        text = (self.root / path).read_text(encoding='utf-8')
        self.assertEqual(text.count(old), 1, old)
        (self.root / path).write_text(text.replace(old, new), encoding='utf-8')

    def program(self, *paths):
        """Register scripts as the failed check says to."""
        marker = 'PROGRAMS = set(filter(None, """\n'
        self.replace(LISTS, marker, marker + ''.join(f'{path}\n' for path in paths))

    def suite(self, path, command):
        """Add an evaluation suite, a copy of the known one, and register it with `command`."""
        self.write(path, content=(ROOT / self.PROMPT / 'evals/evals.json').read_text(encoding='utf-8'))
        self.replace(LISTS, 'EVALS = {\n', f'EVALS = {{\n    {path!r}: {command!r},\n')

    def command(self, script, *args):
        """Add a command to check.sh and to COMMANDS, and return it as `--list` prints it."""
        line = ' '.join(['python', script, *args])
        quoted = ' '.join(f'"{word}"' for word in (script, *args))
        self.replace('scripts/check.sh', 'run source "$PYTHON" scripts/test-github-templates.py\n',
                     'run source "$PYTHON" scripts/test-github-templates.py\n'
                     f'run source "$PYTHON" {quoted}\n')
        self.replace(LISTS, 'python scripts/test-github-templates.py\n',
                     f'python scripts/test-github-templates.py\n{line}\n')
        return line

    def test_contributions(self):
        # Text, pictures and data, also as a new plugin, need no entry; every script needs one line (F-7).
        texts = [f'{self.SKILL}/{PROBE}/{PROBE}.{kind}' for kind in ('md', 'PNG', 'svg', 'csv', 'json')]
        self.write(*texts, content='text\n')
        text, tool = f'pepper-{PROBE}-text', f'pepper-{PROBE}-tool'
        self.plugin(text)
        self.assertEqual(self.check('Composition.test_every_test_file_is_in_the_complete_run',
                                    'Archives.test_inventory_covers_every_file_of_the_archives'), '')
        self.plugin(tool)
        module, script = f'{self.SKILL}/{PROBE}/{PROBE}.py', f'plugins/{tool}/skills/{tool}/scripts/{PROBE}.py'
        self.write(module, content='print(1)\n')
        self.write(script, content='print(2)\n')
        failed = self.check('Composition.test_every_test_file_is_in_the_complete_run')
        lines = set(re.findall(r'add this line to PROGRAMS in \S+:\n(.*)\n', failed))
        self.assertEqual(lines, {module, script}, failed)
        self.program(*sorted(lines))
        self.assertEqual(self.check('Composition', 'Archives'), '')

    def occupy(self):
        """A new plugin with names that probes once had, one in another case and one where a directory was."""
        name = f'pepper-{PROBE}-busy'
        self.plugin(name)
        skill = f'plugins/{name}/skills/{name}'
        taken = [f'{skill}/scripts/{file}' for file in ('Helper.py', 'new_selftest.py', 'image tools')]
        self.write(*taken)
        (self.root / taken[-1]).chmod(0o755)
        self.program(*taken)
        suite = f'{skill}/evals/regression.json'
        self.suite(suite, self.command(self.HARNESS, '--check-only', '--file', suite))
        self.git('add', '-A')  # Git hides a case variant of a file that it tracks.
        return skill

    def test_a_command_that_only_copies_a_suite_does_not_run_it(self):
        # RB-101: build tests copy every plugin, so they open a suite that nothing evaluates.
        path = f'{self.PROMPT}/evals/{PROBE}.json'
        other = 'python scripts/test-build-readonly.py'
        self.suite(path, other)
        self.write(path, content='{"evals": []}')
        test = 'Composition.test_every_test_file_is_in_the_complete_run'
        self.assertIn(f'{path}: EVALS in {LISTS} names a command that does not select it: {other}.', self.check(test))
        line = self.command(self.HARNESS, '--check-only', '--file', path)
        self.replace(LISTS, f'{path!r}: {other!r}', f'{path!r}: {line!r}')
        self.assertEqual(self.check(test), '')

    def test_registered_files_may_have_the_names_of_the_probes(self):
        # RB-99, F-7: the sweeps run over directories where such names are registered.
        self.occupy()
        self.assertEqual(self.check('Composition.test_every_test_file_is_in_the_complete_run',
                                    'Composition.test_an_unknown_evaluation_suite_is_noticed',
                                    'Composition.test_an_unknown_file_is_noticed',
                                    'Archives.test_an_unknown_file_in_an_archive_is_noticed',
                                    'Archives.test_an_unknown_evaluation_suite_in_an_archive_is_noticed'), '')

    def test_a_path_may_have_a_space(self):
        # RB-100: one line a path in PROGRAMS; a command of check.sh and a suite may have a space as well.
        # F-6, F-7: a contribution beside registered files that have the names probes once had.
        skill = self.occupy()
        module = f'{skill}/{PROBE} tools/{PROBE}.py'
        helper = f'{skill}/{PROBE}/{PROBE}.py'
        suite = f'{self.PROMPT}/evals/{PROBE}/{PROBE} held out.json'
        test = f'scripts/{PROBE}/{PROBE} two words.py'
        edge = f' {PROBE}/{PROBE}.py'  # Its space starts the line, here the first one of the list.
        self.write(module, helper, test, edge)
        failed = self.check('Composition.test_every_test_file_is_in_the_complete_run')
        for path in (module, helper, edge):
            self.assertIn(f'add this line to PROGRAMS in {LISTS}:\n{path}\n', failed)
        self.program(edge, '', module, helper)  # An empty line is no path.
        self.command(test)
        self.suite(suite, self.command(self.HARNESS, '--check-only', '--file', suite))
        self.assertEqual(self.check('Composition.test_full_run_is_complete',
                                    'Composition.test_every_test_file_is_in_the_complete_run',
                                    'Composition.test_an_entry_without_its_file_is_noticed',
                                    'Archives.test_inventory_covers_every_file_of_the_archives'), '')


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
