#!/usr/bin/env python3
"""Regressions of reported defects (GitHub Issues), one test per Issue. Offline: gh, tmux and the CLIs are stubs."""
import argparse
import contextlib
import io
import json
import os
os.environ['ORCH_SESSION_CLIENT'] = 'none'
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import acceptance
import autonomy as a
import autonomy_selftest
import claude_adapter
import codex_adapter
import delivery
import orch
import plugin_report
import private_owner
import runtime_selftest
import state_io
import streams


class LaunchedWorkerTests(unittest.TestCase):
    """Issues #72, #73, #76, #78: workers that a Claude Code coordinator starts itself."""

    setUp = autonomy_selftest.ClaudeAutonomyTests.setUp
    run_json = autonomy_selftest.ClaudeAutonomyTests.run_json
    stub = autonomy_selftest.ClaudeLaunchTests.stub
    configure = autonomy_selftest.ClaudeLaunchTests.configure
    wait_exit = autonomy_selftest.ClaudeLaunchTests.wait_exit

    def fresh(self):
        return orch.Workspace(self.root)

    def launch(self, text, wp='WP-A-02', cli='claude', model='sonnet', **values):
        self.stub(text)
        a.launch_local(self.fresh(), wp, 'coord-0001', 1, cli, model, 'high', 'fixture', **values)
        run = a.registry(self.fresh())[1]['launches'][wp]
        self.wait_exit(run)
        return run

    def test_72_finished_claude_worker_does_not_block_the_next_launch(self):
        self.configure()
        run = self.launch('READY https://github.com/example/repo/pull/2 ' + self.sha)
        ws = self.fresh()
        fact = a.observations(ws, a.registry(ws)[1])['sessions']['claude:' + run['thread_id']]
        self.assertNotIn('error', fact)
        self.assertEqual(fact['thread']['status']['type'], 'idle')
        self.assertEqual(fact['thread']['turns'][0]['status'], 'completed')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'DONE')
        self.h.cli('--workspace', self.root, 'new-wp', 'a', 'third')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-03', 'status', 'READY')
        plan = a.next_actions(self.fresh())
        self.assertIn(('WP-A-03', 'launch'), [(x.get('wp'), x['kind']) for x in plan['actions']], plan['waiting'])

    def test_72_live_and_vanished_claude_worker(self):
        self.configure()
        run = self.launch('READY x')
        ws = self.fresh()
        key = 'claude:' + run['thread_id']
        _, data = a.registry(ws)
        Path(run['exit_file']).unlink()
        live = {'state': 'live'}
        with patch.object(a, 'process_observation', return_value=live):
            self.assertEqual(a.observations(ws, data)['sessions'][key]['thread']['status']['type'], 'active')
        with patch.object(a, 'process_observation', return_value={'state': 'unavailable', 'reason': 'fixture'}):
            self.assertIn('not observable', a.observations(ws, data)['sessions'][key]['error'])

    def test_73_answer_relaunches_the_worker_after_a_question(self):
        self.configure()
        first = self.launch('QUESTION: which table owns the totals?', cli='codex', model='gpt-fixture')
        self.h.cli('--workspace', self.root, 'decide', 'D', 'WP-A-02: totals live in orders')
        out = self.h.cli('--workspace', self.root, 'answer', 'WP-A-02', '--decision', 'D-1', '--text', 'Use orders').stdout
        self.assertIn('--revision-file reports/wp-a-02-answer-r1.md', out)
        self.assertNotIn('autonomy ack', out)
        action = next(x for x in a.next_actions(self.fresh())['actions'] if x.get('wp') == 'WP-A-02')
        self.assertEqual((action['kind'], action['answer']), ('continue_answered', 'reports/wp-a-02-answer-r1.md'))
        text = (self.root / 'reports/wp-a-02-answer-r1.md').read_text(encoding='utf-8')
        second = self.launch('READY https://github.com/example/repo/pull/2 ' + self.sha, cli='codex',
                             model='gpt-fixture', revision=text)
        self.assertNotEqual(first['request_id'], second['request_id'])
        call = json.loads(self.log.read_text(encoding='utf-8').splitlines()[-1])
        self.assertIn('Use orders', call['prompt'])
        self.assertIn('Continue with this answer', call['prompt'])
        self.assertEqual(self.fresh().wp_rows()['WP-A-02']['status'], 'IN_PROGRESS')

    def test_73_an_unanswered_question_does_not_relaunch(self):
        self.configure()
        self.launch('QUESTION: which table?', cli='codex', model='gpt-fixture')
        with self.assertRaisesRegex(a.AutonomyError, 'launch blocked'):
            a.launch_local(self.fresh(), 'WP-A-02', 'coord-0001', 1, 'codex', 'gpt-fixture', 'high', 'x', revision='text')

    def test_76_launched_worktree_gets_the_worktreeinclude_files(self):
        self.configure()
        (self.repo / '.gitignore').write_text('.env*\nsecrets/\nbuild/\n', encoding='utf-8')
        (self.repo / '.worktreeinclude').write_text('.env.local\nsecrets/**\n!secrets/skip.txt\nREADME-local.md\nlink.env\n',
                                                    encoding='utf-8')
        self.h.git(self.repo, 'add', '.gitignore', '.worktreeinclude')
        self.h.git(self.repo, 'commit', '-m', 'include list')
        (self.repo / '.env.local').write_text('A=1\n', encoding='utf-8')
        if os.name != 'nt':
            os.chmod(self.repo / '.env.local', 0o600)
        (self.repo / '.env').write_text('not listed\n', encoding='utf-8')
        (self.repo / 'secrets/deep').mkdir(parents=True)
        (self.repo / 'secrets/deep/key.txt').write_text('k\n', encoding='utf-8')
        (self.repo / 'secrets/skip.txt').write_text('s\n', encoding='utf-8')
        (self.repo / 'README-local.md').write_text('untracked, not ignored\n', encoding='utf-8')
        run = self.launch('READY x', cli='codex', model='gpt-fixture')
        tree = Path(run['worktree'])
        self.assertEqual((tree / '.env.local').read_text(encoding='utf-8'), 'A=1\n')
        self.assertEqual((tree / 'secrets/deep/key.txt').read_text(encoding='utf-8'), 'k\n')
        for absent in ('.env', 'secrets/skip.txt', 'README-local.md'):
            self.assertFalse((tree / absent).exists(), absent)
        if os.name != 'nt':
            self.assertEqual((tree / '.env.local').stat().st_mode & 0o777, 0o600)
        self.assertEqual(streams.git(tree, 'status', '--porcelain').stdout.strip(), '')
        (tree / '.env.local').write_text('own\n', encoding='utf-8')
        codex_adapter.prepare(self.fresh(), 'WP-A-02')
        self.assertEqual((tree / '.env.local').read_text(encoding='utf-8'), 'own\n')

    @unittest.skipIf(os.name == 'nt', 'symlinks need a privilege on Windows')
    def test_76_symlinks_are_never_followed(self):
        outside = self.h.root / 'outside'
        outside.mkdir()
        (outside / 'secret').write_text('x', encoding='utf-8')
        (self.repo / '.gitignore').write_text('link.env\ndir\n', encoding='utf-8')
        (self.repo / '.worktreeinclude').write_text('link.env\ndir\n', encoding='utf-8')
        (self.repo / 'link.env').symlink_to(outside / 'secret')
        (self.repo / 'dir').symlink_to(outside)
        target = self.h.root / 'copy'
        target.mkdir()
        self.assertEqual(codex_adapter.copy_included(self.repo, target), [])
        self.assertEqual(list(target.iterdir()), [])

    def test_78_prune_reads_the_state_of_recorded_runs(self):
        self.configure()
        run = self.launch('READY x', cli='codex', model='gpt-fixture')
        ws = self.fresh()
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'DONE')
        entry = {'wp': 'WP-A-02', 'repo': 'app', 'path': run['worktree'], 'branch': 'x', 'dirty': False}
        remove, keep = orch.prune_candidates(self.fresh(), [entry])
        self.assertEqual([x['wp'] for x in remove], ['WP-A-02'], keep)
        Path(run['exit_file']).unlink()
        with patch.object(a, 'process_observation', return_value={'state': 'live'}):
            _, keep = orch.prune_candidates(self.fresh(), [entry])
        self.assertIn('is live', keep[0]['reason'])
        with patch.object(a, 'process_observation', return_value={'state': 'unavailable', 'reason': 'fixture'}):
            _, keep = orch.prune_candidates(self.fresh(), [entry])
        self.assertIn('cannot be observed', keep[0]['reason'])
        # A finished review run no longer keeps its clone; a run without an observable end still does.
        clone = state_io.runtime_dir() / 'review-clones' / run['request_id']
        clone.mkdir(parents=True)
        os.utime(clone, (1, 1))
        _, data = a.registry(ws)
        data['reviews']['WP-A-02'] = {**run, 'role': 'review'}
        a.persist(self.fresh(), data)
        with patch.object(a, 'process_observation', return_value={'state': 'live'}):
            self.assertEqual(orch.stale_review_clones(self.fresh()), [])
        Path(run['exit_file']).write_text('{"returncode": 0}', encoding='utf-8')
        self.assertEqual(orch.stale_review_clones(self.fresh()), [clone])


class ClaudeRoutingTests(unittest.TestCase):
    """Issue #53: a package in REVISE elsewhere does not hide an idle session (Claude Code client)."""

    setUp = autonomy_selftest.ClaudeAutonomyTests.setUp
    run_json = autonomy_selftest.ClaudeAutonomyTests.run_json

    def test_53_unrelated_revision_keeps_the_idle_session_and_names_own_reasons(self):
        self.h.cli('--workspace', self.root, 'new-wp', 'b', 'other')
        self.h.cli('--workspace', self.root, 'set', 'WP-B-01', 'status', 'REVISE')
        plan = a.next_actions(orch.Workspace(self.root))
        self.assertIn(('WP-A-02', 'dispatch'), [(x.get('wp'), x['kind']) for x in plan['actions']])
        self.module['status'] = 'busy'
        code, result = self.run_json(a.cmd_dispatch, wp='WP-A-02', dry_run=False, coordinator='coord-0001', generation=1)
        self.assertEqual(result['result'], 'blocked')
        self.assertTrue(result['reasons'], result)
        self.assertNotIn('WP-B-01', json.dumps(result['reasons']))


class WorkspaceTests(unittest.TestCase):
    def setUp(self):
        self.h = runtime_selftest.RuntimeTests(); self.h.setUp(); self.addCleanup(self.h.tearDown)

    def fixture(self, client='claude'):
        self.repo, self.root = self.h.fixture(client)
        return orch.Workspace(self.root)

    def cli(self, *args, **kw):
        return self.h.cli('--workspace', self.root, *args, **kw)

    def edit(self, old, new):
        path = self.root / 'orch.yaml'
        text = path.read_text(encoding='utf-8')
        self.assertIn(old, text)
        path.write_text(text.replace(old, new, 1), encoding='utf-8')

    def row(self, wp, label, value):
        ws = orch.Workspace(self.root)
        path = orch.wp_file(ws, wp)
        text = path.read_text(encoding='utf-8')
        changed = re.sub(r'(?m)^\| ' + re.escape(label) + r' \|.*$', lambda m: f'| {label} | {value} |', text)
        self.assertNotEqual(text, changed)
        path.write_text(changed, encoding='utf-8')

    def test_48_package_ids_of_modules_ending_in_digits(self):
        self.assertEqual(re.search(streams.WP_ID, 'see WP-AREA-01-01 now').group(), 'WP-AREA-01-01')
        source = Path(orch.__file__).read_text(encoding='utf-8') + Path(private_owner.__file__).read_text(encoding='utf-8')
        self.assertNotIn(r'WP-[A-Z0-9]+-\d+', source)

    def test_64_concrete_criteria_may_quote_markup_and_statuses(self):
        for text in ('the form uses a plain `<select>` element', 'status becomes `pending/0`',
                     'the old placeholder text is removed', 'a TODO list item is shown', 'latency < 200 ms'):
            self.assertTrue(acceptance.concrete(text), text)
        for text in ('', '-', '—', 'TODO', 'TBD.', '`pending`', '<fill in>', '`<expected result>`', 'TODO: fill in',
                     'placeholder', '...'):
            self.assertFalse(acceptance.concrete(text), text)

    def test_65_acquire_keeps_other_queues_and_grants_out_of_order_explicitly(self):
        self.fixture()
        self.edit('    shared_paths: []', '    shared_paths: [models/**, urls/**, migrations/**]')
        for module, slug in (('a', 'one'), ('a', 'two'), ('b', 'three'), ('b', 'four')):
            self.cli('new-wp', module, slug)
        locks = ('models/**', 'urls/**', 'migrations/**')
        for name in locks:
            self.cli('lock', 'acquire', name, '--wp', 'WP-A-01')
            for wp in ('WP-A-02', 'WP-B-01'):
                self.cli('lock', 'acquire', name, '--wp', wp, ok=False)
        for name in locks:
            self.cli('lock', 'release', name, '--wp', 'WP-A-01')
        self.cli('lock', 'acquire', 'models/**', '--wp', 'WP-A-02')
        rows = {r['lock']: r for r in orch.locks(orch.Workspace(self.root))}
        self.assertEqual((rows['app:models/**']['holder'], rows['app:models/**']['waiting']), ('WP-A-02', 'WP-B-01'))
        for name in ('app:urls/**', 'app:migrations/**'):
            self.assertEqual(rows[name]['waiting'], 'WP-A-02, WP-B-01')
        # WP-B-02 is not in the queue: only an explicit, explained grant lets it pass.
        refused = self.cli('lock', 'acquire', 'urls/**', '--wp', 'WP-B-02', ok=False).stderr
        self.assertIn('--out-of-order', refused)
        self.cli('lock', 'cancel', 'urls/**', '--wp', 'WP-B-02')
        self.assertIn('--note', self.cli('lock', 'acquire', 'urls/**', '--wp', 'WP-B-02', '--out-of-order', ok=False).stderr)
        self.cli('lock', 'acquire', 'urls/**', '--wp', 'WP-B-02', '--out-of-order', '--note', 'one line')
        rows = {r['lock']: r for r in orch.locks(orch.Workspace(self.root))}
        self.assertEqual((rows['app:urls/**']['holder'], rows['app:urls/**']['waiting']), ('WP-B-02', 'WP-A-02, WP-B-01'))
        # A held lock is never taken over, with the flag either.
        self.cli('lock', 'acquire', 'urls/**', '--wp', 'WP-A-02', '--out-of-order', '--note', 'x', ok=False)

    def test_66_escalation_restart_keeps_the_dispatch_flags(self):
        ws = self.fixture()
        self.cli('new-wp', 'a', 'one')
        ws = orch.Workspace(self.root)
        _, module, meta = orch.wp_context(ws, 'WP-A-01')
        dispatched = orch.claude_start_command(ws, module, 'WP-A-01')
        _, how = orch.escalation_restart(ws, module, 'WP-A-01')
        settings = re.search(r"--settings ('[^']*'|\S+)", dispatched).group(0)
        for part in ('--resume ' + module.session, '--name ' + module.session, '--permission-mode default', settings,
                     '--model opus'):
            self.assertIn(part, how)
        self.assertNotIn('-w ', how)
        tree = self.h.root / 'tree with space'
        self.h.git(self.repo, 'worktree', 'add', '-b', meta['branch'], tree, 'main')
        _, how = orch.escalation_restart(orch.Workspace(self.root), module, 'WP-A-01')
        self.assertIn(f"cd '{tree.as_posix()}'" if os.name != 'nt' else 'tree with space', how)

    def test_67_a_module_id_that_is_an_ordinary_word_does_not_block_reports(self):
        names = [('an', '<module-7>'), ('shop-api', '<module-1>')]
        body = 'Reported by an agent with x.\nmodule shop-api failed\n'
        cleaned = plugin_report.anonymize('an explicit acquire of WP-AN-01 in apps/an/x.ts for `an` and shop-api', names, [], [])
        self.assertEqual(cleaned, 'an explicit acquire of WP-<module-7>-01 in apps/<module-7>/x.ts for `<module-7>` and <module-1>')
        self.assertEqual(plugin_report.leaks('Reported by an agent', names, [], []), [])
        self.assertTrue(plugin_report.leaks('see apps/an/x.ts', names, [], []))
        self.assertTrue(plugin_report.leaks(body, names, [], []))

    def test_67_template_text_of_the_issue_is_not_a_leak(self):
        template = (orch.TEMPLATES / 'issue-body.md').read_text(encoding='utf-8')
        names = [('agent', '<module-1>')]
        self.assertEqual(plugin_report.leaks(plugin_report.without_template(template, template), names, [], []), [])
        filled = template.replace('{{COMMAND}}', 'run agent')
        self.assertTrue(plugin_report.leaks(plugin_report.without_template(filled, template), names, [], []))
        inline = template.replace('{{OS}}', 'agent-host')
        self.assertTrue(plugin_report.leaks(plugin_report.without_template(inline, template), [('agent-host', '<h>')], [], []))

    @unittest.skipIf(os.name == 'nt', 'the fixture command needs a POSIX shell')
    def test_74_deploy_and_rollback_commands_get_the_revision(self):
        ok, detail = delivery.run_command('printf %s "$ORCH_ENV:$ORCH_WP:$ORCH_SHA"', self.h.root, 10, 'bash',
                                          env=delivery.command_env('test', 'WP-A-01', 'a' * 40))
        self.assertTrue(ok, detail)
        self.assertIn('test:WP-A-01:' + 'a' * 40, detail)
        source = Path(orch.__file__).read_text(encoding='utf-8')
        calls = re.findall(r'delivery\.run_command\((?:[^()]|\([^()]*(?:\([^()]*\)[^()]*)*\))*\)', source)
        self.assertEqual(len(calls), source.count('delivery.run_command('))
        for call in calls:
            self.assertIn('env=delivery.command_env(', call)

    def test_75_every_template_label_is_read(self):
        for lang, folder in (('en', 'en'), ('ru', 'ru')):
            header = streams.wp_header((orch.TEMPLATES / folder / 'work-package.md').read_text(encoding='utf-8'))
            for key, labels in streams.WP_LABELS.items():
                self.assertTrue(any(label in header for label in labels), f'{lang}: {key} {labels}')
            for label in ('Shared paths touched', 'Общие пути') if lang == 'ru' else ('Shared paths touched',):
                self.assertIn(label, streams.WP_LABELS['shared'])
        self.assertIn('Общие пути, которые трогает пакет', streams.WP_LABELS['shared'])  # packages renamed by hand
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'WP-A-01-x.md'
            path.write_text('# x\n\n| Поле | Значение |\n|---|---|\n| Общие пути | `db/**` |\n', encoding='utf-8')
            self.assertEqual(streams.wp_meta(path, None)['shared'], ['db/**'])

    def test_77_completion_condition_with_a_note_before_the_colon(self):
        self.fixture()
        path = self.root / 'PLAN.md'
        for heading, line, expected in (
                ('Цель и условие завершения', 'Условие завершения (проверяемые факты): пакеты DONE', 'пакеты DONE'),
                ('Цель и условие завершения', '**Условие завершения (факты):** пакеты DONE', 'пакеты DONE'),
                ('Goal and completion condition', 'Completion condition: packages DONE', 'packages DONE'),
                ('Цель и условие завершения', 'Условие завершения (проверяемые факты):\n\n- пакеты DONE\n- замер < 1 с', '- пакеты DONE'),
                ('Цель и условие завершения', 'Условие завершения: <проверяемые факты>', None)):
            path.write_text(f'# План\n\n## {heading}\n\nЦель.\n\n{line}\n\n## Объём\n\nx\n', encoding='utf-8')
            condition = orch.completion_condition(orch.Workspace(self.root))[1]
            self.assertEqual(condition and condition.splitlines()[0], expected, line)

    def test_77_report_is_recorded_after_the_program_is_closed(self):
        self.fixture()
        self.cli('report', '--check', '--command', 'orch.py close', '--title', 'close check fails')
        self.edit('state: active', 'state: closed')
        ws = orch.Workspace(self.root)
        self.assertTrue(ws.closed)
        with patch.object(orch, 'shutil_which', return_value='gh'), \
                patch.object(plugin_report, 'find_duplicates', return_value=[]), \
                patch.object(plugin_report, 'create_issue', return_value=('https://github.com/x/y/issues/9', False)), \
                contextlib.redirect_stdout(io.StringIO()):
            code = orch.cmd_report(argparse.Namespace(workspace=str(self.root), status=False, security=False, apply=True,
                                                      id=None, confirmed=True))
        self.assertEqual(code, 0)
        record = next(p for p in (self.root / 'bugs').glob('PLUGIN-BUG-*.md') if '.issue' not in p.name)
        self.assertIn('issues/9', record.read_text(encoding='utf-8'))
        self.assertIn('PLUGIN-BUG-1 sent', (self.root / 'status.md').read_text(encoding='utf-8'))

    @unittest.skipIf(os.name == 'nt', 'tmux is not used on Windows')
    def test_44_dispatch_opens_the_module_session_in_the_approved_tmux_session(self):
        self.fixture()
        self.cli('new-wp', 'a', 'one')
        self.cli('decide', 'D', 'start module sessions in tmux session work')
        self.edit('\nspec_graph: none', '\ncontinuation: auto\nclaude_tmux:\n  session: work\n  decision: D-1\nspec_graph: none')
        self.cli('settings', 'all')
        ws = orch.Workspace(self.root)
        self.assertEqual(orch.lint(ws), [])
        calls = []

        def tmux(*argv):
            calls.append(argv)
            out = '$1 77 1000 work\n' if argv[0] == 'list-sessions' else '@5\n' if argv[0] == 'new-window' else '@5 1234\n'
            return subprocess.CompletedProcess(argv, 0, out, '')
        with patch.object(claude_adapter, 'tmux', side_effect=tmux):
            target = claude_adapter.tmux_target(ws, orch.decision_ids(ws))
            self.assertEqual(target['session'], '$1')
            _, module, _ = orch.wp_context(ws, 'WP-A-01')
            command = orch.claude_start_command(ws, module, 'WP-A-01')
            window = claude_adapter.tmux_start(target, 'WP-A-01', command)
            self.assertEqual(window, '@5')
            self.assertEqual(claude_adapter.tmux_window({**target, 'window': window})['state'], 'open')
            with self.assertRaisesRegex(claude_adapter.ClaudeError, 'recorded owner decision'):
                claude_adapter.tmux_target(ws, set())
        opened = next(c for c in calls if c[0] == 'new-window')
        self.assertEqual(opened[-1], command)
        self.assertIn('--settings', opened[-1])


if __name__ == '__main__':
    unittest.main(verbosity=2)
