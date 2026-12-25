#!/usr/bin/env python3
"""Review policy and confirmed init settings (0.23.0). Offline: the reviewer results are fixtures."""
import argparse
import itertools
import json
import os
os.environ['ORCH_SESSION_CLIENT'] = 'none'
from pathlib import Path
import re
import subprocess
import unittest
import unittest.mock

import acceptance
import orch
import program_setup
import review_policy as rp
import runtime_selftest
import state_io
import session_policy


def finding(n=1, severity='high', likelihood='very_high', origin='pr', **values):
    return {'id': f'F-{n}', 'title': f'Defect {n}', 'file': f'a/x.py:{n}', 'scenario': 'an empty cart shows a total of 5',
            'severity': severity, 'likelihood': likelihood, 'basis': 'reasoning: the ordinary path, no extra condition',
            'origin': origin, 'class': 'regression', 'criterion': None, **values}


def result(advice, *findings, text=''):
    return f'{advice} fixture reason\n\n{text}\n```json findings\n{json.dumps(findings)}\n```\n'


class PolicyTests(unittest.TestCase):
    def test_every_rating_has_one_decision(self):
        p = rp.policy({})
        for severity, likelihood, origin in itertools.product(rp.IMPACT, rp.LIKELIHOOD, rp.ORIGINS):
            expected = 'defer' if origin != 'pr' else 'fix' if severity in ('critical', 'high') or \
                likelihood == 'very_high' else 'defer'
            self.assertEqual(rp.decide(finding(1, severity, likelihood, origin), p), expected, (severity, likelihood, origin))

    def test_a_quality_finding_never_counts_as_likely(self):
        p = rp.policy({})
        self.assertEqual(rp.decide(finding(severity='low', **{'class': 'quality'}), p), 'defer')
        self.assertEqual(rp.decide(finding(severity='low', **{'class': 'ui'}), p), 'fix')
        self.assertEqual(rp.decide(finding(severity='high', **{'class': 'quality'}), p), 'fix')

    def test_unmet_criteria_are_read_in_the_usual_forms(self):
        for line in ('| AC-1 | Totals | not met | x |', '| AC-1 | **Failed** | x |', '- AC-1: not met', '| AC-1 | текст | не выполнен | x |'):
            self.assertEqual(rp.unmet(line), {'AC-1'}, line)
        for line in ('| AC-1 | failed logins are counted | met | x |', '| AC-1 | <met / not met / not checked> |', '| AC-1 | met | 0 failed |'):
            self.assertEqual(rp.unmet(line), set(), line)
        named = ['AC-1', 'AC-2']
        self.assertEqual(rp.criterion_results('| 1 | pytest | PASS |', named), {})
        legacy = '| Totals are right | failed | F-1 |\n\n| 1 | pytest | PASS |'
        self.assertEqual(rp.criterion_results(legacy, ['#1']), {})
        with self.assertRaisesRegex(rp.ReviewError, 'no result for criterion #1'):
            rp.merge_findings(rp.new_entry(), [], 1, ['#1'], legacy)
        self.assertEqual(rp.criterion_results('| #1 | Totals | met | test |', ['#1']), {'#1': 'met'})
        with self.assertRaisesRegex(rp.ReviewError, 'no result for criterion AC-1'):
            rp.merge_findings(rp.new_entry(), [], 1, ['AC-1'], '| Totals are right | not met | F-1 |\n\n| 1 | pytest | PASS |')
        for line in ('| #2 | Totals | not met | x |', '| 2 | Totals | **Not met** | x |', '| AC-2 | Totals | not met |'):
            self.assertEqual(rp.unmet(line, named), {'AC-2'}, line)
        both = '| AC-1 | x | met | y |\n| AC-2 | x | met | y |\n'
        with self.assertRaisesRegex(rp.ReviewError, 'no criterion of the package'):
            rp.merge_findings(rp.new_entry(), [], 1, named, both + '| #7 | Totals | not met | x |')
        for text, state in (('| 1 | Totals | failed | test |', 'not met'), ('- AC-1: met, see the test', 'met'), ('AC-1 — met', 'met'),
                            ('| AC-1 | failed logins | met (3 runs) | x |', 'met'), ('* **AC-1** Totals: not checked', 'not checked'),
                            ('| AC-1 | Итоги | выполнено | тест |', 'met'), ('| AC-1 | Итоги | не проверено | тест |', 'not checked'),
                            ('| AC-1 | Totals | PASS | x |', 'met'), ('| AC-1 | Totals | no | x |', 'not met')):
            self.assertEqual(rp.criterion_results(text, named), {'AC-1': state}, text)
        for text in ('', '| Totals are right | not met | F-1 |', '| AC-1 | Totals | looks fine to me | x |'):
            with self.assertRaisesRegex(rp.ReviewError, 'no result for criterion AC-1'):
                rp.merge_findings(rp.new_entry(), [], 1, ['AC-1'], text)

    def test_a_reviewer_section_is_found_by_its_title(self):
        text = 'REVISE\n\n### 4. Acceptance criteria\n\n| AC-1 |\n\n#### Detail\n\nmore\n\n### Checks\n\nx\n'
        self.assertEqual(orch.reviewer_section(text, '## Acceptance criteria'), '| AC-1 |\n\n#### Detail\n\nmore')
        self.assertIsNone(orch.reviewer_section(text, '## Owner questions'))

    def test_changed_thresholds(self):
        p = rp.changed_policy(rp.policy({}), [('medium', 'high'), ('low', 'never'), ('deferred', 'ask')])
        decide = lambda *rating: rp.decide(finding(1, *rating), p)
        self.assertEqual([decide('medium', x) for x in rp.LIKELIHOOD], ['fix', 'fix', 'ask', 'ask'])
        self.assertEqual(decide('low', 'very_high'), 'ask')
        self.assertEqual(decide('critical', 'low'), 'fix')
        self.assertEqual(decide('critical', 'low', 'base'), 'defer')

    def test_policy_values_are_checked(self):
        def errors(**values):
            return ' '.join(rp.policy_errors({'review_policy': values}, {'D-1'}))
        self.assertEqual(rp.policy_errors({}), [])
        self.assertEqual(errors(max_rounds=3), '')
        self.assertIn('needs decision', errors(max_rounds=5))
        self.assertTrue(rp.policy_errors({'review_policy': {'max_rounds': 5, 'decision': 'A-1'}}, {'A-1'}))
        self.assertEqual(errors(max_rounds=5, decision='D-1'), '')
        self.assertIn('not in decisions.md', errors(max_rounds=5, decision='D-9'))
        for bad in ({'max_rounds': 0}, {'max_rounds': True}, {'max_rounds': '3'}, {'fix': ['high']}, {'fix': 'critical'},
                    {'fix_if_likely': {'medium': 'often'}}, {'fix_if_likely': {'high': 'low'}}, {'fix_if_likely': 'x'},
                    {'deferred': 'drop'}, {'on_limit': 'stop'}, {'rounds': 3}):
            self.assertTrue(errors(**bad, decision='D-1'), bad)

    def test_incomplete_findings_are_refused(self):
        for item, message in ((finding(basis='likely'), 'basis'), (finding(basis='logs: '), 'basis'),
                              (finding(severity='major'), 'severity'), (finding(likelihood='often'), 'likelihood'),
                              (finding(origin='old'), 'origin'), ({**finding(), 'scenario': ''}, 'scenario'),
                              ({**finding(), 'id': '1'}, 'id F-n'), (finding(criterion='AC-9'), 'not in the package'),
                              (finding(severity='medium', criterion='AC-1'), 'at least high')):
            with self.assertRaisesRegex(rp.ReviewError, message):
                rp.merge_findings(rp.new_entry(), [item], 1, ['AC-1'], '')
        for text in ('REVISE', result('REVISE') + result('REVISE'), 'x\n```json findings\n{\n```\n',
                     'x\n```json findings\n{"id": 1}\n```\n'):
            with self.assertRaises(rp.ReviewError):
                rp.parse_findings(text)
        with self.assertRaisesRegex(rp.ReviewError, 'AC-1 is "not met" without a finding'):
            rp.merge_findings(rp.new_entry(), [], 1, ['AC-1'], '| AC-1 | text | not met | x |')
        found = rp.merge_findings(rp.new_entry(), [finding(criterion='AC-1')], 1, ['AC-1'], '| AC-1 | text | not met | x |')
        self.assertEqual(found['F-1']['status'], 'open')

    def test_earlier_findings_need_a_status(self):
        entry = rp.new_entry()
        entry['findings'] = rp.merge_findings(entry, [finding(1), finding(2)], 1, [], '')
        for f in entry['findings'].values():
            f['decision'] = 'fix'
        with self.assertRaisesRegex(rp.ReviewError, 'F-2 was sent for a fix'):
            rp.merge_findings(entry, [{'id': 'F-1', 'status': 'fixed'}], 2, [], '')
        with self.assertRaisesRegex(rp.ReviewError, 'give its status'):
            rp.merge_findings(entry, [finding(1), {'id': 'F-2', 'status': 'fixed'}], 2, [], '')
        with self.assertRaisesRegex(rp.ReviewError, 'no such finding'):
            rp.merge_findings(entry, [{'id': 'F-7', 'status': 'fixed'}], 2, [], '')
        found = rp.merge_findings(entry, [{'id': 'F-1', 'status': 'fixed'}, {'id': 'F-2', 'status': 'open'}, finding(3)], 2, [], '')
        self.assertEqual({k: v['status'] for k, v in found.items()}, {'F-1': 'fixed', 'F-2': 'open', 'F-3': 'open'})
        self.assertEqual(found['F-2']['scenario'], finding(2)['scenario'])


class ReviewTests(unittest.TestCase):
    def setUp(self):
        self.h = runtime_selftest.RuntimeTests(); self.h.setUp(); self.addCleanup(self.h.tearDown)
        self.repo, self.root = self.h.fixture('claude')
        self.remote = self.h.root / 'remote.git'
        self.h.git(self.repo, 'clone', '-q', '--bare', str(self.repo), str(self.remote))
        self.h.git(self.repo, 'remote', 'add', 'origin', self.remote)
        self.h.git(self.repo, 'fetch', '-q', 'origin')
        self.cli('new-wp', 'a', 'one')
        path = orch.wp_file(self.ws(), 'WP-A-01')
        path.write_text(re.sub(r'(?m)^1\. \[AC-1\].*$', '1. [AC-1] Totals are right', path.read_text(encoding='utf-8')),
                        encoding='utf-8')
        self.branch = orch.wp_context(self.ws(), 'WP-A-01')[2]['branch']
        self.tree = self.h.root / 'tree'
        self.h.git(self.repo, 'worktree', 'add', '-q', '-b', self.branch, self.tree, 'main')
        self.cli('set', 'WP-A-01', 'status', 'IN_PROGRESS')
        self.commits = 0
        self.push()

    def ws(self):
        return orch.Workspace(self.root)

    def cli(self, *args, **kw):
        return self.h.cli('--workspace', self.root, *args, **kw)

    def push(self):
        self.commits += 1
        (self.tree / 'a').mkdir(exist_ok=True)
        (self.tree / 'a/x.py').write_text(f'x = {self.commits}\n', encoding='utf-8')
        self.h.git(self.tree, 'add', '-A')
        self.h.git(self.tree, 'commit', '-q', '-m', f'change {self.commits}')
        return self.publish()

    def publish(self):
        self.h.git(self.tree, 'push', '-q', 'origin', self.branch)
        self.sha = self.h.git(self.tree, 'rev-parse', 'HEAD')
        return self.sha

    def policy(self, **values):
        self.cli('decide', 'D', 'review policy of the fixture')
        self.cli('review-policy', 'set', *[f'{k}={v}' for k, v in values.items()], '--decision', 'D-1')

    def start(self, **kw):
        out = self.cli('review-start', 'WP-A-01', '--ref', self.sha, '--json', **kw)
        return json.loads(out.stdout) if kw.get('ok', True) else out.stderr

    def finish(self, advice, *findings, ok=True, extra=(), text='| AC-1 | Totals | met | test |'):
        path = self.h.root / 'result.md'
        path.write_text(result(advice, *findings, text='## Acceptance criteria\n\n' + text + '\n'), encoding='utf-8')
        out = self.cli('review-finish', 'WP-A-01', '--sha', self.sha, '--from', path, *extra, ok=ok)
        return out.stdout if ok else out.stderr

    def round(self, advice, *findings):
        started = self.start()
        return started, self.finish(advice, *findings)

    def status(self):
        return self.ws().wp_rows()['WP-A-01']['status']

    def entry(self):
        return rp.load(self.ws())['WP-A-01']

    def rows(self):
        return {r['id']: r for r in rp.backlog_rows(self.ws())}

    def accept(self, report, **kw):
        return self.cli('accept', 'WP-A-01', self.sha, '--report', Path(report).relative_to(self.root), **kw)

    def lint(self):
        return orch.lint(self.ws())

    def test_the_policy_and_not_the_reviewer_decides(self):
        started, out = self.round('REVISE', finding(1, 'medium', 'medium'), finding(2, 'low', 'low'),
                                  finding(3, 'critical', 'low', 'base'))
        self.assertIn('round 1 ACCEPTED', out)
        self.assertIn('the reviewer advised REVISE', out)
        rows = self.rows()
        self.assertEqual([(r['source'], r['severity'], r['origin'], r['status']) for r in rows.values()],
                         [('WP-A-01 F-1', 'medium', 'pr', 'open'), ('WP-A-01 F-2', 'low', 'pr', 'open'),
                          ('WP-A-01 F-3', 'critical', 'base', 'open')])
        self.assertIn('RB-3: critical defect outside WP-A-01', (self.root / 'status.md').read_text(encoding='utf-8'))
        self.accept(started['report'])
        self.assertEqual(self.status(), 'ACCEPTED')
        self.assertEqual(self.lint(), [])

    def test_only_fix_findings_go_back_to_the_session(self):
        started, out = self.round('ACCEPTED', finding(1), finding(2, 'medium', 'medium'), finding(3, 'medium', 'very_high'))
        self.assertIn('round 1 REVISE', out)
        self.assertEqual(self.status(), 'REVISE')
        page = (self.root / 'reports/wp-a-01-revise-r1.md').read_text(encoding='utf-8')
        fix, skip = page.split('## Not required')
        self.assertTrue('**F-1**' in fix and '**F-3**' in fix and 'F-2' not in fix, page)
        self.assertIn('RB-1 (F-2)', skip)
        self.assertEqual(session_policy.review_policy.revision_file(self.ws(), 'WP-A-01'), 'reports/wp-a-01-revise-r1.md')
        self.push()
        context = self.start()['reviewer_context']
        self.assertIn('round 2 of 3', context)
        self.assertIn('**F-1**', context)
        self.assertIn('- F-2 Defect 2', context)
        self.assertIn('F-4', context)

    def test_three_rounds_then_the_backlog_and_no_way_around(self):
        critical = finding(1, 'critical', 'medium')
        self.round('REVISE', critical)
        self.push()
        self.round('REVISE', {'id': 'F-1', 'status': 'open'})
        self.push()
        started, out = self.round('REVISE', {'id': 'F-1', 'status': 'open'}, finding(2))
        self.assertIn('round 3 ACCEPTED', out)
        self.assertIn('round limit 3', out)
        self.assertIn('block production', out)
        self.assertEqual([r['severity'] for r in self.rows().values()], ['critical', 'high'])
        self.assertIn('REVISE follows a review', self.cli('set', 'WP-A-01', 'status', 'REVISE', ok=False).stderr)
        self.assertIn('3 of 3 review rounds are used', self.start(ok=False))
        self.accept(started['report'])
        self.push()
        self.assertIn('3 of 3 review rounds are used', self.start(ok=False))
        blockers, _ = rp.release_findings(self.ws(), ['WP-A-01'])
        self.assertEqual(len(blockers), 2)
        self.assertEqual(self.lint(), [])

    def test_accept_needs_a_finished_accepted_round_of_this_revision(self):
        started = self.start()
        report = Path(started['report'])
        text = report.read_text(encoding='utf-8')
        report.write_text('# Review\n\nAccepted.\n', encoding='utf-8')
        self.assertIn('is not finished', self.accept(report, ok=False).stderr)
        self.assertIn('is not finished as ACCEPTED', self.cli('set', 'WP-A-01', 'status', 'ACCEPTED', ok=False).stderr)
        report.write_text(text, encoding='utf-8')
        self.finish('ACCEPTED')
        old = self.sha
        self.push()
        self.assertIn(f'accepted {old[:10]}, not {self.sha[:10]}', self.accept(report, ok=False).stderr)

    def test_a_crashed_reviewer_costs_nothing_and_a_skipped_finish_costs_a_round(self):
        first, second = self.start(), self.start()
        self.assertEqual((first['round'], second['round'], second['rounds_used']), (1, 1, 1))
        self.assertEqual(first['report'], second['report'])
        self.cli('set', 'WP-A-01', 'status', 'IN_PROGRESS')  # The coordinator went on without review-finish.
        self.push()
        third = self.start()
        self.assertEqual((third['round'], third['rounds_used']), (2, 2))
        self.assertEqual([r['state'] for r in self.entry()['rounds']], ['abandoned', 'started'])

    def test_one_new_head_inside_a_round_is_free_the_next_is_not(self):
        self.start()
        self.push()
        self.assertEqual(self.start()['round'], 1)
        self.push()
        self.assertEqual(self.start()['round'], 2)

    def test_the_round_number_is_only_checked(self):
        self.assertIn('this is round 1, not 2', self.cli('review-start', 'WP-A-01', '--ref', self.sha, '--round', '2', ok=False).stderr)
        self.start()
        self.assertIn('the open round is 1, not 3', self.finish('ACCEPTED', ok=False, extra=('--round', '3')))

    def test_limits_of_one_and_five(self):
        self.policy(max_rounds=1)
        _, out = self.round('REVISE', finding(1))
        self.assertIn('round 1 ACCEPTED', out)
        self.assertIn('1 of 1 review rounds', self.start(ok=False))
        self.cli('decide', 'D', 'five rounds')
        self.cli('review-policy', 'set', 'max_rounds=5', '--decision', 'D-2')
        for n in range(2, 6):
            self.push()
            started, out = self.round('REVISE', finding(n) if n == 2 else {'id': 'F-2', 'status': 'open'})
            self.assertEqual(started['round'], n)
        self.assertIn('round 5 ACCEPTED', out)
        self.assertIn('5 of 5', self.start(ok=False))

    def test_ask_at_the_limit_gives_exactly_one_round(self):
        self.policy(max_rounds=1, on_limit='ask')
        _, out = self.round('REVISE', finding(1), finding(2), finding(3, 'low', 'low'))
        self.assertIn('ask the owner P-', out)
        self.assertRegex(self.status(), r'^BLOCKED \(review limit: P-\d+\)$')
        self.assertEqual(list(self.rows()), ['RB-1'])
        report = self.root / self.entry()['rounds'][-1]['report']
        self.assertIn('**Decision: `ASK WP-A-01`**', report.read_text(encoding='utf-8'))
        self.assertIn('needs --decision', self.cli('review-decide', 'WP-A-01', '--fix', 'F-1', '--decision', 'D-9', ok=False).stderr)
        self.cli('decide', 'D', 'WP-A-01: fix F-1 only')
        out = self.cli('review-decide', 'WP-A-01', '--fix', 'F-1', '--decision', 'D-2').stdout
        self.assertIn('fix F-1; review rounds 1 of 2', out)
        self.assertIn('**Decision: `REVISE WP-A-01`**', report.read_text(encoding='utf-8'))
        self.assertEqual(self.status(), 'REVISE')
        self.assertEqual(len(self.rows()), 2)
        self.assertFalse([i for i in orch.open_owner_items(self.ws()) if 'review round' in i['text']])
        self.push()
        _, out = self.round('ACCEPTED', {'id': 'F-1', 'status': 'fixed'})
        self.assertIn('round 2 ACCEPTED', out)
        self.push()
        self.assertIn('2 of 2', self.start(ok=False))
        self.assertIn('already granted', self.cli('review-decide', 'WP-A-01', '--extra-round', '--decision', 'D-2', ok=False).stderr)
        self.cli('decide', 'D', 'one more')
        self.cli('review-decide', 'WP-A-01', '--extra-round', '--decision', 'D-3')
        self.assertEqual(self.start()['round_limit'], 3)

    def test_ask_and_the_owner_moves_everything_to_the_backlog(self):
        self.policy(deferred='ask')
        started, _ = self.round('ACCEPTED', finding(1, 'medium', 'low'))
        self.assertRegex(self.status(), r'^BLOCKED \(review question: P-\d+\)$')
        self.cli('decide', 'D', 'later')
        out = self.cli('review-decide', 'WP-A-01', '--defer', '--decision', 'D-2').stdout
        self.assertIn('RB-1', out)
        self.accept(started['report'])
        self.assertEqual(self.status(), 'ACCEPTED')

    def test_a_rating_is_corrected_with_a_reason_only(self):
        self.start()
        self.assertIn('--reason', self.finish('REVISE', finding(1), ok=False, extra=('--reclassify', 'F-1=low/low')))
        self.finish('REVISE', finding(1), extra=('--reclassify', 'F-1=low/low', '--reason', 'the page is behind a disabled flag'))
        ratings = self.entry()['findings']['F-1']['ratings']
        self.assertEqual([(r['severity'], r['by']) for r in ratings], [('high', 'reviewer'), ('low', 'coordinator')])
        self.assertEqual(self.rows()['RB-1']['severity'], 'low')

    def test_a_criterion_finding_is_never_lowered(self):
        self.start()
        self.assertIn('at least high', self.finish('REVISE', finding(1, criterion='AC-1'), ok=False, text='| AC-1 | x | not met | y |',
                                                   extra=('--reclassify', 'F-1=low/low', '--reason', 'it is not important')))
        self.assertEqual(self.status(), 'REVIEW')
        self.assertEqual(self.rows(), {})

    def base_moves(self, path='b/y.py', text='y = 1\n'):
        clone = self.h.root / f'base{len(list(self.h.root.glob("base*")))}'
        self.h.git(self.h.root, 'clone', '-q', self.remote, clone)
        self.h.git(clone, 'config', 'user.name', 'T'); self.h.git(clone, 'config', 'user.email', 't@example.invalid')
        (clone / path).parent.mkdir(exist_ok=True)
        (clone / path).write_text(text, encoding='utf-8')
        self.h.git(clone, 'add', '-A'); self.h.git(clone, 'commit', '-q', '-m', 'base'); self.h.git(clone, 'push', '-q', 'origin', 'HEAD:main')
        self.h.git(self.tree, 'fetch', '-q', 'origin')

    def test_a_base_merge_after_acceptance_uses_no_round(self):
        self.policy(max_rounds=1)
        started, _ = self.round('ACCEPTED')
        self.accept(started['report'])
        self.base_moves()
        self.h.git(self.tree, 'merge', '-q', '--no-edit', 'origin/main')
        self.publish()
        self.cli('review-confirm', 'WP-A-01', '--sha', self.sha)
        self.assertEqual(orch.accepted_revision(self.ws(), 'WP-A-01')[0], self.sha)
        self.assertEqual(len(self.entry()['rounds']), 1)

    def test_a_resolved_conflict_is_reviewed_without_a_round_and_a_further_commit_is_not(self):
        self.policy(max_rounds=1)
        started, _ = self.round('ACCEPTED')
        self.accept(started['report'])
        self.base_moves('a/x.py', 'x = 50\n')
        with self.assertRaises(subprocess.CalledProcessError):
            self.h.git(self.tree, 'merge', '-q', '--no-edit', 'origin/main')
        (self.tree / 'a/x.py').write_text('x = 51\n', encoding='utf-8')
        self.h.git(self.tree, 'commit', '-qam', 'merge with a resolved conflict')
        self.publish()
        self.assertIn('manual changes in a/x.py', self.cli('review-confirm', 'WP-A-01', '--sha', self.sha, ok=False).stderr)
        merged = self.sha
        self.push()
        self.assertIn('review rounds are used', self.start(ok=False))
        self.sha = merged
        self.h.git(self.tree, 'reset', '-q', '--hard', merged)
        self.h.git(self.tree, 'push', '-q', '-f', 'origin', self.branch)
        started, out = self.round('ACCEPTED')
        self.assertEqual((started['round'], started['rounds_used']), (2, 1))
        self.accept(started['report'])

    def test_a_free_review_does_not_go_on_at_a_source_commit(self):
        self.policy(max_rounds=1)
        started, _ = self.round('ACCEPTED')
        self.accept(started['report'])
        self.base_moves('a/x.py', 'x = 50\n')
        with self.assertRaises(subprocess.CalledProcessError):
            self.h.git(self.tree, 'merge', '-q', '--no-edit', 'origin/main')
        (self.tree / 'a/x.py').write_text('x = 51\n', encoding='utf-8')
        self.h.git(self.tree, 'commit', '-qam', 'merge with a resolved conflict')
        self.publish()
        self.assertEqual(self.start()['rounds_used'], 1)
        self.push()
        self.assertIn('review rounds are used', self.start(ok=False))
        self.assertEqual(len(self.entry()['rounds']), 2)

    def test_a_later_revise_replaces_a_confirmation(self):
        started, _ = self.round('ACCEPTED')
        self.accept(started['report'])
        self.base_moves()
        self.h.git(self.tree, 'merge', '-q', '--no-edit', 'origin/main')
        self.publish()
        self.cli('review-confirm', 'WP-A-01', '--sha', self.sha)
        self.start()
        self.cli('set', 'WP-A-01', 'status', 'REVIEW')
        self.assertIn('REVISE', self.finish('REVISE', finding(1, 'critical')))
        self.assertIn('not ACCEPTED', self.accept(started['report'], ok=False).stderr)

    def test_a_source_file_moved_into_an_allowed_path_is_not_confirmed(self):
        started, _ = self.round('ACCEPTED')
        self.accept(started['report'])
        (self.tree / '.orch-ledger').mkdir()
        self.h.git(self.tree, 'mv', 'a/x.py', '.orch-ledger/api.py')
        self.h.git(self.tree, 'commit', '-qm', 'move')
        self.publish()
        self.assertIn('changes a/x.py', self.cli('review-confirm', 'WP-A-01', '--sha', self.sha, ok=False).stderr)

    def test_a_changed_merge_is_not_confirmed_and_its_review_uses_a_round(self):
        self.policy(max_rounds=1)
        started, _ = self.round('ACCEPTED')
        self.accept(started['report'])
        self.base_moves()
        self.h.git(self.tree, 'merge', '-q', '--no-commit', '--no-ff', 'origin/main')
        (self.tree / 'a/x.py').write_text('x = 99\n', encoding='utf-8')
        self.h.git(self.tree, 'commit', '-qam', 'merge with a change')
        self.publish()
        self.assertIn('manual changes in a/x.py', self.cli('review-confirm', 'WP-A-01', '--sha', self.sha, ok=False).stderr)
        self.assertIn('review rounds are used', self.start(ok=False))

    def test_a_plain_commit_after_acceptance_is_not_confirmed(self):
        started, _ = self.round('ACCEPTED')
        self.accept(started['report'])
        self.push()
        self.assertIn('changes a/x.py', self.cli('review-confirm', 'WP-A-01', '--sha', self.sha, ok=False).stderr)

    def test_backlog_commands_and_the_production_gate(self):
        self.policy(max_rounds=1)
        self.round('REVISE', finding(1), finding(2, 'critical', 'low'), finding(3, 'medium', 'low'))
        gate = lambda *wps: rp.release_findings(self.ws(), wps or ['WP-A-01'])
        self.assertEqual([len(x) for x in gate()], [2, 1])
        listed = json.loads(self.cli('findings', 'list', '--json').stdout)
        self.assertEqual([r['severity'] for r in listed], ['critical', 'high', 'medium'])
        by = {r['severity']: r['id'] for r in listed}
        self.assertIn('needs --evidence', self.cli('findings', 'set', by['high'], '--status', 'done', ok=False).stderr)
        self.assertIn('--decision', self.cli('findings', 'set', by['critical'], '--status', 'rejected', '--evidence', 'no', ok=False).stderr)
        self.cli('decide', 'D', 'ship with it')
        self.cli('findings', 'set', by['critical'], '--waive-prod', 'D-2')
        self.assertEqual(len(gate()[0]), 1)
        out = self.cli('findings', 'wave', by['high'] + ',' + by['medium'], '--module', 'a').stdout
        self.assertIn('WP-A-02', out)
        self.assertIn(by['high'], orch.wp_file(self.ws(), 'WP-A-02').read_text(encoding='utf-8'))
        self.assertEqual(self.rows()[by['high']]['status'], 'planned')
        self.assertEqual(len(gate()[0]), 1, 'planned is not fixed')
        self.assertEqual(gate('WP-A-01', 'WP-A-02')[0], [], 'the fix is in the same release')
        self.cli('findings', 'set', by['high'], '--status', 'done', '--evidence', 'test_totals')
        self.assertEqual(len(gate()[0]), 1, 'a written fix is not a released one')
        self.cli('set', 'WP-A-02', 'status', 'PROD')
        self.assertEqual(gate()[0], [])
        self.assertIn(by['critical'], [origin for origin, _ in orch.backlog_candidates(self.ws())])
        self.assertEqual(self.lint(), [])

    def test_a_finding_fixed_later_closes_its_backlog_row(self):
        self.round('REVISE', finding(1), finding(2, 'medium', 'low'))
        self.push()
        self.round('ACCEPTED', {'id': 'F-1', 'status': 'fixed'}, {'id': 'F-2', 'status': 'fixed'})
        self.assertEqual(self.rows()['RB-1']['status'], 'done')

    def test_verify_takes_a_deferred_criterion_only_when_recorded(self):
        self.policy(max_rounds=1)
        self.start()
        self.finish('REVISE', finding(1, criterion='AC-1'), text='| AC-1 | x | not met | y |')
        self.assertEqual(rp.deferred_criteria(self.ws(), 'WP-A-01'), {'F-1': 'AC-1'})
        text = orch.wp_file(self.ws(), 'WP-A-01').read_text(encoding='utf-8')
        items = acceptance.criteria(text)
        waived = rp.deferred_criteria(self.ws(), 'WP-A-01')

        def live(verdict, first=1):
            rows = [f'| {n} | {item} | 5 rows | 5 rows | run 7 | {verdict if n == first else "PASS"} |' for n, item in enumerate(items, 1)]
            return acceptance.LIVE + '\n\n' + '\n'.join(rows) + '\n'
        acceptance.validate_live({'criteria': items}, live('DEFERRED F-1'), 'PASS', waived)
        for bad, known in (('DEFERRED F-2', waived), ('DEFERRED F-1', {}), ('DEFERRED F-1', {'F-1': 'AC-2'}), ('FAIL', waived)):
            with self.assertRaises(ValueError):
                acceptance.validate_live({'criteria': items}, live(bad), 'PASS', known)
        items = ['[AC-1] Totals are right', '[AC-2] Totals are right']
        with self.assertRaises(ValueError):  # The same words under another id are another criterion.
            acceptance.validate_live({'criteria': items}, live('DEFERRED F-1', 2), 'PASS', waived)

    def test_a_program_in_flight_gets_its_rounds_from_the_reports(self):
        reports = self.root / 'reports'; reports.mkdir(exist_ok=True)
        for n in range(1, 6):
            suffix = f'-r{n}' if n > 1 else ''
            (reports / f'wp-a-01-review-20260101{suffix}.md').write_text(
                f'# Review — WP-A-01 (PR —, `{"ab" * 5}` -> `main`)\n\n**Decision: `REVISE WP-A-01`** — x.\n', encoding='utf-8')
        started = self.start()
        self.assertEqual((started['round'], started['rounds_used'], started['round_limit']), (6, 3, 3))
        self.assertIn('round 6 ACCEPTED', self.finish('REVISE', finding(1)))
        self.assertEqual(rp.position(self.entry(), rp.policy({})), (3, 3))
        self.assertIn('review rounds are used', self.start(ok=False))
        self.assertEqual(self.lint(), [])

    def test_a_failure_after_the_merge_opens_a_new_cycle(self):
        self.policy(max_rounds=1)
        started, _ = self.round('ACCEPTED')
        self.accept(started['report'])
        self.cli('set', 'WP-A-01', 'status', 'MERGED')
        self.cli('set', 'WP-A-01', 'status', 'REVISE')
        self.push()
        self.assertIn('review rounds are used', self.start(ok=False), 'a status is no merge failure')
        (self.root / 'reports/verify-WP-A-01-test-1.md.checks.json').write_text(
            json.dumps({'wp': 'WP-A-01', 'automatic': 'FAIL'}), encoding='utf-8')
        started = self.start()
        self.assertEqual((started['round'], started['rounds_used']), (2, 1))
        self.finish('ACCEPTED')
        self.accept(started['report'])
        self.cli('set', 'WP-A-01', 'status', 'MERGED')
        self.cli('set', 'WP-A-01', 'status', 'REVISE')
        self.push()
        self.assertIn('review rounds are used', self.start(ok=False), 'one failure opens one cycle')

    def test_a_lost_ledger_gives_no_round_without_the_owner(self):
        self.policy(max_rounds=2)
        self.round('REVISE', finding(1))
        (self.root / rp.STORE).unlink()
        self.assertEqual(self.entry()['findings']['F-1']['status'], 'open')
        self.assertTrue(any('is missing: copy' in e for e in self.lint()), self.lint())
        (self.root / rp.COPY).unlink()
        self.push()
        self.assertIn('restore the file', self.start(ok=False))
        self.assertTrue(any('no rounds, but reports/' in e for e in self.lint()), self.lint())
        self.cli('decide', 'D', 'the ledger is lost, one more round')
        self.assertIn('restore the file', self.cli('review-decide', 'WP-A-01', '--extra-round', '--decision', 'D-2', ok=False).stderr)
        self.assertIn('restore it', rp.release_findings(self.ws(), ['WP-A-01'])[0][0])

    def test_a_rolled_back_command_takes_the_copy_back(self):
        ws, copy = self.ws(), self.root / rp.COPY
        for before in (None, 'saved'):
            if before:
                rp.save(ws, {'WP-A-01': rp.new_entry()})
            old = copy.read_bytes() if copy.exists() else None
            with self.assertRaisesRegex(OSError, 'disk full'), state_io.transaction(self.root):
                rp.save(ws, {'WP-A-01': {**rp.new_entry(), 'merged': True}})
                raise OSError('disk full')
            self.assertEqual(copy.read_bytes() if copy.exists() else None, old)

    def test_a_deleted_ledger_changes_nothing(self):
        self.policy(max_rounds=1)
        self.round('REVISE', finding(1, 'critical'))
        (self.root / rp.STORE).unlink()
        self.assertEqual(len(rp.release_findings(self.ws(), ['WP-A-01'])[0]), 1)
        self.push()
        self.assertIn('review rounds are used', self.start(ok=False))
        (self.root / rp.COPY).unlink()
        self.assertEqual(len(rp.release_findings(self.ws(), ['WP-A-01'])[0]), 2, 'the row alone still blocks')

    def test_a_report_of_an_old_template_is_known_by_its_decision(self):
        path = self.root / 'reports/wp-a-01-review-20260101.md'
        path.parent.mkdir(exist_ok=True)
        path.write_text('# Review `abababab`\n\n**Decision: `REVISE WP-A-01`** — totals; review 3 of 3; to fix: F-1.\n', encoding='utf-8')
        self.assertEqual(rp.counted_reports(self.ws(), 'WP-A-01'), [path.name])

    def test_the_backlog_follows_the_ledger(self):
        self.policy(max_rounds=2)
        self.round('REVISE', finding(1), finding(2, 'low', 'low'))
        self.push()
        self.round('REVISE', {'id': 'F-1', 'status': 'fixed'}, {**finding(2, 'critical', 'medium'), 'status': 'open'})
        self.assertEqual((self.rows()['RB-1']['severity'], self.rows()['RB-1']['likelihood']), ('critical', 'medium'))
        gate = lambda: rp.release_findings(self.ws(), ['WP-A-01'])[0]
        self.assertEqual(len(gate()), 1)
        path = self.root / rp.BACKLOG
        text = path.read_text(encoding='utf-8')
        path.write_text(text.replace('| critical |', '| low |'), encoding='utf-8')
        self.assertEqual(len(gate()), 1, 'a lower rating in the table hides nothing')
        self.assertTrue(any('rated low/medium' in e for e in self.lint()), self.lint())
        path.unlink()
        self.assertIn('missing from review-backlog.md', gate()[0])
        self.assertTrue(any('RB-1 (WP-A-01 F-2) is missing' in e for e in self.lint()), self.lint())
        entry = self.entry()  # Another finding never takes the id of the lost row.
        entry['findings']['F-9'] = {**finding(9, 'critical', 'medium', 'base'), 'status': 'open', 'ratings': []}
        self.assertNotIn('RB-1', rp.add_rows(self.ws(), 'WP-A-01', entry, ['F-9'], 'policy'))
        self.assertEqual(len(gate()), 1)

    def test_only_a_real_fix_or_waiver_opens_production(self):
        self.policy(max_rounds=1)
        self.round('REVISE', finding(1, 'critical'))
        gate = lambda: rp.release_findings(self.ws(), ['WP-A-01'])[0]
        change = lambda *args: self.cli('findings', 'set', 'RB-1', *args, ok=False).stderr
        self.assertIn('name the package that fixes it', change('--status', 'planned', '--wp', 'WP-A-01'))
        self.assertIn('no such package', change('--status', 'planned', '--wp', 'WP-A-09'))
        self.assertIn('--decision', change('--status', 'open', '--evidence', 'x', '--decision', 'D-999'))
        self.assertIn('name the package that fixed it', change('--status', 'done', '--evidence', 'test_totals'))
        self.cli('findings', 'set', 'RB-1', '--status', 'open', '--evidence', 'prod waived by D-1')
        self.assertEqual(len(gate()), 1, 'a note is no waiver')
        for status in ('done', 'rejected', 'planned'):
            rp.set_row(self.ws(), 'RB-1', status=status, wp='WP-A-01')
            self.assertEqual(len(gate()), 1, status)
        self.cli('new-wp', 'a', 'fix')
        self.cli('findings', 'set', 'RB-1', '--status', 'done', '--wp', 'WP-A-02', '--evidence', 'test_totals')
        self.assertIn('the fix WP-A-02 is not released', gate()[0])
        self.assertEqual(rp.release_findings(self.ws(), ['WP-A-01', 'WP-A-02'])[0], [])
        self.cli('decide', 'D', 'ship RB-1 as it is')
        self.cli('findings', 'set', 'RB-1', '--waive-prod', 'D-2')
        self.assertEqual(gate(), [])

    def test_a_merge_that_deploys_production_is_gated_like_a_release(self):
        self.policy(max_rounds=1)
        started, _ = self.round('REVISE', finding(1, 'critical'))
        self.accept(started['report'])
        config = self.root / 'orch.yaml'
        text = config.read_text(encoding='utf-8')
        def gates(extra, prod):
            changed = re.sub(r'(?m)^(  - id: app\n)', r'\1    base_deploys: ' + extra + '\n', text, count=1)
            self.assertIn('base_deploys: ' + extra, changed)
            config.write_text(changed + f'\ndelivery: {{merge: orchestrator, prod: {prod}, enabled_by: D-1}}\n', encoding='utf-8')
            return {name: (ok, fact) for name, ok, fact in orch.delivery_gates(self.ws(), 'WP-A-01', argparse.Namespace(sha=None, after_failure=None))[0]}
        found = gates('prod', 'owner')
        self.assertFalse(found['G7'][0] or found['G10'][0], found)
        self.assertIn('RB-1', found['G7'][1])
        self.assertTrue(gates('prod', 'orchestrator')['G10'][0])
        path = orch.wp_file(self.ws(), 'WP-A-01')
        header = path.read_text(encoding='utf-8')
        with unittest.mock.patch.object(orch, 'declared_migrations', return_value='0002_x.sql'):
            found = gates('prod', 'orchestrator')
            self.assertIn('the owner backs up and merges', found['G10'][1])
            self.assertFalse(found['G10'][0])
        self.assertEqual(path.read_text(encoding='utf-8'), header)
        found = gates('none', 'owner')
        self.assertTrue(found['G7'][0] and found['G10'][0], found)

    def test_local_numbers_start_after_the_backlog(self):
        self.round('ACCEPTED', finding(1, 'low', 'low'))
        import id_allocator
        highest = max(int(rid[3:]) for rid in self.rows())
        seeds = id_allocator.import_seeds(self.root, branches=False)
        self.assertGreaterEqual(seeds.get('RB', 0), highest, seeds)

    def test_lint_finds_an_edited_ledger(self):
        self.round('REVISE', finding(1))
        path = self.root / rp.STORE
        good = path.read_text(encoding='utf-8')
        data = json.loads(good)
        data['WP-A-01']['rounds'] = []
        path.write_text(json.dumps(data), encoding='utf-8')
        self.assertTrue(any('the journal has round 1' in e for e in self.lint()), self.lint())
        path.write_text('{', encoding='utf-8')
        self.assertTrue(any('not valid JSON' in e for e in self.lint()))
        data = json.loads(good)
        data['WP-A-01']['extra_rounds'] = 2
        path.write_text(json.dumps(data), encoding='utf-8')
        self.assertTrue(any('2 extra rounds but 0 decisions' in e for e in self.lint()))


class InitTests(unittest.TestCase):
    def setUp(self):
        self.h = runtime_selftest.RuntimeTests(); self.h.setUp(); self.addCleanup(self.h.tearDown)
        self.root = self.h.root / 'program'
        self.repo = self.h.root / 'shop-app'
        self.repo.mkdir()
        self.h.git(self.repo, 'init', '-b', 'main')
        self.args = ('init', 'shop', '--lang', 'en', '--dir', self.root, '--shell', 'bash', '--repo', f'app={self.repo}',
                     '--area', 'a=app:a/**')
        self.owner = ('--sessions', 'local', '--permission-mode', 'auto', '--continuation', 'auto', '--workspace-push', 'owner')

    def test_settings_are_shown_and_nothing_is_created(self):
        out = self.h.cli(*self.args, '--show-settings').stdout
        for text in ('| delivery: prod | orchestrator |', '| delivery: prod_migrations | orchestrator |', '| review rounds | 3 |',
                     '| module sessions | ASK |', '| push of the workspace | ASK |', 'Say this separately: prod and prod_migrations'):
            self.assertIn(text, out)
        self.assertFalse(self.root.exists())

    def test_init_without_the_owners_answer_refuses_with_the_table(self):
        for extra in ((), ('--confirm-setup', ' ')):
            error = self.h.cli(*self.args, *self.owner, *extra, ok=False).stderr
            self.assertIn('| review rounds | 3 |', error)
            self.assertIn('explicit answer', error)
        error = self.h.cli(*self.args, *self.owner[:6], '--confirm-setup', 'yes', ok=False).stderr
        self.assertIn('ask for: push of the workspace', error)
        self.assertFalse(self.root.exists())

    def test_a_refusal_is_no_confirmation(self):
        for answer in ('no', 'Не сейчас.', 'I do not agree', 'prod is mine', 'OK, I refuse to approve these settings.', 'Is this OK?'):
            self.assertIn('does not confirm', self.h.cli(*self.args, *self.owner, '--confirm-setup', answer, ok=False).stderr, answer)
        self.assertFalse(self.root.exists())
        for answer in ('Yes, go on', 'всё верно', 'yes', 'I agree', 'Да, подтверждаю', 'yes', 'Looks good'):
            self.assertTrue(program_setup.plain_yes(answer), answer)
        for answer in ('не согласен', "don't go ahead", 'yes, but production is not ok', 'I cannot approve it', 'stop',
                       'I refuse to approve these settings.', 'отказываюсь подтверждать', 'no changes, go on',
                       'Yes, but prod is mine', 'ok?', 'да, кроме прода', 'да нет', 'all settings', 'OK, declined', '...'):
            self.assertFalse(program_setup.plain_yes(answer), answer)

    def test_every_chosen_value_is_in_the_table_and_the_decision(self):
        parser = orch.build_parser()
        args = parser.parse_args([str(x) for x in (*self.args, *self.owner, '--workspace-remote', 'upstream')])
        text = program_setup.table(args)
        for value in ('| upstream |', '| bash |', 'reviewer opus (high effort)', 'scout sonnet'):
            self.assertIn(value, text)
        self.assertIn('remote of the workspace: upstream', program_setup.decision_text(args, 'yes'))
        args.workspace_remote = 'Test; delivery: prod: orchestrator; EU'  # A value never looks like another setting.
        args.delivery = ['prod=owner']
        self.assertNotIn('delivery: prod: orchestrator', program_setup.decision_text(args, 'yes').split('; '))
        args.workspace_remote = 'upstream'
        # A new flag of init is either shown to the owner or listed here as no setting.
        shown = ' '.join(row[4] for row in program_setup.rows(args)) + ' '.join(program_setup.rows.__code__.co_names)
        identity = {'program', 'dir', 'title', 'tag', 'module', 'repo', 'area', 'domain', 'in_repo', 'base', 'client', 'workspace',
                    'show_settings', 'confirm_setup', 'deploy_override', 'func', 'command'}
        self.assertEqual([k for k in vars(args) if k not in identity and k not in shown and k.replace('_', '-') not in shown], [])

    def test_the_setup_decision_grants_only_what_it_names(self):
        self.h.cli(*self.args, *self.owner, '--confirm-setup',
                   'Yes.', '--delivery', 'prod=owner')
        change = lambda *args, **kw: self.h.cli('--workspace', self.root, *args, **kw)
        self.assertIn('stays with the owner', change('delivery', 'set', 'prod', 'orchestrator', '--decision', 'D-1', ok=False).stderr)
        self.assertIn('not an answer about', change('review-policy', 'set', 'max_rounds=9', '--decision', 'D-1', ok=False).stderr)
        change('delivery', 'set', 'merge', 'owner')
        change('delivery', 'set', 'merge', 'orchestrator', '--decision', 'D-1')
        path = self.root / 'orch.yaml'
        good = path.read_text(encoding='utf-8')
        path.write_text(good.replace('max_rounds: 3', 'max_rounds: 10'), encoding='utf-8')
        self.assertTrue(any('differs from D-1 (review rounds)' in e for e in orch.lint(orch.Workspace(self.root))))
        path.write_text(good, encoding='utf-8')
        change('decide', 'D', 'release to production for me')
        change('delivery', 'set', 'prod', 'orchestrator', '--decision', 'D-2')
        change('delivery', 'set', 'stand', 'owner')
        change('delivery', 'set', 'stand', 'orchestrator', '--decision', 'D-1')
        self.assertEqual(orch.lint(orch.Workspace(self.root)), [])
        path.write_text(good, encoding='utf-8')
        path.write_text(path.read_text(encoding='utf-8').replace('  prod: owner', '  prod: orchestrator'), encoding='utf-8')
        self.assertTrue(any('leaves it with the owner' in e for e in orch.lint(orch.Workspace(self.root))))

    def test_defaults_are_recorded_with_the_answer(self):
        out = self.h.cli(*self.args, *self.owner, '--confirm-setup', 'Yes, all of it').stdout
        ws = orch.Workspace(self.root)
        self.assertEqual({k: ws.config['delivery'][k] for k in orch.delivery.LEVELS}, dict.fromkeys(orch.delivery.LEVELS, 'orchestrator'))
        self.assertEqual(ws.config['delivery']['enabled_by'], 'D-1')
        self.assertEqual(rp.policy(ws.config), {**rp.policy({}), 'decision': 'D-1'})
        decision = ws.table(ws.decisions, 'decisions')[2][0]
        self.assertIn('Yes, all of it', decision['text'])
        self.assertIn('delivery: prod: orchestrator', decision['text'])
        self.assertIn('backup_prod and rollback_prod', out)
        self.assertEqual(orch.lint(ws), [])  # A stand that is not described yet is a warning.
        self.assertTrue(any('before its first package' in w for w in orch.lint_warnings(ws)))
        self.assertEqual(self.h.cli('--workspace', self.root, 'decide', 'D', 'next').stdout.strip(), 'D-2')

    def test_the_owner_changes_the_defaults(self):
        self.h.cli(*self.args, *self.owner, '--confirm-setup', 'ok', '--delivery', 'prod=owner', '--max-rounds', '5',
                   '--fix-if-likely', 'medium=high', '--fix-if-likely', 'low=never', '--on-limit', 'ask', '--deferred', 'ask')
        ws = orch.Workspace(self.root)
        self.assertEqual([ws.config['delivery'][k] for k in orch.delivery.LEVELS], ['orchestrator', 'orchestrator', 'owner', 'owner'])
        p = rp.policy(ws.config)
        self.assertEqual((p['max_rounds'], p['fix_if_likely'], p['on_limit'], p['deferred']),
                         (5, {'medium': 'high', 'low': 'never'}, 'ask', 'ask'))
        self.assertEqual(rp.problems(ws), [])  # D-1 records every changed value.

    def test_delivery_flags(self):
        levels = lambda *flags: list(program_setup.levels(argparse.Namespace(delivery=list(flags))).values())
        o, w = 'orchestrator', 'owner'
        self.assertEqual(levels(), [o, o, o, o])
        self.assertEqual(levels('all=owner'), [w, w, w, w])
        self.assertEqual(levels('merge=owner'), [w, o, w, w])
        self.assertEqual(levels('all=owner', 'merge=orchestrator'), [o, w, w, w])
        for bad in (('merge=owner', 'prod=orchestrator'), ('prod=me',), ('live=owner',)):
            with self.assertRaises(orch.streams.StreamError):
                levels(*bad)

    def test_an_older_program_keeps_the_owner_as_the_deliverer(self):
        _, root = self.h.fixture('claude')
        ws = orch.Workspace(root)
        self.assertNotIn('delivery', ws.config)
        self.assertEqual({orch.delivery.settings(ws.config)[k] for k in orch.delivery.LEVELS}, {'owner'})
        self.assertEqual(rp.policy(ws.config)['max_rounds'], 3)
        self.assertEqual(orch.lint(ws), [])


if __name__ == '__main__':
    unittest.main(verbosity=2)
