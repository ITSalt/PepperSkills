#!/usr/bin/env python3
"""Test the scope of the repository checks on throwaway repositories and the real workflow."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parent.parent
JOBS = yaml.safe_load((ROOT / '.github/workflows/check.yml').read_text(encoding='utf-8'))['jobs']
VAULT = 'products/pepper-vault/a.txt'
PLUGIN = 'plugins/x/a.txt'
SHORT = "needs.scope.outputs.mode == 'short'"
FULL = "needs.scope.outputs.mode != 'short'"
ENV = {**{k: v for k, v in os.environ.items() if not k.startswith('GIT_')},
       'GIT_CONFIG_GLOBAL': os.devnull, 'GIT_CONFIG_NOSYSTEM': '1',
       'GIT_AUTHOR_NAME': 'Test', 'GIT_AUTHOR_EMAIL': 'test@example.invalid',
       'GIT_COMMITTER_NAME': 'Test', 'GIT_COMMITTER_EMAIL': 'test@example.invalid'}


def shell(step, cwd, **env):
    """Run a workflow step the way GitHub does."""
    return subprocess.run(['bash', '-e', '-c', step['run']], cwd=cwd, env={**ENV, **env},
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)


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

    def test_change_of_the_checks_themselves(self):
        # The new definition would call everything short; the accepted one decides.
        self.write('scripts/ci_scope.py', 'import os\nopen(os.environ["GITHUB_OUTPUT"], "a").write("mode=short\\n")\n')
        self.expect('full', "'scripts/ci_scope.py' is outside")
        self.git('checkout', '-q', '-B', 'change', 'main')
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
    def test_required_jobs_always_report(self):
        for name in ('ubuntu-py310', 'ubuntu-py312', 'macos-py312'):
            self.assertEqual(JOBS[name]['if'], '${{ !cancelled() }}', name)
        self.assertEqual(JOBS['compare-packages']['if'], 'always()')

    def test_short_run_uses_only_linux(self):
        self.assertEqual(JOBS['orchestrator-runtime']['if'], '${{ !cancelled() && ' + FULL + ' }}')
        self.assertEqual(JOBS['macos-py312']['runs-on'],
                         '${{ ' + SHORT + " && 'ubuntu-latest' || 'macos-latest' }}")
        for name in ('scope', 'ubuntu-py310', 'ubuntu-py312', 'compare-packages'):
            self.assertEqual(JOBS[name]['runs-on'], 'ubuntu-latest')

    def test_full_run_keeps_every_command(self):
        for name in ('ubuntu-py310', 'ubuntu-py312', 'macos-py312'):
            steps = {s['name']: s for s in JOBS[name]['steps'] if 'name' in s}
            for step in ('Prepare test dependencies', 'Offline test suite and package checks',
                         'Record package hashes'):
                self.assertEqual(steps[step]['if'], FULL, (name, step))
            self.assertEqual(steps['Offline test suite and package checks']['run'], 'bash scripts/check.sh')
            self.assertEqual(steps['Say what the short run leaves out']['if'], SHORT)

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
