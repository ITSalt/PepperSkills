#!/usr/bin/env python3
"""Offline regressions for reservation truth, reuse, fencing and quiet observation."""
import argparse
import concurrent.futures
import contextlib
import io
import json
import os
os.environ['ORCH_SESSION_CLIENT'] = 'none'  # Hermetic: the client of the shell running the tests is not the program's.
import queue
from pathlib import Path
import sys
import time
import subprocess
import unittest
from unittest.mock import patch

import autonomy as a
import codex_transport
import orch
import runtime_commands as runtime
import runtime_selftest
import session_policy
import state_io
import streams


class AutonomyTests(unittest.TestCase):
    def setUp(self):
        self.h = runtime_selftest.RuntimeTests(); self.h.setUp(); self.addCleanup(self.h.tearDown)
        home = patch.dict(os.environ, {'CODEX_HOME': str(self.h.root / 'codex-home')})
        home.start(); self.addCleanup(home.stop)
        self.repo, self.root = self.h.fixture('codex')
        self.h.cli('--workspace', self.root, 'new-wp', 'a', 'first')
        self.h.cli('--workspace', self.root, 'new-wp', 'a', 'second')
        self.ws = orch.Workspace(self.root)
        _, module, meta = orch.wp_context(self.ws, 'WP-A-01')
        self.wt = self.h.root / 'writer'
        self.h.git(self.repo, 'worktree', 'add', '-b', meta['branch'], self.wt, 'main')
        a.codex_adapter.prepare(self.ws, 'WP-A-01')
        self.sha = self.h.git(self.wt, 'rev-parse', 'HEAD')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-01', 'status', 'DONE')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-01', 'pr', 'https://github.com/example/repo/pull/1')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'READY')
        self.ws = orch.Workspace(self.root)
        self.ws.journal('WP-A-01: accepted at ' + self.sha, wp='WP-A-01', evidence='report fixture')
        self.thread = {'id': 'module-a', 'createdAt': 1, 'cwd': str(self.wt), 'model': 'fixture',
                       'reasoningEffort': 'high', 'status': {'type': 'idle'}, 'turns': []}
        self.patches = [patch.object(a, 'observe_thread', side_effect=self.live),
                        patch.object(a, 'pr_observation', return_value={'state': 'MERGED', 'headRefOid': self.sha,
                                                                      'mergeCommit': {'oid': self.sha}}),
                        patch.object(runtime, 'check_capabilities', return_value={'available': True, 'queue': True}),
                        patch.object(a, 'start_watcher', return_value={'result': 'fixture_watcher'})]
        for p in self.patches:
            p.start(); self.addCleanup(p.stop)
        env = patch.dict(os.environ, {'CODEX_THREAD_ID': 'module-a'})
        env.start(); self.addCleanup(env.stop)
        a.attach(self.ws, argparse.Namespace(wp='WP-A-01', thread='module-a', worktree=str(self.wt),
                                             pid=os.getpid(), evidence='fixture process binding'))
        _, data = a.registry(self.ws)
        data['autonomy']['enabled'] = True
        data['coordinator'] = {'thread_id': 'coord', 'generation': 1, 'process': a.process_identity(os.getpid()), 'released': False}
        data['generation'] = 1
        a.persist(self.ws, data)

    def live(self, ws, tid, history=False):
        if tid in getattr(self, 'extra_threads', {}):
            return self.extra_threads[tid]
        return json.loads(json.dumps(self.thread if tid == 'module-a' else {
            'id': 'coord', 'createdAt': 1, 'cwd': str(self.root), 'status': {'type': 'idle'}, 'turns': []}))

    def reserve(self):
        return a.reserve(orch.Workspace(self.root), 'WP-A-02', 'coord', 1)

    def assigned(self, state='queued'):
        assigned = self.reserve(); self.assertEqual(assigned['result'], 'assigned')
        aid = assigned['assignment_id']; _, data = a.registry(self.ws)
        data['assignments'][aid]['state'] = state; a.persist(self.ws, data)
        return aid

    def test_legacy_migration_preserves_outbox_and_dry_run_is_read_only(self):
        path, data = a.registry(self.ws)
        legacy = {'version': 1, 'sessions': data['sessions'], 'outbox': {'unknown': {'sending': True, 'message': 'TASK'}}}
        path.write_text(json.dumps(legacy))
        before = {str(p): p.read_bytes() for p in self.root.rglob('*') if p.is_file()}
        result = a.next_actions(orch.Workspace(self.root))
        after = {str(p): p.read_bytes() for p in self.root.rglob('*') if p.is_file()}
        self.assertEqual(before, after); self.assertFalse(result['enabled'])
        _, migrated = a.registry(self.ws)
        self.assertEqual(migrated['outbox'], legacy['outbox'])
        self.assertIsNone(migrated['instances']['codex:module-a']['confirmation'])

    def test_reuse_waiting_dirty_accepted_config_and_pid(self):
        self.assertEqual(a.next_actions(self.ws)['actions'][0]['kind'], 'dispatch')
        for status in ({'type': 'active', 'activeFlags': ['waitingOnApproval']}, {'type': 'notLoaded'}, {'type': 'systemError'}):
            self.thread['status'] = status
            self.assertNotIn('dispatch', [x['kind'] for x in a.next_actions(self.ws)['actions']])
        self.thread['status'] = {'type': 'idle'}
        (self.wt / 'dirty').write_text('unsaved')
        self.assertEqual(a.next_actions(self.ws)['actions'][0]['kind'], 'owner')
        (self.wt / 'dirty').unlink()
        self.h.cli('--workspace', self.root, 'set', 'WP-A-01', 'status', 'ACCEPTED')
        result = a.next_actions(orch.Workspace(self.root))
        self.assertNotIn('dispatch', [x['kind'] for x in result['actions']])
        self.h.cli('--workspace', self.root, 'set', 'WP-A-01', 'status', 'DONE')
        self.thread['model'] = 'changed'
        self.assertEqual(a.next_actions(orch.Workspace(self.root))['actions'][0]['kind'], 'owner')
        self.thread['model'] = 'fixture'
        _, data = a.registry(self.ws); data['instances']['codex:module-a']['confirmation']['process']['started'] = 'reused PID'
        a.persist(self.ws, data)
        self.assertEqual(a.next_actions(orch.Workspace(self.root))['actions'][0]['kind'], 'owner')

    def test_squash_merge_requires_exact_saved_head_not_ahead_base(self):
        (self.wt / 'a/readme.md').write_text('changed\n')
        self.h.git(self.wt, 'add', '.'); self.h.git(self.wt, 'commit', '-m', 'saved')
        sha = self.h.git(self.wt, 'rev-parse', 'HEAD')
        self.assertNotEqual(sha, self.sha)
        # A local extra commit cannot be discarded just because the PR is merged.
        self.assertEqual(a.next_actions(self.ws)['actions'][0]['kind'], 'owner')
        self.ws.journal('WP-A-01: accepted at ' + sha, wp='WP-A-01', evidence='report exact')
        with patch.object(a, 'pr_observation', return_value={'state': 'MERGED', 'headRefOid': sha, 'mergeCommit': {'oid': 'f' * 40}}):
            self.assertEqual(a.next_actions(self.ws)['actions'][0]['kind'], 'dispatch')

    def test_compare_and_swap_and_generation_fence(self):
        plan = a.next_actions(self.ws)
        _, data = a.registry(self.ws); data['revision'] += 1; a.persist(self.ws, data)
        with self.assertRaisesRegex(a.AutonomyError, 'state changed'):
            a.reserve(self.ws, 'WP-A-02', 'coord', 1, plan)
        with self.assertRaisesRegex(a.AutonomyError, 'generation mismatch'):
            a.reserve(self.ws, 'WP-A-02', 'coord', 0)
        _, data = a.registry(self.ws); data['coordinator']['lease_until'] = 0; a.persist(self.ws, data)
        args = argparse.Namespace(workspace=str(self.root), action='claim', coordinator='coord', pid=os.getpid(), evidence='new', previous_stopped=None)
        with self.assertRaisesRegex(a.AutonomyError, 'lease expiry'):
            a.cmd_autonomy(args)

    def test_concurrent_dispatch_has_one_reservation_and_slot(self):
        def attempt():
            try:return self.reserve()['result']
            except a.AutonomyError:return 'changed'
        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(lambda _: attempt(), range(2)))
        self.assertEqual(results.count('assigned'), 1)
        _, data = a.registry(self.ws); self.assertEqual(len(data['assignments']), 1)
        self.assertEqual(a.active_slots(orch.Workspace(self.root), data, a.observations(self.ws, data)), 1)

    def test_unknown_send_retains_reservation_no_handover_or_repeat(self):
        aid = self.reserve()['assignment_id']
        with patch.object(codex_transport, 'send', return_value={'delivered': False, 'outcome_unknown': True}) as send:
            result = a.send_assignment(self.ws, aid, 'coord', 1)
            self.assertEqual(result['result'], 'outcome_unknown')
            with self.assertRaisesRegex(a.AutonomyError, 'outcome unknown'):
                a.send_assignment(self.ws, aid, 'coord', 1)
            self.assertEqual(send.call_count, 1)
        self.assertEqual(orch.Workspace(self.root).wp_rows()['WP-A-02']['status'], 'DISPATCHING')
        self.assertEqual(a.reconcile(self.ws, aid, 'coord', 1)['result'], 'outcome_unknown')

    def test_start_ack_before_sender_record_and_repeated_task(self):
        aid = self.assigned('sending')
        _, data = a.registry(self.ws); assignment = data['assignments'][aid]
        self.h.git(self.wt, 'switch', '-c', assignment['branch'])
        receipt = a.transition_path(self.ws, aid); state_io.atomic(receipt, b'{"complete": true}')
        self.thread['turns'] = [{'items': [{'type': 'agentMessage', 'text': 'STARTED assignment_id=' + aid}]}]
        result = a.reconcile(self.ws, aid, 'coord', 1)
        self.assertEqual(result['result'], 'started')
        args = argparse.Namespace(workspace=str(self.root), action='sent', assignment=aid,
                                   coordinator='coord', generation=1, outcome='queued', evidence='late sender')
        with contextlib.redirect_stdout(io.StringIO()):a.cmd_session(args)
        self.assertEqual(a.registry(self.ws)[1]['assignments'][aid]['state'], 'started')
        self.assertEqual(orch.Workspace(self.root).wp_rows()['WP-A-02']['status'], 'IN_PROGRESS')
        self.assertEqual(a.reconcile(self.ws, aid, 'coord', 1)['result'], 'started')

    def test_echoed_user_task_is_not_a_start_ack(self):
        aid = self.assigned()
        self.thread['turns'] = [{'items': [{'type': 'userMessage', 'text': 'STARTED assignment_id=' + aid}]}]
        self.assertEqual(a.reconcile(self.ws, aid, 'coord', 1)['result'], 'outcome_unknown')

    def test_transition_is_idempotent_and_never_writes_program_documents(self):
        aid = self.assigned()
        before = runtime.state_version(self.ws)
        old = Path.cwd(); os.chdir(self.wt)
        try:
            atomic = state_io.atomic
            def protected(path, *args, **kwargs):
                if '.codex' in Path(path).parts:
                    raise PermissionError('native protected client directory')
                return atomic(path, *args, **kwargs)
            with patch.object(state_io, 'atomic', side_effect=protected):
                result = a.transition(self.ws, aid, 'module-a')
            again = a.transition(self.ws, aid, 'module-a')
        finally:os.chdir(old)
        self.assertEqual(result, again)
        self.assertEqual(before, runtime.state_version(self.ws))
        self.assertEqual(orch.Workspace(self.root).wp_rows()['WP-A-02']['status'], 'DISPATCHING')
        self.assertEqual(self.h.git(self.wt, 'branch', '--show-current'), orch.wp_context(self.ws, 'WP-A-02')[2]['branch'])

    def test_transition_setup_failure_is_not_blindly_replayed(self):
        aid = self.assigned(); old = Path.cwd(); os.chdir(self.wt)
        try:
            with patch.object(a.codex_adapter, 'prepare_reuse', side_effect=RuntimeError('setup crashed')):
                with self.assertRaises(RuntimeError):a.transition(self.ws, aid, 'module-a')
            with self.assertRaisesRegex(a.AutonomyError, 'setup outcome unknown'):
                a.transition(self.ws, aid, 'module-a')
        finally:os.chdir(old)

    def test_watcher_deduplicates_busy_coalesces_and_deadline(self):
        state, message = a.watch_tick(self.ws, {}, clock=100)
        self.assertIn('signal_id=', message)
        unchanged, message = a.watch_tick(self.ws, state, clock=900)
        self.assertIsNone(message); self.assertEqual(unchanged['pending'], state['pending'])
        state['pending'] = None
        _, message = a.watch_tick(self.ws, state, clock=101)
        self.assertIsNone(message)
        self.ws.journal('coordinator note', evidence='own commit')  # Own writes are not a new fact.
        _, message = a.watch_tick(orch.Workspace(self.root), state, clock=650)
        self.assertIsNone(message)
        _, message = a.watch_tick(self.ws, state, clock=701)
        self.assertIsNotNone(message)  # Proactive: an unhandled action is raised again after the interval.
        real = self.live
        with patch.object(a, 'observe_thread', side_effect=lambda ws, tid, history=False:
                          {**real(ws, tid, history), 'status': {'type': 'active', 'activeFlags': []}} if tid == 'coord' else real(ws, tid, history)):
            waiting, message = a.watch_tick(self.ws, {}, clock=100)
            self.assertIsNone(message); self.assertIn('coalesced', waiting)

    def noisy_worker(self, interval=600):
        self.h.cli('--workspace', self.root, 'set', 'WP-A-01', 'status', 'IN_PROGRESS')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'VERIFIED_TEST')
        self.thread['status'] = {'type': 'active', 'activeFlags': []}
        _, data = a.registry(self.ws)
        data['autonomy']['interval_seconds'] = interval
        a.persist(self.ws, data)
        self.ws = orch.Workspace(self.root)

    def consume_tick(self, state):
        a.write_watch(self.ws, state)
        a.consume(self.ws, state['pending']['id'], 'coord', 1)
        return a.read_watch(self.ws)

    def test_worker_noise_honors_deadline_across_restart(self):
        self.noisy_worker()
        state, message = a.watch_tick(self.ws, {}, clock=100)
        self.assertIsNotNone(message)
        state = self.consume_tick(state)
        before = a.next_actions(self.ws)['fingerprint']
        for now in range(120, 700, 20):
            self.thread['turns'] = [{'id': str(now), 'status': 'inProgress'}]
            (self.wt / ('progress-' + str(now))).write_text('worker progress')
            state, message = a.watch_tick(self.ws, state, clock=now)
            self.assertIsNone(message, now)
            self.assertEqual(state['next_due'], 700)
            if now == 400:
                a.write_watch(self.ws, state)
                state = a.read_watch(orch.Workspace(self.root))
        self.assertNotEqual(before, a.next_actions(self.ws)['fingerprint'])
        state, message = a.watch_tick(self.ws, state, clock=700)
        self.assertIsNotNone(message)
        self.assertIsNone(a.watch_tick(self.ws, state, clock=701)[1])

    def test_noisy_reminder_and_self_check_share_one_signal(self):
        self.noisy_worker(interval=1800)
        state, _ = a.watch_tick(self.ws, {}, clock=100)
        state = self.consume_tick(state)
        for now in range(120, 1900, 20):
            self.thread['turns'] = [{'id': str(now)}]
            state, message = a.watch_tick(self.ws, state, clock=now)
            self.assertIsNone(message, now)
        state, message = a.watch_tick(self.ws, state, clock=1900)
        self.assertIn('30-minute self-check', message)
        self.assertIn('self_check', state['pending'])
        self.assertIsNone(a.watch_tick(self.ws, state, clock=1901)[1])

    def test_new_work_waits_for_delivery_gates_then_signals_promptly(self):
        for change in ('review', 'reconcile', 'owner', 'error'):
            with self.subTest(change=change):
                self.noisy_worker()
                self.thread['status'] = {'type': 'active', 'activeFlags': []}
                state, _ = a.watch_tick(self.ws, {}, clock=100)
                original_key = state.get('notification_key')
                if change == 'review':
                    self.h.cli('--workspace', self.root, 'set', 'WP-A-01', 'status', 'REVIEW')
                    self.ws = orch.Workspace(self.root)
                elif change == 'reconcile':
                    _, data = a.registry(self.ws)
                    data['instances']['codex:module-a']['assignment_id'] = 'fixture-assignment'
                    data['assignments']['fixture-assignment'] = {
                        'id': 'fixture-assignment', 'wp': 'WP-A-01', 'state': 'outcome_unknown',
                        'session': 'codex:module-a'}
                    a.persist(self.ws, data)
                elif change == 'owner':
                    self.thread['status']['activeFlags'] = ['waitingOnApproval']
                else:
                    self.thread['status'] = {'type': 'active'}
                real = self.live
                def live(ws, tid, history=False):
                    if tid == 'module-a' and change == 'error':
                        raise codex_transport.TransportError('offline')
                    return real(ws, tid, history)
                with patch.object(a, 'observe_thread', side_effect=live):
                    state, message = a.watch_tick(self.ws, state, clock=120)
                    self.assertIsNone(message)
                    self.assertEqual(state.get('notification_key'), original_key)
                    state = self.consume_tick(state)
                    with patch.object(a, 'observe_thread', side_effect=lambda ws, tid, history=False:
                                      {'status': {'type': 'active'}} if tid == 'coord' else live(ws, tid, history)):
                        state, message = a.watch_tick(self.ws, state, clock=140)
                    self.assertIsNone(message)
                    self.assertEqual(state.get('notification_key'), original_key)
                    state, message = a.watch_tick(self.ws, state, clock=160)
                    self.assertIsNotNone(message)
                    self.assertEqual(state['next_due'], 760)
                _, data = a.registry(self.ws)
                data['assignments'].clear()
                data['instances']['codex:module-a'].pop('assignment_id', None)
                a.persist(self.ws, data)

    def test_pr_check_metadata_coalesces_but_delivery_facts_signal(self):
        self.noisy_worker()
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'VERIFYING')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'pr', 'https://github.com/example/repo/pull/2')
        self.ws = orch.Workspace(self.root)
        pr = {'state': 'OPEN', 'headRefOid': self.sha, 'statusCheckRollup': [
            {'name': 'tests', 'status': 'IN_PROGRESS', 'startedAt': 'first', 'detailsUrl': 'first'},
            {'context': 'lint', 'state': 'SUCCESS'}]}
        with patch.object(a, 'pr_observation', return_value=pr):
            state, _ = a.watch_tick(self.ws, {}, clock=100)
            state = self.consume_tick(state)
            pr['statusCheckRollup'][0].update(startedAt='later', detailsUrl='later')
            pr['statusCheckRollup'].reverse()
            self.assertIsNone(a.watch_tick(self.ws, state, clock=120)[1])
            pr['statusCheckRollup'][1].update(status='COMPLETED', conclusion='SUCCESS')
            state, message = a.watch_tick(self.ws, state, clock=140)
            self.assertIsNotNone(message)
            state = self.consume_tick(state)
            pr['headRefOid'] = 'f' * 40
            self.assertIsNotNone(a.watch_tick(self.ws, state, clock=160)[1])
        plan = a.next_actions(self.ws)
        reordered = {**plan, 'actions': list(reversed(plan['actions'])),
                     'waiting': list(reversed(plan['waiting']))}
        self.assertEqual(a.notification_key(plan), a.notification_key(reordered))

    def test_legacy_watcher_key_migration_preserves_deadline_and_pending(self):
        self.noisy_worker()
        state, _ = a.watch_tick(self.ws, {}, clock=100)
        pending = state['pending'].copy()
        state.pop('notification_key', None)
        state, message = a.watch_tick(self.ws, state, clock=120)
        self.assertIsNone(message)
        self.assertEqual(state['pending'], pending)
        state = self.consume_tick(state)
        state, message = a.watch_tick(self.ws, state, clock=140)
        self.assertIsNone(message)
        self.assertEqual(state['next_due'], 700)
        self.assertIn('notification_key', state)
        state.pop('notification_key')
        self.thread['turns'] = [{'id': 'changed-after-upgrade'}]
        state, message = a.watch_tick(self.ws, state, clock=160)
        self.assertIsNotNone(message)
        state = self.consume_tick(state)
        self.thread['turns'] = [{'id': 'more-progress'}]
        self.assertIsNone(a.watch_tick(self.ws, state, clock=180)[1])

    def test_pause_after_queued_signal_consumes_without_actions(self):
        state, _ = a.watch_tick(self.ws, {}, clock=100); a.write_watch(self.ws, state)
        _, data = a.registry(self.ws); data['autonomy']['enabled'] = False; a.persist(self.ws, data)
        args = argparse.Namespace(workspace=str(self.root), action='consume', coordinator='coord', generation=1,
                                   signal=state['pending']['id'], evidence=None)
        output = io.StringIO()
        with contextlib.redirect_stdout(output):a.cmd_autonomy(args)
        self.assertEqual(json.loads(output.getvalue()), {'enabled': False, 'actions': []})
        with self.assertRaisesRegex(a.AutonomyError, 'paused'):
            a.send_assignment(self.ws, 'anything', 'coord', 1)

    def test_empty_tick_no_model_or_writes_and_observation_error_is_distinct(self):
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'DRAFT')
        ws = orch.Workspace(self.root); before = runtime.state_version(ws)
        with patch.object(codex_transport, 'send') as send:
            state, message = a.watch_tick(ws, {}, clock=100)
            self.assertEqual(state, {'self_check_due': 1900}); self.assertIsNone(message); send.assert_not_called()
        self.assertEqual(before, runtime.state_version(ws))
        with patch.object(a, 'observe_thread', side_effect=codex_transport.TransportError('offline')):
            plan = a.next_actions(ws)
            self.assertIn('observation_error', [x.get('kind') for x in plan['waiting']])

    def test_periodic_self_check_waits_while_busy_and_records_once(self):
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'DRAFT')
        ws = orch.Workspace(self.root)
        state, message = a.watch_tick(ws, {}, clock=100)
        self.assertIsNone(message)
        self.assertIsNone(a.watch_tick(ws, state, clock=1899)[1])
        with patch.object(a, 'observe_thread', return_value={'status': {'type': 'active'}}):
            busy, message = a.watch_tick(ws, state, clock=1900)
        self.assertIsNone(message)
        self.assertEqual(busy['self_check_due'], 1900)
        # Simulate a restart after the timer elapsed.
        a.write_watch(ws, busy)
        state, message = a.watch_tick(ws, a.read_watch(ws), clock=1950)
        self.assertIn('30-minute self-check', message)
        self.assertIsNone(a.watch_tick(ws, state, clock=1951)[1])
        a.write_watch(ws, state)
        report_id = state['pending']['self_check']
        self.assertEqual(a.consume(ws, state['pending']['id'], 'coord', 1)['self_check'], report_id)
        report = self.h.root / 'status.txt'
        report.write_text('All packages waiting for approval. No stalled or eligible work.')
        args = argparse.Namespace(report_file=str(report), coordinator='coord', generation=1, signal=report_id)
        self.assertEqual(a.record_self_check(ws, args)['result'], 'recorded')
        with self.assertRaisesRegex(a.AutonomyError, 'no outstanding'):
            a.record_self_check(ws, args)
        self.assertEqual(ws.status.read_text().count(report_id), 1)
        self.h.cli('--workspace', self.root, 'autonomy', 'pause')
        self.assertNotIn('self_check_due', a.read_watch(ws))
        updated, message = a.watch_tick(orch.Workspace(self.root), a.read_watch(ws), clock=3800)
        self.assertTrue(updated['stopped'])
        self.assertIsNone(message)

    def test_cross_cli_review_then_revision_swaps_worker_roles(self):
        config = self.root / 'orch.yaml'
        config.write_text(config.read_text().replace('continuation: manual', 'continuation: auto')
                          .replace('agent_cli: ["codex"]', 'agent_cli: ["codex", "claude"]')
                          .replace('  review_cli: codex', '  review_cli: claude\n  claude_permission_mode: dontAsk'))
        ws = orch.Workspace(self.root)
        native_calls = []
        native_turns = {}
        receipts = {}

        class AppServer:
            def call(_, method, params):
                native_calls.append((method, params))
                if method == 'thread/start':
                    expected = {'read-only': 'readOnly', 'workspace-write': 'workspaceWrite'}
                    return {'thread': {'id': 'native-' + str(len(native_calls))},
                            'model': params['model'], 'approvalPolicy': params['approvalPolicy'],
                            'sandbox': {'type': expected[params['sandbox']]},
                            'reasoningEffort': params['config']['model_reasoning_effort']}
                turn = {'id': 'turn-' + str(len(native_calls)), 'status': 'completed',
                        'items': [{'type': 'agentMessage', 'text': 'Native fixture result'}]}
                native_turns[params['threadId']] = [turn]
                return {'turn': turn}

        @contextlib.contextmanager
        def server(**_):
            yield AppServer()

        def observe(workspace, tid, history=False):
            if tid in native_turns:
                return {'turns': native_turns[tid], 'status': {'type': 'idle'}}
            return self.live(workspace, tid, history)

        def spawn(workspace, module, run, prompt):
            self.assertIn(run['request_id'], prompt)
            receipts[run['request_id']] = {'status': 'completed', 'text': 'Claude fixture result'}
            return type('Exited', (), {'poll': lambda self: 0})()

        def review(cli, model):
            self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'REVIEW')
            args = argparse.Namespace(wp='WP-A-02', head=self.sha, since=None, coordinator='coord', generation=1,
                                      cli=cli, model=model, effort='high', reason='independent fixture review')
            result = a.launch_review(orch.Workspace(self.root), args)
            run = a.registry(ws)[1]['reviews']['WP-A-02']
            self.assertEqual(self.h.git(Path(run['worktree']), 'rev-parse', 'HEAD'), self.sha)
            self.assertEqual(a.local_result(ws, run)['status'], 'completed')
            self.assertEqual(result['client'], cli)

        with patch.object(a, 'observe_thread', side_effect=observe), \
             patch.object(codex_transport, 'server', side_effect=server), \
             patch.object(a.claude_worker, 'preflight'), patch.object(a.claude_worker, 'start', side_effect=spawn), \
             patch.object(a.claude_worker, 'receipt', side_effect=lambda workspace, key: receipts.get(key)):
            a.launch_local(ws, 'WP-A-02', 'coord', 1, 'codex', 'gpt-fixture', 'high', 'initial implementation')
            review('claude', 'sonnet')
            orch.cmd_set(argparse.Namespace(workspace=str(self.root), wp='WP-A-02', column='status', text='REVISE',
                                            quiet=True, evidence=None, internal=True))  # As review-finish does.
            a.launch_local(orch.Workspace(self.root), 'WP-A-02', 'coord', 1,
                           'claude', 'opus', 'high', 'different provider for revision', 'Fix the failing fixture.')
            a.reconcile_launch(ws, 'WP-A-02', 'coord', 1, 'verified durable Claude receipt')
            review('codex', 'gpt-fixture')
            with self.assertRaisesRegex(a.AutonomyError, 'already reserved'):
                review('codex', 'gpt-fixture')
        self.assertEqual([params['sandbox'] for method, params in native_calls if method == 'thread/start'],
                         ['workspace-write', 'read-only'])
        self.assertIn('different provider for revision', ws.status.read_text())

    def test_claude_receipt_checks_native_permission_mode(self):
        directory = self.h.root / 'worker'
        directory.mkdir()
        (directory / 'prompt.txt').write_text('fixture')
        session = 'fixture-session'
        command = ['claude', '--session-id', session, '--dangerously-skip-permissions']
        result = {'session_id': session, 'type': 'result', 'subtype': 'success', 'result': 'fixture evidence'}
        for mode, status in [('default', 'failed'), ('bypassPermissions', 'completed')]:
            initial = {'session_id': session, 'type': 'system', 'subtype': 'init',
                       'permissionMode': mode, 'model': 'fixture'}
            output = '\n'.join(json.dumps(event) for event in [initial, result]).encode()
            process = subprocess.CompletedProcess(command, 0, output, b'')
            with patch.object(a.claude_worker.subprocess, 'run', return_value=process):
                a.claude_worker.execute(directory, command)
            receipt = json.loads((directory / 'result.json').read_text())
            self.assertEqual((receipt['status'], receipt['permission_mode']), (status, mode))

    def test_transport_nonzero_and_timeout_are_unknown_without_fallback(self):
        with patch.object(codex_transport, 'capabilities', return_value={'queue': True}), \
             patch.object(codex_transport, 'command', return_value=['codex']):
            for effect in (subprocess.CompletedProcess([], 1, '', 'lost response'), subprocess.TimeoutExpired('queue', 30)):
                with patch.object(codex_transport.subprocess, 'run', side_effect=effect if isinstance(effect, Exception) else None,
                                  return_value=effect):
                    result = codex_transport.send('id', 'TASK')
                    self.assertTrue(result['outcome_unknown']); self.assertIsNone(result['fallback'])

    def second_stream(self):
        for name in ('first', 'second'):
            self.h.cli('--workspace', self.root, 'new-wp', 'b', name)
        self.h.cli('--workspace', self.root, 'set', 'WP-B-01', 'status', 'DONE')
        self.h.cli('--workspace', self.root, 'set', 'WP-B-01', 'pr', 'https://github.com/example/repo/pull/2')
        self.h.cli('--workspace', self.root, 'set', 'WP-B-02', 'status', 'READY')
        ws = orch.Workspace(self.root); branch = orch.wp_context(ws, 'WP-B-01')[2]['branch']
        wt = self.h.root / 'writer-b'; self.h.git(self.repo, 'worktree', 'add', '-b', branch, wt, 'main')
        a.codex_adapter.prepare(ws, 'WP-B-01')
        self.extra_threads = {'module-b': {**self.thread, 'id': 'module-b', 'cwd': str(wt)}}
        ws.journal('WP-B-01: accepted at ' + self.sha, wp='WP-B-01', evidence='report fixture')
        a.attach(ws, argparse.Namespace(wp='WP-B-01', thread='module-b', worktree=str(wt), pid=os.getpid(), evidence='fixture binding'))
        return ws

    def test_independent_wave_limit_and_reserved_slot(self):
        ws = self.second_stream()
        plan = a.next_actions(ws)
        self.assertEqual([x['wp'] for x in plan['actions'] if x['kind'] == 'dispatch'], ['WP-A-02', 'WP-B-02'])
        _, data = a.registry(ws); data['autonomy']['max_parallel_sessions'] = 1; a.persist(ws, data)
        plan = a.next_actions(ws)
        self.assertEqual(len([x for x in plan['actions'] if x['kind'] == 'dispatch']), 1)
        self.reserve()
        plan = a.next_actions(orch.Workspace(self.root))
        self.assertFalse(any(x['kind'] == 'dispatch' for x in plan['actions']))
        self.assertTrue(any('parallel session limit' in str(x) for x in plan['waiting']))

    def test_unrelated_revision_keeps_free_codex_writer_available(self):
        self.second_stream()
        self.h.cli('--workspace', self.root, 'set', 'WP-B-02', 'status', 'REVISE')
        plan = a.next_actions(orch.Workspace(self.root))
        self.assertIn(('WP-B-02', 'reconcile'), [(x.get('wp'), x['kind']) for x in plan['actions']])
        self.assertIn(('WP-A-02', 'dispatch'), [(x.get('wp'), x['kind']) for x in plan['actions']])
        self.assertEqual(self.reserve()['result'], 'assigned')
        self.assertEqual(self.reserve()['result'], 'blocked')

    def test_wave_ignores_on_demand_resources(self):
        self.second_stream()
        config = self.root / 'orch.yaml'
        config.write_text(config.read_text().replace('    resources: []',
                          '    resources:\n      - name: test-db\n        mode: on-demand'))
        ws = orch.Workspace(self.root)
        for wp in ('WP-A-02', 'WP-B-02'):
            path = ws.wp_path(ws.wp_rows()[wp]['wp'])
            text = path.read_text()
            line = next(item for item in text.splitlines() if item.startswith('| Resources (locks) |'))
            path.write_text(text.replace(line, '| Resources (locks) | `test-db` |'))
        _, data = a.registry(ws)
        for instance in data['instances'].values():
            instance['confirmation']['configuration'] = a.configuration(ws, instance)
        a.persist(ws, data)
        actions = a.next_actions(ws)['actions']
        self.assertEqual([item['wp'] for item in actions if item['kind'] == 'dispatch'], ['WP-A-02', 'WP-B-02'])

    def test_wave_conflicting_shared_locks_not_individually_compatible(self):
        ws = self.second_stream()
        config = self.root / 'orch.yaml'
        config.write_text(config.read_text().replace('    resources: []', '    resources: [stand]'))
        ws = orch.Workspace(self.root)
        for wp in ('WP-A-02', 'WP-B-02'):
            path = ws.wp_path(ws.wp_rows()[wp]['wp']); text = path.read_text()
            line = next(x for x in text.splitlines() if x.startswith('| Resources (locks) |'))
            path.write_text(text.replace(line, '| Resources (locks) | `stand` |'))
        _, data = a.registry(ws)
        for instance in data['instances'].values():
            instance['confirmation']['configuration'] = a.configuration(ws, instance)
        a.persist(ws, data)
        plan = a.next_actions(ws)
        self.assertEqual(len([x for x in plan['actions'] if x['kind'] == 'dispatch']), 1)
        self.assertIn('locks conflict', str(plan['waiting']))

    def test_cancel_requires_stopped_process_and_preserves_unknown_outbox(self):
        aid = self.assigned('outcome_unknown')
        args = argparse.Namespace(workspace=str(self.root), action='cancel', assignment=aid,
                                   coordinator='coord', generation=1, evidence='owner stopped recipient')
        with self.assertRaisesRegex(a.AutonomyError, 'still exists'):a.cmd_session(args)
        child = self.h.child('import time; time.sleep(10)')
        proof = a.process_identity(child.pid); child.kill(); child.communicate()
        _, data = a.registry(self.ws); data['instances']['codex:module-a']['confirmation']['process'] = proof
        a.persist(self.ws, data)
        with contextlib.redirect_stdout(io.StringIO()):a.cmd_session(args)
        _, data = a.registry(self.ws)
        self.assertEqual(data['assignments'][aid]['state'], 'cancelled')
        self.assertIn(aid, data['outbox'])
        self.assertEqual(orch.Workspace(self.root).wp_rows()['WP-A-02']['status'], 'READY')

    def test_cancel_unobservable_process_retains_all_reservations(self):
        aid = self.assigned('outcome_unknown')
        child = self.h.child('import time; time.sleep(60)')
        _, data = a.registry(self.ws)
        data['instances']['codex:module-a']['confirmation']['process'] = a.process_identity(child.pid)
        a.persist(self.ws, data)
        identity = a.process_identity
        args = argparse.Namespace(workspace=str(self.root), action='cancel', assignment=aid,
                                   coordinator='coord', generation=1, evidence='owner stopped recipient')
        before = {str(p): p.read_bytes() for p in self.root.rglob('*') if p.is_file()}
        for error in (a.AutonomyError('process is not observable'), PermissionError(13, 'denied'),
                      subprocess.TimeoutExpired('process observation', 10)):
            def observe(pid):
                if pid == child.pid:
                    raise error
                return identity(pid)
            with self.subTest(error=type(error).__name__), patch.object(a, 'process_identity', side_effect=observe):
                with self.assertRaisesRegex(a.AutonomyError, 'observation unavailable'):
                    a.cmd_session(args)
            self.assertEqual(before, {str(p): p.read_bytes() for p in self.root.rglob('*') if p.is_file()})

    def test_hidden_or_unconfirmed_pid_namespace_is_not_exit_evidence(self):
        proof = {'host': __import__('socket').gethostname(), 'pid': 123, 'started': 'boot:42', 'pid_namespace': 'pid:[host]'}
        with patch.object(a.sys, 'platform', 'linux'), patch.object(a.os, 'readlink', return_value='pid:[hidden]'), \
                patch.object(a, 'process_identity', side_effect=AssertionError('must not infer absence')):
            self.assertEqual(a.process_observation(proof)['state'], 'unavailable')
        legacy = {k: v for k, v in proof.items() if k != 'pid_namespace'}
        with patch.object(a.sys, 'platform', 'linux'), patch.object(a.os, 'readlink', return_value='pid:[host]'), \
                patch.object(a, 'process_identity', side_effect=AssertionError('legacy identity needs reattachment')):
            self.assertEqual(a.process_observation(legacy)['state'], 'unavailable')
        with patch.object(a.sys, 'platform', 'linux'), patch.object(a.os, 'readlink', return_value='pid:[host]'), \
                patch.object(a.Path, 'read_text', side_effect=PermissionError(13, 'boot_id denied')):
            self.assertEqual(a.process_observation(proof)['state'], 'unavailable')
        for malformed in (None, [], {}, {**proof, 'pid': True}, {**proof, 'started': None}):
            self.assertEqual(a.process_observation(malformed)['state'], 'unavailable')

    def test_old_owner_unknown_assignments_block_replacement(self):
        aid = self.assigned('outcome_unknown')
        _, data = a.registry(self.ws); data['coordinator']['generation'] = 2; data['generation'] = 2; a.persist(self.ws, data)
        with self.assertRaisesRegex(a.AutonomyError, 'generation mismatch'):
            a.send_assignment(self.ws, aid, 'coord', 1)
        self.assertEqual(a.reconcile(self.ws, aid, 'coord', 2)['result'], 'outcome_unknown')
        self.assertEqual(a.registry(self.ws)[1]['assignments'][aid]['state'], 'outcome_unknown')

    def test_legacy_unknown_send_blocks_reuse_until_observed_consumption(self):
        _, data = a.registry(self.ws)
        data['outbox']['old-send'] = {'thread_id': 'module-a', 'wp': 'WP-A-01', 'message': 'legacy TASK', 'sending': True}
        a.persist(self.ws, data)
        self.assertNotIn('dispatch', [x['kind'] for x in a.next_actions(self.ws)['actions']])
        args = argparse.Namespace(workspace=str(self.root), action='reconcile-send', coordinator='coord', generation=1, request_id='old-send')
        with contextlib.redirect_stdout(io.StringIO()):self.assertEqual(a.cmd_session(args), 2)
        self.thread['turns'] = [{'status': 'completed', 'items': [{'type': 'userMessage', 'content': [{'type': 'text', 'text': 'legacy TASK'}]}]}]
        with contextlib.redirect_stdout(io.StringIO()):self.assertEqual(a.cmd_session(args), 0)
        self.assertIn('dispatch', [x['kind'] for x in a.next_actions(self.ws)['actions']])

    def test_dependency_cycle_is_deadlock_not_ordinary_wait(self):
        self.h.cli('--workspace', self.root, 'new-wp', 'b', 'cycle')
        ws = orch.Workspace(self.root)
        for wp, dep in [('WP-A-02', 'WP-B-01'), ('WP-B-01', 'WP-A-02')]:
            path = ws.wp_path(ws.wp_rows()[wp]['wp']); text = path.read_text()
            old = next(x for x in text.splitlines() if x.startswith('| Depends on |'))
            path.write_text(text.replace(old, '| Depends on | ' + dep + ' |'))
        self.h.cli('--workspace', self.root, 'set', 'WP-B-01', 'status', 'READY')
        plan = a.next_actions(orch.Workspace(self.root))
        self.assertEqual(plan['situation'], 'deadlock')
        self.assertTrue(any(x.get('reason') == 'dependency cycle' for x in plan['actions']))

    def test_rpc_server_approval_request_is_not_a_matching_response(self):
        server = object.__new__(codex_transport.Server)
        server.responses = queue.Queue(); server.events = []; server.next_id = 0; server.send = lambda value: None
        server.responses.put({'id': 1, 'method': 'item/commandExecution/requestApproval', 'params': {'command': 'fixture'}})
        server.responses.put({'id': 1, 'result': {'observed': True}})
        self.assertEqual(server.call('thread/read', {}), {'observed': True})
        self.assertEqual(server.events[0]['method'], 'item/commandExecution/requestApproval')

    def test_new_base_client_config_requires_owner_preparation_before_switch(self):
        config = self.repo / '.codex/config.toml'; config.parent.mkdir(exist_ok=True)
        config.write_text('model = "changed-by-new-base"\n')
        self.h.git(self.repo, 'add', '.codex/config.toml'); self.h.git(self.repo, 'commit', '-m', 'new base configuration')
        aid = self.assigned(); old_branch = self.h.git(self.wt, 'branch', '--show-current')
        previous = Path.cwd(); os.chdir(self.wt)
        try:
            with self.assertRaisesRegex(a.AutonomyError, 'new base changes native'):
                a.transition(self.ws, aid, 'module-a')
        finally:os.chdir(previous)
        self.assertEqual(self.h.git(self.wt, 'branch', '--show-current'), old_branch)
        self.assertEqual(a.registry(self.ws)[1]['assignments'][aid]['state'], 'queued')

    def test_permission_wait_is_actionable_without_releasing_assignment(self):
        aid = self.assigned('started')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'IN_PROGRESS')
        self.thread['status'] = {'type': 'active', 'activeFlags': ['waitingOnApproval']}
        plan = a.next_actions(orch.Workspace(self.root))
        self.assertTrue(any(x.get('reason') == 'session requires user input/approval' for x in plan['actions']))
        self.assertEqual(a.registry(self.ws)[1]['assignments'][aid]['state'], 'started')

    def test_verified_test_and_completion_offer_gated_next_steps(self):
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'VERIFIED_TEST')
        plan = a.next_actions(orch.Workspace(self.root))
        self.assertTrue(any(x['kind'] == 'release' for x in plan['actions']))
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'DONE')
        plan = a.next_actions(orch.Workspace(self.root))
        self.assertTrue(any('work packages complete' in x.get('reason', '') for x in plan['actions']))


class ClaudeAutonomyTests(unittest.TestCase):
    """Claude transport: `claude agents --json` observation, SendMessage outside the CLI."""

    def setUp(self):
        self.h = runtime_selftest.RuntimeTests(); self.h.setUp(); self.addCleanup(self.h.tearDown)
        self.repo, self.root = self.h.fixture('claude')
        self.h.cli('--workspace', self.root, 'new-wp', 'a', 'first')
        self.h.cli('--workspace', self.root, 'new-wp', 'a', 'second')
        self.ws = orch.Workspace(self.root)
        _, module, meta = orch.wp_context(self.ws, 'WP-A-01')
        self.wt = self.h.root / 'writer'
        self.h.git(self.repo, 'worktree', 'add', '-b', meta['branch'], self.wt, 'main')
        self.sha = self.h.git(self.wt, 'rev-parse', 'HEAD')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-01', 'status', 'DONE')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-01', 'pr', 'https://github.com/example/repo/pull/1')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'READY')
        self.ws = orch.Workspace(self.root)
        self.ws.journal('WP-A-01: accepted at ' + self.sha, wp='WP-A-01', evidence='report fixture')
        # The module session process is an ancestor of every command it runs (here: the test's parent).
        self.module = {'sessionId': 'sess-a-0001', 'name': 'test-a', 'cwd': str(self.wt), 'pid': os.getppid(),
                       'startedAt': 1, 'kind': 'interactive', 'status': 'idle'}
        self.coord = {'sessionId': 'coord-0001', 'name': 'test-coord', 'cwd': str(self.root), 'pid': os.getpid(),
                      'startedAt': 1, 'kind': 'interactive', 'status': 'idle'}
        self.rows = [self.module, self.coord]
        self.patches = [patch.object(a.claude_adapter, 'agents', side_effect=lambda: json.loads(json.dumps(self.rows))),
                        patch.object(a.claude_adapter, 'version', return_value=(2, 1, 312)),
                        patch.object(a, 'pr_observation', return_value={'state': 'MERGED', 'headRefOid': self.sha,
                                                                      'mergeCommit': {'oid': self.sha}})]
        for p in self.patches:
            p.start(); self.addCleanup(p.stop)
        env = patch.dict(os.environ, {'CLAUDE_CODE_SESSION_ID': 'sess-a-0001', 'CLAUDE_PID': str(os.getppid()),
                                      'ORCH_RUNTIME_DIR': str(self.h.root / 'runtime')})
        env.start(); self.addCleanup(env.stop)
        a.attach(self.ws, argparse.Namespace(wp='WP-A-01', thread='sess-a-0001', worktree=str(self.wt),
                                             pid=os.getppid(), evidence='fixture binding', model=None, effort=None))
        _, data = a.registry(self.ws)
        data['autonomy']['enabled'] = True
        data['coordinator'] = {'thread_id': 'coord-0001', 'generation': 1, 'process': a.process_identity(os.getpid()), 'released': False}
        data['generation'] = 1
        a.persist(self.ws, data)

    def run_json(self, func, **values):
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            code = func(argparse.Namespace(workspace=str(self.root), **values))
        return code, json.loads(output.getvalue())

    def session(self, action, **values):
        base = dict(action=action, assignment=None, coordinator='coord-0001', generation=1, evidence=None,
                    outcome=None, thread=None, wp=None)
        return self.run_json(a.cmd_session, **{**base, **values})

    def dispatched(self):
        code, result = self.run_json(a.cmd_dispatch, wp='WP-A-02', dry_run=False, coordinator='coord-0001', generation=1)
        self.assertEqual((code, result['result']), (0, 'send_required'))
        return result

    def in_worktree(self, func, *args):
        old = Path.cwd(); os.chdir(self.wt)
        try:
            return func(*args)
        finally:
            os.chdir(old)

    def test_full_reuse_cycle_send_message_receipt_and_start(self):
        self.assertEqual(a.next_actions(self.ws)['actions'][0]['kind'], 'dispatch')
        sent = self.dispatched()
        aid = sent['assignment_id']
        self.assertEqual((sent['to'], sent['session_id']), ('test-a', 'sess-a-0001'))
        self.assertIn('STARTED', sent['message']); self.assertIn('session transition', sent['message'])
        self.assertIn("'test-coord'", sent['message']); self.assertNotIn('OWNER HANDOVER', json.dumps(sent))
        self.assertEqual(a.registry(self.ws)[1]['assignments'][aid]['state'], 'sending')
        self.assertEqual(self.session('sent', assignment=aid, outcome='queued', evidence='in inbox')[1]['state'], 'queued')
        self.module['status'] = 'busy'  # the recipient runs the transition command
        result = self.in_worktree(a.transition, self.ws, aid, 'sess-a-0001')
        self.assertEqual(result['acknowledgement'], 'STARTED assignment_id=' + aid)
        receipt = json.loads(a.transition_path(self.ws, aid).read_text())
        self.assertEqual(receipt['executor']['session_id'], 'sess-a-0001')
        code, started = self.session('started', assignment=aid, evidence='<cross-session-message> STARTED assignment_id=' + aid)
        self.assertEqual((code, started['result']), (0, 'started'))
        self.assertEqual(orch.Workspace(self.root).wp_rows()['WP-A-02']['status'], 'IN_PROGRESS')
        self.assertEqual(self.h.git(self.wt, 'branch', '--show-current'), orch.wp_context(self.ws, 'WP-A-02')[2]['branch'])
        self.assertIn('ack_evidence', a.registry(self.ws)[1]['assignments'][aid])

    def test_waiting_busy_dirty_and_held_message_block_reuse(self):
        for status, waiting in (('waiting', 'permission prompt'), ('busy', None), ('waiting', 'input needed')):
            self.module.update(status=status, waitingFor=waiting)
            self.assertNotIn('dispatch', [x['kind'] for x in a.next_actions(self.ws)['actions']])
        self.module.update(status='idle', waitingFor=None)
        (self.wt / 'dirty').write_text('unsaved')
        self.assertNotIn('dispatch', [x['kind'] for x in a.next_actions(self.ws)['actions']])

    def test_crash_between_send_message_and_sent_is_unknown_not_handover(self):
        aid = self.dispatched()['assignment_id']
        with self.assertRaisesRegex(a.AutonomyError, 'outcome unknown'):
            a.send_assignment(self.ws, aid, 'coord-0001', 1)
        code, result = self.session('reconcile', assignment=aid)
        self.assertEqual((code, result['result']), (2, 'outcome_unknown'))
        self.assertEqual(orch.Workspace(self.root).wp_rows()['WP-A-02']['status'], 'DISPATCHING')

    def test_explicit_not_sent_clears_intent_for_a_checked_retry(self):
        aid = self.dispatched()['assignment_id']
        self.assertEqual(self.session('sent', assignment=aid, outcome='not_sent', evidence='Not sent: refused')[1]['state'], 'reserved')
        again = a.send_assignment(self.ws, aid, 'coord-0001', 1)
        self.assertEqual(again['result'], 'send_required')
        with self.assertRaisesRegex(a.AutonomyError, 'pending send only'):
            self.session('sent', assignment=aid, outcome='queued', evidence='in inbox')
            self.session('sent', assignment=aid, outcome='not_sent', evidence='late refusal')

    def test_transition_requires_the_attached_session_and_process(self):
        aid = self.dispatched()['assignment_id']
        self.session('sent', assignment=aid, outcome='queued', evidence='in inbox')
        with patch.dict(os.environ, {'CLAUDE_CODE_SESSION_ID': 'other-session'}):
            with self.assertRaisesRegex(a.AutonomyError, 'another Claude session'):
                self.in_worktree(a.transition, self.ws, aid, 'sess-a-0001')
        child = self.h.child('import time; time.sleep(10)')
        with patch.dict(os.environ, {'CLAUDE_PID': str(child.pid)}):
            with self.assertRaisesRegex(a.AutonomyError, 'another Claude process'):
                self.in_worktree(a.transition, self.ws, aid, 'sess-a-0001')
        child.kill(); child.communicate()
        with patch.object(a, 'ancestors', return_value=[]):  # forged CLAUDE_* variables outside the session
            with self.assertRaisesRegex(a.AutonomyError, 'not a child'):
                self.in_worktree(a.transition, self.ws, aid, 'sess-a-0001')
        self.assertEqual(self.session('reconcile', assignment=aid)[1]['result'], 'outcome_unknown')

    def test_restarted_session_pid_and_name_ambiguity(self):
        self.module['startedAt'] = 2  # same session ID resumed in a new process
        self.assertNotIn('dispatch', [x['kind'] for x in a.next_actions(self.ws)['actions']])
        self.module['startedAt'] = 1
        self.rows.append({**self.module, 'sessionId': 'sess-other-01'})
        aid = a.reserve(orch.Workspace(self.root), 'WP-A-02', 'coord-0001', 1)['assignment_id']
        with self.assertRaisesRegex(a.claude_adapter.ClaudeError, 'does not resolve'):
            a.send_assignment(self.ws, aid, 'coord-0001', 1)
        self.assertEqual(a.registry(self.ws)[1]['assignments'][aid]['state'], 'reserved')

    def test_required_model_needs_owner_confirmed_launch_values(self):
        path = self.ws.wp_path(self.ws.wp_rows()['WP-A-02']['wp']); text = path.read_text()
        line = next(x for x in text.splitlines() if x.startswith('| Model |'))
        path.write_text(text.replace(line, '| Model | opus |'))
        self.assertEqual(a.next_actions(orch.Workspace(self.root))['actions'][0]['kind'], 'owner')
        _, data = a.registry(self.ws)
        data['instances']['claude:sess-a-0001']['confirmation']['claimed']['model'] = 'opus'
        a.persist(self.ws, data)
        self.assertEqual(a.next_actions(orch.Workspace(self.root))['actions'][0]['kind'], 'dispatch')

    def test_owner_compaction_needs_post_compact_receipt(self):
        code, asked = self.session('compact', thread='sess-a-0001')
        self.assertEqual(asked['result'], 'owner_action'); self.assertIn('/compact', asked['instruction'])
        self.assertNotIn('dispatch', [x['kind'] for x in a.next_actions(self.ws)['actions']])
        self.assertEqual(self.session('compact', thread='sess-a-0001')[1]['result'], 'outcome_unknown')
        hook = {'hook_event_name': 'PostCompact', 'session_id': 'sess-a-0001', 'cwd': str(self.wt), 'trigger': 'manual'}
        with patch('sys.stdin', io.StringIO(json.dumps(hook))):
            self.assertEqual(a.cmd_session(argparse.Namespace(workspace=str(self.root), action='compacted')), 0)
        self.assertEqual(self.session('compact', thread='sess-a-0001')[1]['result'], 'compacted')
        self.assertEqual(a.next_actions(orch.Workspace(self.root))['actions'][0]['kind'], 'dispatch')

    def test_monitor_watcher_prints_single_lines_and_refuses_a_second_process(self):
        started = a.start_watcher(self.ws)
        self.assertEqual(started['result'], 'monitor_required'); self.assertIn('--stdout', started['command'])
        self.coord['status'] = 'busy'  # a session with a running Monitor reports busy at an empty prompt
        output = io.StringIO()
        with contextlib.redirect_stdout(output), patch.object(a.time, 'sleep', side_effect=KeyboardInterrupt):
            with self.assertRaises(KeyboardInterrupt):
                a.run_watcher(self.ws, started['token'], stdout=True)
        lines = output.getvalue().splitlines()
        self.assertEqual(len(lines), 2); self.assertIn('signal_id=', lines[1]); self.assertIn('autonomy consume', lines[1])
        state = a.read_watch(self.ws); self.assertEqual(state['pending']['state'], 'queued')
        self.assertEqual(a.start_watcher(self.ws)['result'], 'watching')
        child = self.h.child('import time; time.sleep(10)')
        state['process'] = a.process_identity(child.pid); a.write_watch(self.ws, state)
        with self.assertRaisesRegex(a.AutonomyError, 'another watcher'):
            a.run_watcher(self.ws, state['token'], stdout=True)
        child.kill(); child.communicate()

    def test_exited_session_is_a_reason_not_a_crash(self):
        self.rows.remove(self.module)
        plan = a.next_actions(self.ws)
        self.assertNotIn('dispatch', [x['kind'] for x in plan['actions']])
        self.assertIn('not live', json.dumps(plan))

    def test_watcher_of_an_old_generation_is_replaced(self):
        first = a.start_watcher(self.ws)
        state = a.read_watch(self.ws); state['process'] = a.process_identity(os.getpid()); a.write_watch(self.ws, state)
        self.assertEqual(a.start_watcher(self.ws)['result'], 'watching')
        _, data = a.registry(self.ws); data['coordinator']['generation'] = 2; a.persist(self.ws, data)
        second = a.start_watcher(self.ws)
        self.assertEqual(second['result'], 'monitor_required'); self.assertNotEqual(first['token'], second['token'])

    def test_new_base_mcp_servers_require_owner_preparation(self):
        (self.repo / '.mcp.json').write_text('{"mcpServers": {"x": {"command": "x"}}}\n')
        self.h.git(self.repo, 'add', '.mcp.json'); self.h.git(self.repo, 'commit', '-m', 'new base MCP server')
        aid = self.dispatched()['assignment_id']
        self.session('sent', assignment=aid, outcome='queued', evidence='in inbox')
        with self.assertRaisesRegex(a.AutonomyError, 'new base changes native'):
            self.in_worktree(a.transition, self.ws, aid, 'sess-a-0001')

    def test_observation_failure_is_reported_not_silent(self):
        with patch.object(a.claude_adapter, 'agents', side_effect=a.claude_adapter.ClaudeError('agents offline')):
            plan = a.next_actions(self.ws)
        self.assertEqual(plan['situation'], 'observation_error')

    def test_claim_binds_the_live_coordinator_pid(self):
        _, data = a.registry(self.ws); data['coordinator']['released'] = True; a.persist(self.ws, data)
        args = dict(action='claim', coordinator='coord-0001', evidence='fixture', previous_stopped=None)
        with self.assertRaisesRegex(a.AutonomyError, 'PID does not belong'):
            self.run_json(a.cmd_autonomy, pid=1, **args)
        code, claimed = self.run_json(a.cmd_autonomy, pid=os.getpid(), **args)
        self.assertEqual(claimed['generation'], 2)

    def test_module_settings_allow_transition_and_compaction_hook(self):
        import session_settings
        _, module, _ = orch.wp_context(self.ws, 'WP-A-01')
        data, _ = session_settings.module_settings(self.ws.config, self.ws.root, module, skill_dir=orch.SKILL_DIR)
        self.assertEqual(session_settings.settings_errors(data), [])
        rule = next(r for r in data['permissions']['allow'] if 'session transition' in r)
        message = self.dispatched()['message']
        command = next(line.split('run: ', 1)[1] for line in message.splitlines() if 'session transition' in line)
        self.assertTrue(session_settings.bash_rule_matches(rule, command), (rule, command))
        self.assertIn('session compacted', data['hooks']['PostCompact'][0]['hooks'][0]['command'])
        self.assertIn('Bash(gh pr merge *)', data['permissions']['deny'])


class SessionEconomyTests(unittest.TestCase):
    """0.19.0: external runs, stop by identity, live limit, resume window, rotation, handoff, roles."""

    setUp = ClaudeAutonomyTests.setUp
    run_json = ClaudeAutonomyTests.run_json

    def autonomy(self, action, **values):
        base = dict(action=action, coordinator='coord-0001', generation=1, wp='WP-A-02', role='implement',
                    round=1, cli='codex', model='gpt-fixture', effort='high', reason=None, pid=None,
                    result_file=None, session_id=None, head=None, since=None, evidence=None, grace=2,
                    id=None, force=False, session=None)
        return self.run_json(a.cmd_autonomy, **{**base, **values})

    def process(self, seconds=60):
        proc = subprocess.Popen(['sleep', str(seconds)], start_new_session=True)
        self.addCleanup(lambda: (proc.kill(), proc.wait()))
        return proc

    def finish(self, proc, text):
        self.result.write_text(text, encoding='utf-8')
        proc.kill(); proc.wait()

    def register(self, proc, **values):
        self.result = self.h.root / f'result-{values.get("role", "implement")}-{values.get("round", 1)}.md'
        return self.autonomy('register-run', pid=proc.pid, result_file=str(self.result), **values)

    def kinds(self, wp='WP-A-02'):
        plan = a.next_actions(orch.Workspace(self.root))
        return plan, [x for x in plan['actions'] if x.get('wp') == wp], [x for x in plan['waiting'] if x.get('wp') == wp]

    def set_policy(self, text):
        path = self.root / 'orch.yaml'
        path.write_text(path.read_text(encoding='utf-8') + '\n' + text + '\n', encoding='utf-8')

    def test_external_run_live_question_ack_and_change(self):
        proc = self.process()
        code, result = self.register(proc)
        self.assertEqual((code, result['result']), (0, 'registered'))
        self.assertEqual(orch.Workspace(self.root).wp_rows()['WP-A-02']['status'], 'IN_PROGRESS')
        self.assertIn('external pid', self.root.joinpath('status.md').read_text())
        _, actions, waiting = self.kinds()
        self.assertEqual(actions, []); self.assertIn('is live', waiting[0]['reasons'][0])
        self.finish(proc, 'QUESTION: may I edit backend/shared/schema.ts outside the package paths?\nline 2\n')
        _, actions, _ = self.kinds()
        self.assertEqual(actions[0]['kind'], 'answer_question')
        self.assertIn('schema.ts', actions[0]['question'])
        code, _ = self.autonomy('ack', evidence='A-12: allowed, relaunching after the owner answer')
        _, actions, waiting = self.kinds()
        self.assertEqual(actions, []); self.assertIn('result handled', waiting[0]['reasons'][0])
        self.result.write_text('QUESTION: another question\n')  # A new result is never swallowed.
        self.assertEqual(self.kinds()[1][0]['kind'], 'answer_question')

    def test_fallback_model_after_a_limit(self):
        """0.22.0: a run that ends on a limit or a refusal gets the next model of models.fallback."""
        self.set_policy('models:\n  fallback:\n    gpt-fixture: [gpt-small, gpt-tiny]')
        self.assertEqual(orch.lint(orch.Workspace(self.root)), [])
        proc = self.process()
        self.register(proc)
        self.finish(proc, 'BLOCKED: usage limit reached for this model, try again later\n')
        action = self.kinds()[1][0]
        self.assertEqual((action['kind'], action['model']), ('fallback', 'gpt-small'))
        self.assertIn('--model gpt-small', action['command'])
        self.assertIn('usage limit', action['reason'])
        self.result.write_text('BLOCKED: the migration needs the owner\n')  # Not a limit: no fallback.
        self.assertNotEqual(self.kinds()[1][0]['kind'], 'fallback')

    def test_dead_run_ready_run_and_no_second_writer(self):
        proc = self.process()
        self.register(proc)
        with self.assertRaisesRegex(a.AutonomyError, 'has not ended'):
            self.register(self.process(), round=2)
        proc.kill(); proc.wait()
        self.assertEqual(self.kinds()[1][0]['kind'], 'dead_without_result')
        second = self.process()
        self.register(second, round=2)
        self.finish(second, 'READY https://github.com/example/repo/pull/7 head ' + 'a' * 40 + '\n')
        action = self.kinds()[1][0]
        self.assertEqual((action['kind'], action['verdict'], action['round']), ('review_result', 'READY', 2))
        _, data = a.registry(self.ws)
        self.assertEqual(len(data['retired_launches']), 1)

    def test_stop_signals_only_the_recorded_identity(self):
        proc = self.process()
        self.register(proc)
        _, data = a.registry(self.ws)
        real = data['launches']['WP-A-02']['process']
        data['launches']['WP-A-02']['process'] = {**real, 'started': real['started'] + '0'}  # a reused PID
        a.persist(self.ws, data)
        code, result = self.autonomy('stop', evidence='wrong identity')
        self.assertIsNone(proc.poll())  # Not signalled: the recorded start time differs.
        self.assertEqual(result['was'], 'exited')
        proc2 = self.process()
        self.register(proc2, round=2)
        code, result = self.autonomy('stop', round=2, evidence='hung for 2 hours, restarting the round')
        self.assertEqual((code, result['result'], result['was']), (0, 'stopped', 'live'))
        self.assertIsNotNone(proc2.poll())
        self.assertIn('run stopped', self.kinds()[2][0]['reasons'][0])
        with self.assertRaisesRegex(a.AutonomyError, 'round 2, not 3'):
            self.autonomy('stop', round=3, evidence='x')

    def open_round(self, number, sha):
        ws = orch.Workspace(self.root)
        data = a.review_policy.load(ws)
        entry = data.setdefault('WP-A-02', a.review_policy.new_entry())
        for item in entry['rounds']:
            item.update(state='finished', verdict='REVISE')
        entry['rounds'].append({'number': number, 'kind': 'review', 'sha': sha, 'report': f'reports/r{number}.md',
                                'state': 'started', 'verdict': None, 'counted': True})
        a.review_policy.save(ws, data)

    def test_review_round_needs_a_new_session_and_reports_verdict(self):
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'REVIEW')
        with self.assertRaisesRegex(a.AutonomyError, 'full --head'):
            self.register(self.process(), role='review')
        with self.assertRaisesRegex(a.AutonomyError, 'no open review round'):
            self.register(self.process(), role='review', head='b' * 40)
        self.open_round(1, 'b' * 10)  # As recovered from a report written before 0.23.0.
        with self.assertRaisesRegex(a.AutonomyError, 'is 1, not 4'):
            self.register(self.process(), role='review', round=4, head='b' * 40)
        proc = self.process()
        self.register(proc, role='review', head='b' * 40, session_id='rev-1')
        self.assertIn('review run is live', self.kinds()[2][0]['reasons'][0])
        self.finish(proc, 'Решение: REVISE - the migration drops a column used by reports\n')
        action = self.kinds()[1][0]
        self.assertEqual((action['kind'], action['verdict']), ('review_completed', 'REVISE'))
        with self.assertRaisesRegex(a.AutonomyError, 'has a review result'):
            self.register(self.process(), role='review', head='b' * 40, session_id='rev-9')
        self.autonomy('stop', role='review', evidence='another opinion')
        with self.assertRaisesRegex(a.AutonomyError, 'has a review result'):
            self.register(self.process(), role='review', head='b' * 40, session_id='rev-9')
        again = self.process()
        self.register(again, role='review', head='b' * 40, session_id='rev-1')  # The same reviewer completes its result.
        self.finish(again, 'REVISE - complete now')
        self.open_round(2, 'c' * 40)
        with self.assertRaisesRegex(a.AutonomyError, 'new session'):
            self.register(self.process(), role='review', round=2, head='c' * 40, session_id='rev-1')
        limited = self.process()
        self.register(limited, role='review', round=2, head='c' * 40)
        self.finish(limited, 'BLOCKED: usage limit reached for this model, try again later')
        self.autonomy('stop', role='review', round=2, evidence='usage limit')
        done = self.process()
        self.register(done, role='review', round=2, head='c' * 40, session_id='rev-2')  # A limit is no review.
        self.finish(done, 'REVISE - totals')
        self.autonomy('stop', role='review', round=2, evidence='another opinion')
        ws = orch.Workspace(self.root)
        data = a.review_policy.load(ws)
        data['WP-A-02']['rounds'][-1]['started_at'] = int(time.time()) + 60  # review-start again resumes the round.
        a.review_policy.save(ws, data)
        with self.assertRaisesRegex(a.AutonomyError, 'has a review result'):
            self.register(self.process(), role='review', round=2, head='c' * 40, session_id='rev-3')

    def test_live_limit_queues_dispatch_review_and_subagents(self):
        self.set_policy('session_policy:\n  max_live: 2')
        self.h.cli('--workspace', self.root, 'new-wp', 'a', 'third')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-03', 'status', 'IN_PROGRESS')
        code, first = self.autonomy('subagent-start', role='scout')
        self.assertEqual(first['model']['model'], 'sonnet')
        plan, actions, waiting = self.kinds()
        self.assertEqual(plan['live_sessions']['total'], 2)
        self.assertTrue(any('live session limit' in r for w in waiting for r in w['reasons']), waiting)
        with self.assertRaisesRegex(a.AutonomyError, 'max_live 2'):
            self.autonomy('subagent-start', role='analyst')
        self.autonomy('subagent-start', role='analyst', force=True)
        self.autonomy('subagent-end', id=first['id'])
        _, data = a.registry(self.ws)
        data['subagents'] = {k: {**v, 'started_at': 0} for k, v in data['subagents'].items()}  # expired
        a.persist(self.ws, data)
        self.assertEqual(self.kinds()[0]['live_sessions']['subagent'], 0)
        # The real command line: a subagent role passes the parser; a run role stays implement|review.
        import orch
        parsed = orch.build_parser().parse_args(['--workspace', str(self.root), 'autonomy', 'subagent-start',
                                                 '--role', 'critic'])
        self.assertEqual(a.cmd_autonomy(parsed), 0)
        parsed = orch.build_parser().parse_args(['--workspace', str(self.root), 'autonomy', 'ack', '--wp',
                                                 'WP-A-03', '--role', 'scout', '--evidence', 'x'])
        with self.assertRaisesRegex(a.AutonomyError, 'implement or review'):
            a.cmd_autonomy(parsed)

    def test_resume_window_for_the_next_round(self):
        proc = self.process()
        self.register(proc, session_id='sess-exec-1')
        self.finish(proc, 'READY\n')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'REVISE')
        action = self.kinds()[1][0]
        self.assertEqual(action['kind'], 'revise')
        self.assertEqual((action['session']['mode'], action['session']['session_id'], action['session']['round']),
                         ('resume', 'sess-exec-1', 2))
        self.assertIn('brief WP-A-02 --round 2', action['session']['brief_command'])
        old = self.result.stat().st_mtime - 3 * 3600
        os.utime(self.result, (old, old))
        self.assertEqual(self.kinds()[1][0]['session']['mode'], 'fresh')
        self.assertIn('cold', self.kinds()[1][0]['session']['reason'])
        os.utime(self.result, None)
        self.set_policy('session_policy:\n  executor_resume: never')
        self.assertEqual(self.kinds()[1][0]['session']['mode'], 'fresh')

    def test_claude_worker_continues_a_warm_session(self):
        captured = {}
        ws = orch.Workspace(self.root)
        ws.config.setdefault('codex', {})['claude_permission_mode'] = 'auto'
        _, module, _ = orch.wp_context(ws, 'WP-A-02')
        with patch.object(a.claude_worker.subprocess, 'Popen', side_effect=lambda cmd, **kw: captured.setdefault('cmd', cmd)), \
                patch.object(a.claude_worker.session_settings, 'module_settings', return_value=({}, [])), \
                patch.object(a.claude_worker.claude_adapter, 'command', return_value=['claude']):
            run = {'request_id': '11111111-2222-3333-4444-555555555555', 'thread_id': '11111111-2222-3333-4444-555555555555',
                   'role': 'implement', 'worktree': str(self.wt), 'model': 'opus', 'effort': 'high',
                   'resume_session': 'sess-exec-1'}
            a.claude_worker.start(ws, module, run, 'prompt')
        command = captured['cmd']
        self.assertIn('--resume', command); self.assertNotIn('--session-id', command)
        self.assertEqual(command[command.index('--resume') + 1], 'sess-exec-1')

    def test_rotation_advice_handoff_and_brief(self):
        _, data = a.registry(self.ws)
        data['coordinator']['claimed_at'] = 1000.0; a.persist(self.ws, data)
        path = a.claude_adapter.compaction_path(self.root, 'coord-0001')
        path.parent.mkdir(parents=True, exist_ok=True)
        for n in range(3):
            a.claude_adapter.record_compaction(self.root, {'hook_event_name': 'PostCompact', 'session_id': 'coord-0001',
                                                           'cwd': str(self.root)})
        self.assertEqual(len(json.loads(path.read_text())['times']), 3)
        rotation = a.next_actions(orch.Workspace(self.root))['coordinator_rotation']
        self.assertTrue(rotation['advised']); self.assertIn('3 context compactions', rotation['reasons'][0])
        self.assertIn('handoff', rotation['handoff'])
        self.set_policy('session_policy:\n  rotate_compactions: 0\n  rotate_idle_minutes: 0\n  rotate_quiet_point: false')
        self.assertFalse(a.next_actions(orch.Workspace(self.root))['coordinator_rotation']['advised'])
        note = self.h.root / 'note.md'; note.write_text('Owner prefers Russian summaries.')
        code, result = self.run_json(session_policy.cmd_handoff, note_file=str(note), json=True)
        text = (self.root / 'orchestration/handoff.md').read_text()
        for heading in ('## In flight', '## Waiting', '## Next step', '## Journal', 'Owner prefers Russian'):
            self.assertIn(heading, text)
        self.assertIn('claude --name', result['new_session'])
        code, result = self.run_json(session_policy.cmd_brief, wp='WP-A-02', round=2, head=None, findings=None, json=True)
        brief = Path(result['path']).read_text()
        self.assertIn('WP-A-02, round 2', brief); self.assertIn('merge commit', brief)
        self.assertEqual(orch.main(['--workspace', str(self.root), 'lint']), 0)

    def test_roles_policy_validation_and_coordinator_hook(self):
        table = session_policy.roles({})
        self.assertEqual((table['scout']['model'], table['reviewer']['model'], table['reviewer']['effort']),
                         ('sonnet', 'opus', 'high'))
        table = session_policy.roles({'roles': {'scout': 'haiku', 'critic': 'fable', 'critic_effort': 'max'}})
        self.assertEqual((table['scout']['model'], table['critic']['model'], table['critic']['source']),
                         ('haiku', 'fable', 'orch.yaml roles'))
        errors = session_policy.config_errors({'roles': {'scout': 'gpt-6', 'bogus': 'x'},
                                               'session_policy': {'max_live': 0, 'executor_resume': 'maybe', 'x': 1}})
        joined = '\n'.join(errors)
        for fragment in ('roles has unknown keys: bogus', 'roles.scout', 'max_live must', 'executor_resume must',
                         'session_policy has unknown keys: x'):
            self.assertIn(fragment, joined)
        ws = orch.Workspace(self.root)
        _, modules, _ = ws.streams()
        data = a.claude_worker.session_settings.orchestrator_settings(ws.config, ws.root, modules, {}, orch.SKILL_DIR)
        self.assertIn('session compacted', data['hooks']['PostCompact'][0]['hooks'][0]['command'])


EXEC_STUB = """import json, os, sys, time
args = sys.argv[1:]
prompt = sys.stdin.read()
time.sleep(float(os.environ.get('EXEC_STUB_DELAY', '0.5')))
log = os.environ.get('EXEC_STUB_LOG')
if log:
    with open(log, 'a') as handle:
        handle.write(json.dumps({'args': args, 'cwd': os.getcwd(), 'prompt': prompt}) + '\\n')
text = os.environ.get('EXEC_STUB_TEXT', 'READY')
if 'exec' in args:
    with open(args[args.index('--output-last-message') + 1], 'w') as out:
        out.write(text + '\\n')
else:
    print(text)
"""


class ClaudeLaunchTests(unittest.TestCase):
    """0.20.0: a Claude Code coordinator starts codex exec and claude -p itself, resolved as external runs."""

    setUp = ClaudeAutonomyTests.setUp
    run_json = ClaudeAutonomyTests.run_json

    def stub(self, text):
        script = self.h.root / 'exec_stub.py'
        script.write_text(EXEC_STUB, encoding='utf-8')
        self.log = self.h.root / 'exec_calls.log'
        env = patch.dict(os.environ, {'EXEC_STUB_TEXT': text, 'EXEC_STUB_LOG': str(self.log)})
        env.start(); self.addCleanup(env.stop)
        cli = patch.object(a.exec_worker, 'cli_path', return_value=[sys.executable, str(script)])
        cli.start(); self.addCleanup(cli.stop)
        # The real preflight asks the installed Claude CLI for its login; CI has none.
        auth = patch.object(a.claude_worker, 'preflight', return_value=None)
        auth.start(); self.addCleanup(auth.stop)

    def configure(self):
        _, data = a.registry(self.ws)
        data['autonomy']['enabled'] = False
        a.persist(self.ws, data)
        code, result = self.run_json(a.cmd_autonomy, action='configure-local', continuation='auto',
                                     agent_cli=['codex', 'claude'], implement_cli='codex', review_cli='claude',
                                     sandbox_mode='workspace-write', claude_permission_mode='auto', yolo=False,
                                     evidence='owner approved codex exec and claude -p workers', coordinator=None,
                                     generation=None, role=None)
        self.assertEqual(result['claude']['agent_cli'], ['codex', 'claude'])
        _, data = a.registry(self.ws)
        data['autonomy']['enabled'] = True
        a.persist(self.ws, data)
        self.ws = orch.Workspace(self.root)

    def wait_exit(self, run):
        deadline = time.time() + 20
        while time.time() < deadline and not Path(run['exit_file']).is_file():
            time.sleep(0.2)
        self.assertTrue(Path(run['exit_file']).is_file(), 'the wrapper records the end of the CLI')

    def test_claude_coordinator_launches_codex_exec_and_claude_review(self):
        with self.assertRaisesRegex(a.AutonomyError, 'continuation: auto'):
            a.launch_local(self.ws, 'WP-A-02', 'coord-0001', 1, 'codex', 'gpt-fixture', 'high', 'fixture')
        config = self.root / 'orch.yaml'
        config.write_text(config.read_text(encoding='utf-8') + 'continuation: auto\n', encoding='utf-8')
        with self.assertRaisesRegex(a.AutonomyError, 'configure-local'):
            a.launch_local(orch.Workspace(self.root), 'WP-A-02', 'coord-0001', 1, 'codex', 'gpt-fixture', 'high', 'x')
        self.configure()
        self.assertIn('codex', orch.Workspace(self.root).config['claude']['agent_cli'])
        launch = next(x for x in a.next_actions(self.ws)['actions'] if x.get('wp') == 'WP-A-02')
        self.assertEqual(launch['kind'], 'launch')
        self.stub('READY https://github.com/example/repo/pull/2 ' + self.sha)
        started = a.launch_local(self.ws, 'WP-A-02', 'coord-0001', 1, 'codex', 'gpt-fixture', 'high', 'fixture')
        _, data = a.registry(self.ws)
        run = data['launches']['WP-A-02']
        self.assertEqual((run['origin'], run['launched_by'], run['state'], run['session_id']),
                         ('external', 'autonomy', 'started', None))
        self.assertEqual(orch.Workspace(self.root).wp_rows()['WP-A-02']['status'], 'IN_PROGRESS')
        self.wait_exit(run)
        call = json.loads(self.log.read_text(encoding='utf-8').splitlines()[0])
        self.assertEqual(call['args'][:1], ['exec'])
        self.assertIn('--sandbox', call['args'])
        self.assertEqual(call['args'][call['args'].index('--sandbox') + 1], 'workspace-write')
        self.assertIn("model_reasoning_effort=\"high\"", call['args'])
        self.assertIn('Start your final message with one line: READY', call['prompt'])
        self.assertEqual(started['result'], 'started')
        self.assertIn('.pepper-worktrees', call['cwd'])  # the prepared package worktree
        action = next(x for x in a.next_actions(orch.Workspace(self.root))['actions'] if x.get('wp') == 'WP-A-02')
        self.assertEqual((action['kind'], action['verdict']), ('review_result', 'READY'))
        # The review: claude -p in a disposable clone, a new session, verdict on the first line.
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'pr', 'https://github.com/example/repo/pull/2')
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'REVIEW')
        os.environ['EXEC_STUB_TEXT'] = 'REVISE\nblocker: regression in apps/a'
        code, review = self.run_json(a.cmd_autonomy, action='review', coordinator='coord-0001', generation=1,
                                     wp='WP-A-02', head=self.sha, since=None, cli='claude', model='opus',
                                     effort='high', reason='independent review', role='review', retry=False)
        _, data = a.registry(orch.Workspace(self.root))
        reviewed = data['reviews']['WP-A-02']
        self.assertEqual((reviewed['origin'], reviewed['client']), ('external', 'claude'))
        self.wait_exit(reviewed)
        call = json.loads(self.log.read_text(encoding='utf-8').splitlines()[-1])
        self.assertIn('--print', call['args'])
        self.assertIn('--session-id', call['args'])
        self.assertIn('ACCEPTED or REVISE on its own first line', call['prompt'])
        self.assertIn('review-clones', call['cwd'])
        done = next(x for x in a.next_actions(orch.Workspace(self.root))['actions'] if x.get('wp') == 'WP-A-02')
        self.assertEqual((done['kind'], done['verdict']), ('review_completed', 'REVISE'))

    def test_the_next_round_is_reviewed_after_a_rework_without_a_relaunch(self):
        """The module session reworked in its own terminal: the finished review of round 1 does not hold round 2 (0.23.0)."""
        self.configure()
        self.stub('REVISE defects')
        store = self.root / a.review_policy.STORE
        rounds = [{'number': 1, 'sha': self.sha, 'state': 'started', 'kind': 'review', 'report': 'reports/x.md'}]

        def write():
            store.parent.mkdir(exist_ok=True)
            store.write_text(json.dumps({'WP-A-02': {'rounds': rounds, 'findings': {}, 'extra_rounds': 0, 'cycle_start': 0}}), encoding='utf-8')

        def review(head):
            args = argparse.Namespace(wp='WP-A-02', head=head, since=None, coordinator='coord-0001', generation=1, cli='codex',
                                      model='gpt-fixture', effort='high', reason='fixture')
            return a.launch_review(orch.Workspace(self.root), args)
        self.h.cli('--workspace', self.root, 'set', 'WP-A-02', 'status', 'REVIEW')
        write()
        review(self.sha)
        first = a.registry(self.ws)[1]['reviews']['WP-A-02']
        self.wait_exit(first)
        (self.repo / 'a').mkdir(exist_ok=True); (self.repo / 'a/rework.txt').write_text('x', encoding='utf-8')
        self.h.git(self.repo, 'add', '-A'); self.h.git(self.repo, 'commit', '-m', 'rework')
        head = self.h.git(self.repo, 'rev-parse', 'HEAD')
        rounds.append({'number': 2, 'sha': head, 'state': 'started', 'kind': 'review', 'report': 'reports/y.md'})
        write()
        with self.assertRaisesRegex(a.AutonomyError, 'already reserved'):  # Round 1 is not finished.
            review(head)
        rounds[0]['state'] = 'finished'
        write()
        review(head)
        _, data = a.registry(self.ws)
        self.assertEqual((data['reviews']['WP-A-02']['head'], data['retired_reviews'][-1]['request_id']), (head, first['request_id']))
        self.wait_exit(data['reviews']['WP-A-02'])

    def test_claude_review_reuses_no_session_and_stop_kills_the_wrapper(self):
        self.configure()
        os.environ['EXEC_STUB_DELAY'] = '60'
        self.addCleanup(os.environ.pop, 'EXEC_STUB_DELAY', None)
        self.stub('READY')
        a.launch_local(self.ws, 'WP-A-02', 'coord-0001', 1, 'claude', 'sonnet', 'high', 'fixture')
        _, data = a.registry(self.ws)
        run = data['launches']['WP-A-02']
        self.assertEqual(run['session_id'], run['request_id'])  # claude -p keeps the request id as its session
        code, stopped = self.run_json(a.cmd_autonomy, action='stop', coordinator='coord-0001', generation=1,
                                      wp='WP-A-02', role='implement', round=None, grace=2, evidence='hung')
        self.assertEqual((stopped['result'], stopped['was']), ('stopped', 'live'))
        if os.name != 'nt':
            with contextlib.suppress(ChildProcessError):  # subprocess may have reaped it already
                os.waitpid(run['pid'], 0)  # The test process is the wrapper's parent; orch.py exits after a launch.
        self.assertNotEqual(a.process_observation(run['process'])['state'], 'live')


class WatcherFloorTests(unittest.TestCase):
    """Ported from a program-local notifier (D-20): a hard wake floor and whole-snapshot commits."""

    setUp = AutonomyTests.setUp
    live = AutonomyTests.live
    noisy_worker = AutonomyTests.noisy_worker
    consume_tick = AutonomyTests.consume_tick

    def floor(self, seconds):
        _, data = a.registry(self.ws); data['autonomy']['min_wake_seconds'] = seconds; a.persist(self.ws, data)

    def test_action_changes_cannot_wake_before_the_floor(self):
        self.floor(1800)
        state, message = a.watch_tick(self.ws, {}, clock=100)
        self.assertIsNotNone(message); self.assertEqual(state['last_signal_at'], 100)
        state = self.consume_tick(state)
        self.h.cli('--workspace', self.root, 'set', 'WP-A-01', 'status', 'REVIEW')  # new coordinator work
        with patch.object(a, 'next_actions', side_effect=AssertionError('no observation inside the floor')):
            for now in range(101, 1900, 50):
                self.assertIsNone(a.watch_tick(orch.Workspace(self.root), state, clock=now)[1], now)
        self.assertIsNotNone(a.watch_tick(orch.Workspace(self.root), state, clock=1900)[1])

    def test_raised_floor_applies_without_restart(self):
        state, message = a.watch_tick(self.ws, {}, clock=100)
        state = self.consume_tick(state)
        self.h.cli('--workspace', self.root, 'set', 'WP-A-01', 'status', 'REVIEW')
        self.floor(3600)
        self.assertIsNone(a.watch_tick(orch.Workspace(self.root), state, clock=2000)[1])
        self.assertIsNotNone(a.watch_tick(orch.Workspace(self.root), state, clock=3700)[1])

    def test_consuming_does_not_remove_the_floor(self):
        self.floor(1800)
        state, _ = a.watch_tick(self.ws, {}, clock=100)
        state = self.consume_tick(state)
        self.assertIsNone(state['pending'])
        for now in (200, 1000, 1899):
            self.assertIsNone(a.watch_tick(self.ws, state, clock=now)[1])

    def test_unknown_send_is_not_repeated_after_any_deadline(self):
        state, _ = a.watch_tick(self.ws, {}, clock=100)
        state['pending']['state'] = 'outcome_unknown'
        value, message = a.watch_tick(self.ws, json.loads(json.dumps(state)), clock=10 ** 9)
        self.assertIsNone(message); self.assertEqual(value['pending'], state['pending'])

    def test_self_check_record_during_slow_read_is_not_resurrected(self):
        snapshot = {'token': 't', 'pending': None, 'self_check_report': 'done'}
        latest = {'token': 't', 'pending': None}
        self.assertEqual(snapshot['pending'], latest['pending'])  # the 0.18.1 check accepted this write
        self.assertFalse(a.commit_allowed(snapshot, latest))

    def test_consumed_signal_cannot_be_restored_by_slow_read(self):
        self.assertFalse(a.commit_allowed({'token': 't', 'pending': {'id': 'old'}},
                                          {'token': 't', 'pending': None, 'last_consumed': 'old'}))

    def test_delivery_receipt_cannot_restore_consumed_pending(self):
        latest = {'token': 't', 'pending': None, 'last_consumed': 'a'}
        self.assertEqual(a.delivered_state(latest, 't', 'a', {'queued': True}), latest)

    def test_late_receipt_cannot_touch_a_replacement_watcher(self):
        latest = {'token': 'new', 'pending': {'id': 'a', 'state': 'sending'}}
        self.assertEqual(a.delivered_state(latest, 'old', 'a', {'queued': True}), latest)

    def test_receipts_preserve_all_other_state(self):
        original = {'token': 't', 'pending': {'id': 'a', 'state': 'sending'}, 'last_signal_at': 5,
                    'self_check_report': 'report'}
        for queued in (True, False):
            result = a.delivered_state(original, 't', 'a', {'queued': queued})
            self.assertEqual(result['pending']['state'], 'queued' if queued else 'outcome_unknown')
            self.assertEqual((result['last_signal_at'], result['self_check_report']), (5, 'report'))
        self.assertEqual(original['pending']['state'], 'sending')

    def test_tick_works_on_a_copy_and_an_unchanged_snapshot_commits(self):
        self.noisy_worker()
        state = {}
        state, _ = a.watch_tick(self.ws, state, clock=100)
        state = self.consume_tick(state)
        before = json.loads(json.dumps(state))
        thread = dict(self.thread); self.thread['status'] = {'type': 'active', 'activeFlags': []}
        a.watch_tick(self.ws, json.loads(json.dumps(state)), clock=200)
        self.assertEqual(state, before)
        self.assertTrue(a.commit_allowed(before, json.loads(json.dumps(before))))
        self.thread.update(thread)


if __name__ == '__main__':
    unittest.main()
