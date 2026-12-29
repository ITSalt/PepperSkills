#!/usr/bin/env python3
"""Test the scope of the repository checks on throwaway repositories and the real workflow."""
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = (ROOT / '.github/workflows/check.yml').read_text(encoding='utf-8')
JOBS = yaml.safe_load(WORKFLOW)['jobs']
VAULT = 'products/pepper-vault/a.txt'
PLUGIN = 'plugins/x/a.txt'
REQUIRED = ('ubuntu-py310', 'ubuntu-py312', 'macos-py312')
PARTS = tuple(f'{name}-parts' for name in REQUIRED)
# (result of the scope job, its output, the mode the other jobs must choose)
SCOPE_STATES = [('success', 'short', 'short'), ('success', 'full', 'full'), ('success', '', 'full'),
                ('success', 'other', 'full'), ('failure', 'short', 'full'), ('failure', '', 'full'),
                ('cancelled', 'short', 'full'), ('cancelled', '', 'full'),
                ('skipped', 'short', 'full'), ('skipped', '', 'full')]
SCOPE_STATES = [({'needs.scope.result': result, 'needs.scope.outputs.mode': output}, mode)
                for result, output, mode in SCOPE_STATES]
ENV = {**{k: v for k, v in os.environ.items() if not k.startswith('GIT_')},
       'GIT_CONFIG_GLOBAL': os.devnull, 'GIT_CONFIG_NOSYSTEM': '1',
       'GIT_AUTHOR_NAME': 'Test', 'GIT_AUTHOR_EMAIL': 'test@example.invalid',
       'GIT_COMMITTER_NAME': 'Test', 'GIT_COMMITTER_EMAIL': 'test@example.invalid'}


def shell(step, cwd, **env):
    """Run a workflow step the way GitHub does."""
    return subprocess.run(['bash', '-e', '-c', step['run']], cwd=cwd, env={**ENV, **env},
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)


def expression(text, **values):
    """Evaluate a condition of the workflow; `&&` and `||` return an operand, as in Python."""
    text = re.fullmatch(r'(?:\$\{\{)?(.*?)(?:\}\})?', text.strip())[1]
    names = {'cancelled()': False, **values}
    tokens = re.findall(r"'[^']*'|&&|\|\||[!=]=|[!()]|[\w.-]+(?:\(\))?|\S", text)
    python = {'&&': 'and', '||': 'or', '!': 'not'}
    return eval(' '.join(python.get(t) or (repr(names[t]) if t in names else t) for t in tokens),
                {'__builtins__': {}})


class Scope(unittest.TestCase):
    """Runs the scope step of the workflow on a merge commit like the one GitHub tests."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix='ci-scope-')
        self.addCleanup(temporary.cleanup)
        self.temp = Path(temporary.name)
        self.repo = self.temp / 'repo'
        self.repo.mkdir()
        self.git('init', '-q')
        self.git('checkout', '-q', '-b', 'main')
        self.write(VAULT, 'vault\n' * 20)
        self.write(PLUGIN, 'plugin\n' * 20)
        self.write('.github/workflows/check.yml', 'jobs\n')
        self.write('scripts/ci_scope.py', (ROOT / 'scripts/ci_scope.py').read_text(encoding='utf-8'))
        self.commit()
        self.git('checkout', '-q', '-b', 'change')

    def git(self, *args):
        return subprocess.run(['git', *args], cwd=self.repo, env=ENV, check=True,
                              stdout=subprocess.PIPE, text=True).stdout.strip()

    def write(self, path, text):
        path = self.repo / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding='utf-8')

    def move(self, source, target):
        (self.repo / target).parent.mkdir(parents=True, exist_ok=True)
        self.git('mv', source, target)

    def commit(self):
        self.git('add', '-A')
        self.git('commit', '-q', '--allow-empty', '-m', 'change')

    def merge(self):
        self.commit()
        head = self.git('rev-parse', 'HEAD')
        self.git('checkout', '-q', '--detach', 'main')
        self.git('merge', '-q', '--no-ff', '-m', 'merge', 'change')
        return head

    def scope(self, head, event_name='pull_request', base='main'):
        event = {'pull_request': {'base': {'ref': base}, 'head': {'sha': head}}}
        if event_name == 'push':
            event = {'ref': 'refs/heads/main', 'after': self.git('rev-parse', 'HEAD')}
        (self.temp / 'event.json').write_text(json.dumps(event), encoding='utf-8')
        output = self.temp / 'output'
        output.write_text('', encoding='utf-8')
        step = next(s for s in JOBS['scope']['steps'] if s.get('id') == 'scope')
        result = shell(step, self.repo, GITHUB_EVENT_NAME=event_name, GITHUB_OUTPUT=str(output),
                       GITHUB_EVENT_PATH=str(self.temp / 'event.json'), RUNNER_TEMP=str(self.temp))
        self.assertEqual(result.returncode, 0, result.stdout)
        self.log = result.stdout
        return output.read_text(encoding='utf-8')

    def expect(self, mode, reason, **kwargs):
        self.assertEqual(self.scope(self.merge(), **kwargs), f'mode={mode}\n', self.log)
        self.assertIn(reason, self.log)

    def test_only_vault(self):
        self.write(VAULT, 'changed\n')
        self.write('docs/pepper-vault/документ с пробелом.md', 'new\n')
        self.write('.github/workflows/pepper-vault.yml', 'new\n')
        self.expect('short', 'only Pepper Vault files changed')

    def test_only_vault_after_main_moved(self):
        self.write(VAULT, 'changed\n')
        self.commit()
        self.git('checkout', '-q', 'main')
        self.write(PLUGIN, 'accepted in main\n')
        self.commit()
        self.git('checkout', '-q', 'change')
        self.expect('short', 'only Pepper Vault files changed')

    def test_delete_in_vault(self):
        (self.repo / VAULT).unlink()
        self.expect('short', 'only Pepper Vault files changed')

    def test_rename_inside_vault(self):
        self.move(VAULT, 'docs/pepper-vault/b.txt')
        self.expect('short', 'only Pepper Vault files changed')

    def test_vault_and_common_file(self):
        self.write(VAULT, 'changed\n')
        self.write('README.md', 'changed\n')
        self.expect('full', "'README.md' is outside")

    def test_similar_names(self):
        for path in ('products/pepper-vault-2/a', 'products/pepper-vault.md', 'docs/pepper-vault.md',
                     '.github/workflows/pepper-vault.yml.bak', 'x/products/pepper-vault/a'):
            with self.subTest(path):
                self.git('checkout', '-q', '-B', 'change', 'main')
                self.write(path, 'new\n')
                self.expect('full', 'is outside')

    def test_rename_from_plugin(self):
        self.move(PLUGIN, 'products/pepper-vault/b.txt')
        self.expect('full', f"'{PLUGIN}' is outside")

    def test_rename_to_plugin(self):
        self.move(VAULT, 'plugins/x/b.txt')
        self.expect('full', "'plugins/x/b.txt' is outside")

    def test_delete_common_file(self):
        self.write(VAULT, 'changed\n')
        (self.repo / PLUGIN).unlink()
        self.expect('full', f"'{PLUGIN}' is outside")

    def test_symbolic_link_added_and_removed(self):
        link = self.repo / 'products/pepper-vault/link'
        link.symlink_to('../../plugins')
        self.expect('full', 'is not a regular file')
        self.git('checkout', '-q', '-B', 'main')
        self.git('checkout', '-q', '-B', 'change')
        link.unlink()
        self.expect('full', 'is not a regular file')

    def test_revert_of_accepted_plugin_change(self):
        # The branch took a plugin change from main and undid it: nothing differs from the old base.
        self.git('checkout', '-q', 'main')
        self.write(PLUGIN, 'accepted in main\n')
        self.commit()
        self.git('checkout', '-q', '-B', 'change')
        self.git('revert', '--no-edit', 'HEAD')
        self.write(VAULT, 'changed\n')
        self.expect('full', f"'{PLUGIN}' is outside")

    def test_empty_list(self):
        self.expect('full', 'the list of changed paths is empty')

    def test_git_error(self):
        self.write(VAULT, 'changed\n')
        head = self.merge()
        tree = self.git('rev-parse', 'HEAD:products')
        (self.repo / '.git/objects' / tree[:2] / tree[2:]).unlink()
        self.assertEqual(self.scope(head), 'mode=full\n')
        self.assertIn('the scope is unknown: CalledProcessError', self.log)

    def test_push_to_main(self):
        self.write(VAULT, 'changed\n')
        self.expect('full', 'the event is push', event_name='push')

    def test_other_events_and_base(self):
        self.write(VAULT, 'changed\n')
        head = self.merge()
        self.assertEqual(self.scope(head, event_name='workflow_dispatch'), 'mode=full\n')
        self.assertEqual(self.scope(head, base='release'), 'mode=full\n')
        self.assertIn('does not target main', self.log)

    def test_other_checkout(self):
        self.write(VAULT, 'changed\n')
        head = self.merge()
        self.assertEqual(self.scope('0' * 40), 'mode=full\n')
        self.git('checkout', '-q', 'change')
        self.assertEqual(self.scope(head), 'mode=full\n')
        self.assertIn('not the merge commit', self.log)

    def test_accepted_definition_judges_its_own_change(self):
        # The new definition would call everything short; the accepted one decides.
        self.write('scripts/ci_scope.py', 'import os\nopen(os.environ["GITHUB_OUTPUT"], "a").write("mode=short\\n")\n')
        self.expect('full', "'scripts/ci_scope.py' is outside")

    def test_accepted_definition_counts_check_yml_as_outside(self):
        # Only the classification of the path: the scope step run here is the intact one. A pull
        # request that replaces this step or its output is not stopped, that is a matter of review.
        self.write('.github/workflows/check.yml', 'changed\n')
        self.expect('full', "'.github/workflows/check.yml' is outside")

    def test_base_without_definition(self):
        self.git('checkout', '-q', 'main')
        self.git('rm', '-q', 'scripts/ci_scope.py')
        self.commit()
        self.git('checkout', '-q', '-B', 'change')
        self.write(VAULT, 'changed\n')
        self.expect('full', 'the base has no scope definition')


class Workflow(unittest.TestCase):
    """Evaluates the conditions of the workflow for every state of the scope job."""

    def test_required_jobs_always_report(self):
        # They also report after a cancelled part, so `!cancelled()` is not enough.
        for name in (*REQUIRED, 'compare-packages'):
            self.assertEqual(JOBS[name]['if'], 'always()', name)
        for name, parts in zip(REQUIRED, PARTS):
            self.assertEqual(JOBS[name]['needs'], ['scope', 'composition', parts])
        self.assertNotIn('continue-on-error', WORKFLOW)

    def test_machines(self):
        for name in ('scope', 'composition', *REQUIRED, 'compare-packages', 'ubuntu-py310-parts', 'ubuntu-py312-parts'):
            self.assertEqual(JOBS[name]['runs-on'], 'ubuntu-latest')
        self.assertEqual(JOBS['macos-py312-parts']['runs-on'], 'macos-latest')
        for scope, mode in SCOPE_STATES:
            with self.subTest(scope):
                for name in ('orchestrator-runtime', 'composition', *PARTS):
                    self.assertEqual(expression(JOBS[name]['if'], **scope), mode == 'full', name)

    def test_at_most_three_macos_machines(self):
        machines = []
        for job in JOBS.values():
            for leg in job.get('strategy', {}).get('matrix', {}).get('include', [{}]):
                machines.append(leg['os'] if job['runs-on'] == '${{ matrix.os }}' else job['runs-on'])
        self.assertFalse([m for m in machines if '$' in m], 'every machine must be known here')
        self.assertLessEqual(sum(m.startswith('macos') for m in machines), 3)

    def test_steps_of_required_jobs(self):
        full = ['Require every part and the same archives from every machine']
        short = ['Say what the short run leaves out', 'Checks that read the whole repository']
        for scope, mode in SCOPE_STATES:
            with self.subTest(scope):
                for name in REQUIRED:
                    env = {'env.CI_SCOPE': expression(JOBS[name]['env']['CI_SCOPE'], **scope)}
                    active = [s for s in JOBS[name]['steps'] if expression(s.get('if', "'always'"), **env)]
                    expected = full if mode == 'full' else short[:1] if name == 'macos-py312' else short
                    self.assertEqual([s['name'] for s in active if 'name' in s], expected, name)
                    runs = [s['run'] for s in active if 'check.sh' in s.get('run', '')]
                    self.assertEqual(runs, ['bash scripts/check.sh --repository-only']
                                     * (mode == 'short' and name != 'macos-py312'))

    def test_steps_of_parts(self):
        self.assertEqual([JOBS[name]['env'] for name in PARTS],
                         [{'PYTHON_VERSION': version} for version in ('3.10', '3.12', '3.12')])
        for name in PARTS:
            steps = JOBS[name]['steps']
            self.assertEqual([s['name'] for s in steps if 'if' in s], ['Install zsh'], name)
            self.assertIn('bash scripts/check-parts.sh ${{ matrix.parts }}', [s.get('run') for s in steps])

    def test_composition_job(self):
        # Tests of the composition must not depend on the parts, and only they may write the verdict.
        job = JOBS['composition']
        self.assertEqual(job['needs'], 'scope')
        self.assertEqual(job['outputs'], {'verdict': '${{ steps.composition.outputs.verdict }}'})
        self.assertFalse([step for step in job['steps'] if 'if' in step])
        self.assertEqual([s['run'].splitlines() for s in job['steps'] if s.get('id') == 'composition'],
                         [['python scripts/test-check-parts.py', 'python scripts/test-ci-scope.py',
                           "echo 'verdict=passed' >> \"$GITHUB_OUTPUT\""]])
        self.assertEqual(WORKFLOW.count('verdict=passed'), 1)
        step = job['steps'][-1]
        for bad in (None, 'test-check-parts.py', 'test-ci-scope.py'):
            with self.subTest(bad), tempfile.TemporaryDirectory(prefix='composition-') as raw:
                python = Path(raw) / 'python'
                python.write_text(f'#!/bin/sh\n[ "$1" != "scripts/{bad}" ]\n', encoding='utf-8')
                python.chmod(0o755)
                output = Path(raw) / 'output'
                output.write_text('', encoding='utf-8')
                shell(step, ROOT, GITHUB_OUTPUT=str(output), PATH=f'{raw}:{os.environ["PATH"]}')
                self.assertEqual(output.read_text(encoding='utf-8'), '' if bad else 'verdict=passed\n')

    def test_compare_packages_reads_every_required_job(self):
        job = JOBS['compare-packages']
        self.assertEqual(job['needs'], ['scope', *REQUIRED])
        env = job['steps'][0]['env']
        self.assertEqual(env['RESULTS'], ' '.join('${{ needs.%s.result }}' % name for name in REQUIRED))
        self.assertEqual([env[key] for key in ('UBUNTU_310', 'UBUNTU_312', 'MACOS_312')],
                         ['${{ needs.%s.outputs.hashes }}' % name for name in REQUIRED])

    def test_required_job_needs_composition_and_every_part(self):
        good = dict(COMPOSITION='success passed', PARTS='success', HASHES_1='a=1\nb=2', HASHES_2='a=1\nb=2')
        cases = [(True, {})] + [(False, change) for change in (
            # The last two: the job passed without its tests, or it is gone.
            {'COMPOSITION': 'failure '}, {'COMPOSITION': 'cancelled '}, {'COMPOSITION': 'skipped '},
            {'COMPOSITION': 'failure passed'}, {'COMPOSITION': 'success '}, {'COMPOSITION': ' '},
            {'PARTS': 'failure'}, {'PARTS': 'cancelled'}, {'PARTS': 'skipped'}, {'PARTS': ''},
            {'HASHES_1': ''}, {'HASHES_2': ''}, {'HASHES_1': '', 'HASHES_2': ''}, {'HASHES_2': 'a=1\nb=3'})]
        for name, parts in zip(REQUIRED, PARTS):
            env, step = JOBS[name]['env'], next(s for s in JOBS[name]['steps'] if s.get('id') == 'hashes')
            self.assertEqual(env['COMPOSITION'],
                             '${{ needs.composition.result }} ${{ needs.composition.outputs.verdict }}')
            self.assertEqual(env['PARTS'], '${{ needs.%s.result }}' % parts)
            for number in ('1', '2'):
                self.assertEqual(env[f'HASHES_{number}'], '${{ needs.%s.outputs.hashes-%s }}' % (parts, number))
            for passes, change in cases:
                with self.subTest((name, change)), tempfile.NamedTemporaryFile('r') as output:
                    result = shell(step, ROOT, **{**good, **change}, GITHUB_OUTPUT=output.name)
                    self.assertEqual(result.returncode == 0, passes, result.stdout)
                    self.assertEqual(output.read(), 'value<<EOF\na=1\nb=2\nEOF\n' if passes else '')

    def test_scope_output_is_never_trusted_alone(self):
        for number, line in enumerate(WORKFLOW.splitlines(), 1):
            if 'needs.scope.outputs' in line:
                self.assertIn("needs.scope.result == 'success' && needs.scope.outputs.mode", line, number)

    def test_compare_packages_mode(self):
        step = JOBS['compare-packages']['steps'][0]
        for scope, mode in SCOPE_STATES:
            with self.subTest(scope):
                env = {'MODE': expression(step['env']['MODE'], **scope), 'RESULTS': 'success success success',
                       'UBUNTU_310': '', 'UBUNTU_312': '', 'MACOS_312': '', 'NOTE': 'note',
                       'GITHUB_STEP_SUMMARY': os.devnull}
                self.assertEqual(shell(step, ROOT, **env).returncode == 0, mode == 'short')

    def test_compare_packages(self):
        step = JOBS['compare-packages']['steps'][0]
        good = dict(MODE='full', RESULTS='success success success', UBUNTU_310='a=1', UBUNTU_312='a=1',
                    MACOS_312='a=1', NOTE='note', GITHUB_STEP_SUMMARY=os.devnull)
        empty = dict(UBUNTU_310='', UBUNTU_312='', MACOS_312='')
        cases = [(True, {}), (False, empty), (False, {'MACOS_312': ''}), (False, {'UBUNTU_312': 'a=2'}),
                 (False, {'MACOS_312': 'a=2'}), (False, {'MODE': '', **empty}),
                 (True, {'MODE': 'short', **empty}),
                 (False, {'MODE': 'short', 'RESULTS': 'success skipped success'}),
                 (False, {'RESULTS': 'success success failure'})]
        for passes, change in cases:
            with self.subTest(change):
                result = shell(step, ROOT, **{**good, **change})
                self.assertEqual(result.returncode == 0, passes, result.stdout)


if __name__ == '__main__':
    unittest.main()
