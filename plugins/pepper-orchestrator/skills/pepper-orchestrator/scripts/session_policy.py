"""Session economy (0.19.0): coordinator handover, executor resume window, live limit, role models.

Every value here is advice or a limit read from orch.yaml; none of it relaxes a gate. The handover
file is a hint for the next coordinator session, never a fact: `resume` still reconciles reality.
"""
import datetime as dt
import json
from pathlib import Path
import re
import time

import review_policy
import streams

POLICY_DEFAULTS = {
    'max_live': 8,                     # live sessions of every role: executors, reviewers, subagents
    'executor_resume': 'if_recent',    # if_recent | never | always
    'executor_resume_minutes': 60,     # a round that ended longer ago starts a fresh session
    'rotate_compactions': 3,           # coordinator compactions since its claim that advise a new session
    'rotate_idle_minutes': 60,         # minutes without a journal line that advise a new session
    'rotate_quiet_point': True,        # nothing in flight after a compaction: hand over now
}
RESUME_MODES = ('if_recent', 'never', 'always')
# Subagent roles of a Claude Code coordinator. Fact finding and verification are cheap reading;
# review and critique need depth and should run on a model other than the author's.
ROLE_DEFAULTS = {
    'scout': ('sonnet', None),
    'analyst': ('sonnet', None),
    'verifier': ('sonnet', None),
    'reviewer': ('opus', 'high'),
    'critic': ('opus', 'high'),
}
SUBAGENT_TTL = 2 * 3600  # a forgotten `subagent end` frees its slot after this long
HANDOFF = 'orchestration/handoff.md'
IN_FLIGHT = ('DISPATCHING', 'IN_PROGRESS', 'REVIEW', 'REVISE')
NOTE_LIMIT = 2000


class PolicyError(streams.StreamError):
    pass


def _block(config, name):
    value = config.get(name)
    return value if isinstance(value, dict) else {}


def policy(config):
    result = dict(POLICY_DEFAULTS)
    for key, value in _block(config, 'session_policy').items():
        if key in result and value is not None:
            result[key] = value
    return result


def policy_errors(config):
    raw = config.get('session_policy')
    if raw is None:
        return []
    if not isinstance(raw, dict):
        return ['orch.yaml: session_policy must be a mapping (' + ', '.join(POLICY_DEFAULTS) + ')']
    errors = []
    unknown = set(raw) - set(POLICY_DEFAULTS)
    if unknown:
        errors.append('orch.yaml: session_policy has unknown keys: ' + ', '.join(sorted(unknown)))
    for key in ('max_live', 'executor_resume_minutes', 'rotate_compactions', 'rotate_idle_minutes'):
        value = raw.get(key)
        if value is not None and (type(value) is not int or value < (1 if key == 'max_live' else 0)):
            errors.append(f'orch.yaml: session_policy.{key} must be a whole number'
                          + (' >= 1' if key == 'max_live' else ' >= 0 (0 turns the advice off)'))
    if raw.get('executor_resume') is not None and raw['executor_resume'] not in RESUME_MODES:
        errors.append('orch.yaml: session_policy.executor_resume must be one of ' + ', '.join(RESUME_MODES))
    if raw.get('rotate_quiet_point') is not None and not isinstance(raw['rotate_quiet_point'], bool):
        errors.append('orch.yaml: session_policy.rotate_quiet_point must be true or false')
    return errors


def roles(config):
    """{role: {model, effort, source}}: orch.yaml `roles` (`<role>: model`, `<role>_effort: level`)
    over the defaults. Every subagent the coordinator starts gets its role's model explicitly."""
    raw = _block(config, 'roles')
    result = {}
    for role, (model, effort) in ROLE_DEFAULTS.items():
        configured = role in raw or role + '_effort' in raw
        result[role] = {'model': str(raw.get(role) or model),
                        'effort': raw.get(role + '_effort', effort),
                        'source': 'orch.yaml roles' if configured else 'default'}
    return result


def role_errors(config):
    raw = config.get('roles')
    if raw is None:
        return []
    if not isinstance(raw, dict):
        return ['orch.yaml: roles must be a mapping (' + ', '.join(ROLE_DEFAULTS) + ', <role>_effort)']
    allowed = set(ROLE_DEFAULTS) | {r + '_effort' for r in ROLE_DEFAULTS}
    errors = []
    unknown = set(raw) - allowed
    if unknown:
        errors.append('orch.yaml: roles has unknown keys: ' + ', '.join(sorted(unknown)))
    for role in ROLE_DEFAULTS:
        # Subagents run inside Claude Code: Claude aliases or claude-... ids only.
        errors.extend(streams.model_errors(f'orch.yaml: roles.{role}', raw.get(role), raw.get(role + '_effort')))
    return errors


def config_errors(config):
    return policy_errors(config) + role_errors(config)


# ---------------------------------------------------------------- journal time and commands

def journal_time(text):
    match = re.search(r'(\d{4}-\d\d-\d\d) (\d\d):(\d\d)', text or '')
    if not match:
        return None
    value = dt.datetime.strptime(f'{match.group(1)} {match.group(2)}:{match.group(3)}', '%Y-%m-%d %H:%M')
    return value.replace(tzinfo=dt.timezone.utc).timestamp()


def last_journal_time(ws):
    try:
        rows = ws.table(ws.status, 'journal')[2]
    except Exception:  # A broken status.md is reported by lint, not by advice.
        return None
    times = [t for t in (journal_time(r['date']) for r in rows[:20]) if t]
    return max(times) if times else None


def orch_command(ws, *args):
    import codex_adapter
    return codex_adapter.shell_join([*codex_adapter.python_command(), str(Path(__file__).with_name('orch.py')),
                                     '--workspace', str(ws.root), *args], ws.config.get('shell'))


def new_session_command(ws):
    if ws.config.get('client', 'claude') == 'codex':
        return f'codex --cd {ws.git_top}  # then: resume the program at {ws.root}'
    return (f'cd {ws.root} && claude --name {ws.coordinator} --settings orchestration/settings/orchestrator.json '
            f'"/pepper-orchestrator:resume"')


# ---------------------------------------------------------------- coordinator rotation

def compaction_times(ws, session_id):
    import claude_adapter
    try:
        receipt = claude_adapter.read_compaction(ws.root, session_id) or {}
    except Exception:  # An unreadable receipt is no evidence of compaction.
        return []
    times = receipt.get('times')
    if not isinstance(times, list):
        times = [receipt['at']] if receipt.get('at') else []
    return [t for t in times if isinstance(t, (int, float))]


def rotation(ws, data, rows, now):
    """Advice to hand the coordinator over to a fresh session. A long-lived session re-reads its whole
    context after every pause and every compaction; the state already lives in files."""
    p = policy(ws.config)
    current = data.get('coordinator') or {}
    reasons, compactions = [], 0
    if current.get('thread_id') and not current.get('released'):
        claimed = current.get('claimed_at') or ((current.get('lease_until') or 0) - 1800) or 0
        compactions = len([t for t in compaction_times(ws, current['thread_id']) if t >= claimed])
        if p['rotate_compactions'] and compactions >= p['rotate_compactions']:
            reasons.append(f'{compactions} context compactions since this coordinator claimed the program')
    last = last_journal_time(ws)
    idle = int((now - last) // 60) if last else None
    if p['rotate_idle_minutes'] and idle is not None and idle >= p['rotate_idle_minutes']:
        reasons.append(f'no journal line for {idle} min: the prompt cache is cold, a fresh session reads less')
    in_flight = [wp for wp, r in rows.items() if r['status'] in IN_FLIGHT]
    if p['rotate_quiet_point'] and compactions and not in_flight:
        reasons.append('nothing in flight after a compaction: a cheap point to hand over')
    advice = {'advised': bool(reasons), 'reasons': reasons, 'compactions': compactions, 'idle_minutes': idle}
    if reasons:
        advice['handoff'] = orch_command(ws, 'handoff')
        advice['new_session'] = new_session_command(ws)
        advice['next'] = ('Finish the current step, run the handoff command, give the owner the new session '
                          'command, stop your own timers and Monitor, and end this session. The new session '
                          'claims the program with the next generation and reads the handoff first.')
    return advice


# ---------------------------------------------------------------- executor resume window

def run_ended_at(ws, run):
    """When the previous round ended, from its terminal receipt; None when unknown."""
    try:
        if run.get('origin') == 'external':
            path = Path(run['result_file'])
            return path.stat().st_mtime if path.is_file() else None
        if run.get('client') == 'claude':
            import claude_worker
            path = claude_worker.directory(ws.root, run['request_id']) / 'result.json'
            return path.stat().st_mtime if path.is_file() else None
    except (OSError, KeyError, ValueError):
        return None
    return run.get('ended_at')


def run_session(run):
    if run.get('session_id'):
        return run['session_id']
    if run.get('origin') != 'external' and run.get('thread_id'):
        return run['thread_id']
    return None


def next_round(data, wp, run):
    if run and run.get('round'):
        return int(run['round']) + 1
    retired = [r for r in data.get('retired_launches', []) if r.get('wp') == wp]
    return len(retired) + (2 if run else 1)


def resume_advice(ws, data, wp, run, now, same_round=None):
    """resume the previous executor session only while its prompt cache is warm; otherwise a fresh
    session with a compact brief. Review rounds never resume (one review, one new session)."""
    p = policy(ws.config)
    session = run_session(run or {})
    ended = run_ended_at(ws, run or {})
    limit = p['executor_resume_minutes']
    minutes = int((now - ended) // 60) if ended else None
    mode, reason = 'fresh', ''
    if p['executor_resume'] == 'never':
        reason = 'session_policy.executor_resume: never'
    elif not session:
        reason = 'the previous session ID is unknown'
    elif p['executor_resume'] == 'always':
        mode, reason = 'resume', 'session_policy.executor_resume: always'
    elif minutes is None:
        reason = 'the end of the previous round is unknown'
    elif minutes <= limit:
        mode, reason = 'resume', f'the previous round ended {minutes} min ago (<= {limit})'
    else:
        reason = f'the previous round ended {minutes} min ago (> {limit}): its cache is cold'
    round_number = same_round or next_round(data, wp, run)
    advice = {'mode': mode, 'reason': reason, 'round': round_number,
              'brief_command': orch_command(ws, 'brief', wp, '--round', str(round_number))}
    if mode == 'resume':
        advice['session_id'] = session
    return advice


# ---------------------------------------------------------------- live sessions

def live_subagents(data, now):
    return {k: v for k, v in data.get('subagents', {}).items()
            if isinstance(v, dict) and now - v.get('started_at', 0) < SUBAGENT_TTL}


def review_running(ws, run):
    """Conservative: a review counts as live until a terminal fact says otherwise."""
    import autonomy
    if run.get('state') in ('preparing', 'sending'):
        return True
    if run.get('state') != 'started':
        return False
    if run.get('origin') == 'external':
        return autonomy.process_observation(run.get('process')).get('state') != 'exited'
    if run.get('client') == 'claude':
        import claude_worker
        return not claude_worker.receipt(ws.root, run['request_id'])
    return True


def live_sessions(ws, data, rows, now):
    p = policy(ws.config)
    implement = len([wp for wp, r in rows.items() if r['status'] in ('DISPATCHING', 'IN_PROGRESS')])
    review = len([wp for wp, run in data.get('reviews', {}).items()
                  if rows.get(wp, {}).get('status') == 'REVIEW' and review_running(ws, run)])
    subagent = len(live_subagents(data, now))
    total = implement + review + subagent
    return {'implement': implement, 'review': review, 'subagent': subagent, 'total': total,
            'limit': p['max_live'], 'free': max(0, p['max_live'] - total)}


# ---------------------------------------------------------------- handoff and brief

def _cell(value):
    return ' '.join(str(value if value not in (None, '') else '—').split()).replace('|', '\\|')


def _age(now, then):
    if not then:
        return '—'
    minutes = int((now - then) // 60)
    return f'{minutes} min' if minutes < 120 else f'{minutes // 60} h {minutes % 60} min'


def handoff_text(ws, plan, data, now, note=None):
    rows = ws.wp_rows()
    o = _api()
    lines = [f'# Handoff: {ws.config.get("program")}', '',
             f'Written {dt.datetime.fromtimestamp(now, dt.timezone.utc).strftime("%Y-%m-%d %H:%MZ")} by '
             f'`orch.py handoff`. A hint for the next coordinator session, not a fact: run `resume`, '
             'which reconciles every line below with reality.', '']
    current = data.get('coordinator') or {}
    if current.get('thread_id'):
        lines += [f'Coordinator: `{current["thread_id"]}`, generation {current.get("generation")}. '
                  'The next session claims the program with the next generation.', '']
    lines += ['## In flight', '', '| WP | Role | Round | CLI / model | Process | Age | State |', '|---|---|---|---|---|---|---|']
    flown = 0
    for collection, role in (('launches', 'implement'), ('reviews', 'review')):
        for wp, run in sorted(data.get(collection, {}).items()):
            if rows.get(wp, {}).get('status') in (None, 'DONE', 'PROD') or str(rows.get(wp, {}).get('status')).startswith('CANCELLED'):
                continue
            pid = (run.get('process') or {}).get('pid')
            lines.append('| ' + ' | '.join(_cell(v) for v in (
                wp, role, run.get('round'), f'{run.get("client")} {run.get("model") or ""} {run.get("effort") or ""}',
                f'pid {pid}' if pid else run.get('thread_id'), _age(now, run.get('started_at')),
                run.get('state'))) + ' |')
            flown += 1
    if not flown:
        lines.append('| — | — | — | — | — | — | nothing registered |')
    groups = [('Submitted, waiting for review', ('REVIEW',)), ('Returned for revision', ('REVISE',)),
              ('Accepted, not delivered', ('ACCEPTED',)),
              ('Merged, not verified on the stand', ('MERGED', 'TEST-APPLIED', 'DEPLOYED_TEST', 'VERIFYING')),
              ('Executing', ('DISPATCHING', 'IN_PROGRESS'))]
    lines += ['', '## Waiting', '']
    for title, statuses in groups:
        found = sorted(wp for wp, r in rows.items() if r['status'] in statuses)
        lines.append(f'- **{title}:** ' + (', '.join(found) if found else 'none'))
    questions = [a for a in plan['actions'] if a['kind'] == 'answer_question']
    lines.append('- **Executor questions without an answer:** ' + (
        ', '.join(f'{a["wp"]} ({a.get("result_file")})' for a in questions) if questions else 'none'))
    owner = [a for a in plan['actions'] if a['kind'] == 'owner' and a.get('item')]
    lines.append('- **Open owner items:** ' + (', '.join(f'{a["item"]}' for a in owner) if owner else 'none'))
    held = [f'{r["lock"]} ({r["holder"]})' for r in o.locks(ws) if r['holder'] not in ('', '—')]
    lines.append('- **Locks:** ' + (', '.join(held) if held else 'none'))
    queue = (ws.table(ws.status, 'merge')[2] if ws.has_table(ws.status, 'merge') else [])
    queued = [f'{r["wp"]} ({r["status"]})' for r in queue if r['status'] not in ('done', 'dropped')]
    lines.append('- **Merge queue:** ' + (', '.join(queued) if queued else 'empty'))
    lines += ['', '## Next step', '']
    first = next((a for a in plan['actions'] if a['kind'] != 'owner' or not a.get('item')), None) or (
        plan['actions'][0] if plan['actions'] else None)
    lines.append('`' + json.dumps({k: v for k, v in first.items() if k not in ('pr', 'launch', 'sessions', 'question')},
                                  ensure_ascii=False) + '`' if first else 'No action: ' + plan['situation'] + '.')
    lines += ['', '## Journal (latest 15)', '']
    for r in ws.table(ws.status, 'journal')[2][:15]:
        lines.append(f'- {r["date"]} {r["wp"]}: {r["event"]}')
    if note:
        lines += ['', '## Coordinator note', '', note.strip()]
    return '\n'.join(lines) + '\n'


def _api():
    import runtime_commands
    return runtime_commands.api()


def cmd_inflight(args):
    """0.22.0: the in-flight and waiting part of a handoff, printed for resume; nothing is written."""
    import autonomy
    import runtime_commands
    ws = runtime_commands.workspace(args)
    now = time.time()
    plan = autonomy.next_actions(ws, now=now)
    _, data = autonomy.registry(ws)
    text = handoff_text(ws, plan, data, now)
    start = text.index('## In flight')
    end = text.index('## Journal')
    print(text[start:end].rstrip())
    return 0


def cmd_handoff(args):
    import autonomy
    import runtime_commands
    import state_io
    ws = runtime_commands.workspace(args)
    note = None
    if args.note_file:
        note = Path(args.note_file).read_text(encoding='utf-8').strip()
        if len(note) > NOTE_LIMIT:
            raise PolicyError(f'handoff note must be at most {NOTE_LIMIT} characters')
    now = time.time()
    plan = autonomy.next_actions(ws, now=now)
    _, data = autonomy.registry(ws)
    text = handoff_text(ws, plan, data, now, note)
    with state_io.transaction(ws.root):
        runtime_commands.save(ws.root / HANDOFF, text)
        ws.journal('coordinator handoff written', evidence=HANDOFF)
    if args.json:
        print(json.dumps({'result': 'written', 'path': str(ws.root / HANDOFF), 'new_session': new_session_command(ws),
                          'next': 'commit the workspace, give the owner the new session command, end this session'},
                         ensure_ascii=False, indent=2))
    else:
        print(f'handoff: {ws.root / HANDOFF}')
        print('new coordinator session: ' + new_session_command(ws))
    return 0


def review_reports(ws, wp):
    return sorted((ws.root / 'reports').glob(f'{wp.lower()}-review-*.md'), key=lambda p: p.stat().st_mtime)


def changed_files(module, head):
    base = streams.base_ref(module.repo)
    result = streams.git(module.repo.local, 'diff', '--name-only', f'{base}...{head}')
    if result.returncode:
        return None
    return [line for line in result.stdout.splitlines() if line.strip()]


def brief_text(ws, wp, round_number, head, findings):
    o = _api()
    row, module, meta = o.wp_context(ws, wp)
    path = ws.wp_path(row['wp'])
    lines = [f'# Brief: {wp}, round {round_number}', '',
             'A fresh executor session starts from this page instead of the previous session history.', '',
             f'- **Work package:** `{path}` (read it in full first)',
             f'- **Title:** {row["title"]}', f'- **Status:** {row["status"]}',
             f'- **Branch:** `{meta.get("branch") or "—"}`', f'- **PR:** {row["pr"] or "—"}',
             f'- **Last submitted head:** `{head or "unknown"}`']
    lines += ['', '## Findings to address', '']
    if findings and re.search(r'-revise-r\d+\.md$', findings):
        lines.append(f'From `{findings}`: fix every finding of "Fix these findings"; do not touch the ones of '
                     '"Not required", they are in the review backlog.')
    elif findings:
        lines.append(f'From `{findings}`: fix every finding of the section to fix (older reports: marked `blocker`); '
                     'leave the others for the backlog.')
    else:
        lines.append('No review report found: ask the coordinator for the findings before changing code.')
    files = changed_files(module, head) if head else None
    lines += ['', '## Files changed so far', '']
    lines += [f'- `{f}`' for f in files] if files else ['- unknown (no head or no local clone)']
    lines += ['', '## Rules', '',
              '- Merge the current base with a merge commit first; never rebase or force-push.',
              '- Stay inside the package paths; ask with the exact file and line before touching any other path.',
              '- Return the status on the first line (READY or QUESTION), then the full head SHA, the PR and the '
              'commands you ran with their exit codes.']
    return '\n'.join(lines) + '\n'


def cmd_brief(args):
    import runtime_commands
    import state_io
    ws = runtime_commands.workspace(args)
    ws.require_open('brief')
    o = runtime_commands.api()
    row, module, meta = o.wp_context(ws, args.wp)
    if args.round < 1:
        raise PolicyError('--round must be 1 or more')
    head = args.head
    if not head:
        head, _ = o.accepted_revision(ws, args.wp)
        if not head and meta.get('branch'):
            found = streams.git(module.repo.local, 'rev-parse', '--verify', 'origin/' + meta['branch'])
            head = found.stdout.strip() if found.returncode == 0 else None
    reports = review_reports(ws, args.wp)
    findings = args.findings or review_policy.revision_file(ws, args.wp) or (
        str(reports[-1].relative_to(ws.root)) if reports else None)
    text = brief_text(ws, args.wp, args.round, head, findings)
    path = ws.root / 'reports' / f'{args.wp.lower()}-brief-r{args.round}.md'
    with state_io.transaction(ws.root):
        path.parent.mkdir(exist_ok=True)
        runtime_commands.save(path, text)
    print(json.dumps({'result': 'written', 'path': str(path), 'head': head, 'findings': findings},
                     ensure_ascii=False, indent=2) if args.json else f'brief: {path}')
    return 0


def cmd_roles(args):
    import runtime_commands
    ws = runtime_commands.workspace(args)
    table = roles(ws.config)
    if args.json:
        print(json.dumps(table, ensure_ascii=False, indent=2))
    else:
        for role, value in table.items():
            effort = f' --effort {value["effort"]}' if value['effort'] else ''
            print(f'{role}: model {value["model"]}{effort} ({value["source"]})')
    return 0


def add_parsers(sub, common):
    p = sub.add_parser('handoff', parents=[common],
                       help='write orchestration/handoff.md for the next coordinator session (in flight, waiting, next step)')
    p.add_argument('--note-file', help='a short note of the coordinator (at most 2000 characters)')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_handoff)
    p = sub.add_parser('inflight', parents=[common], help='print what is in flight and waiting (resume reads it first)')
    p.set_defaults(func=cmd_inflight)
    p = sub.add_parser('brief', parents=[common], help='compact brief of a package round for a fresh executor session')
    p.add_argument('wp')
    p.add_argument('--round', type=int, required=True, help='the round this brief starts')
    p.add_argument('--head', help='full SHA of the last submission (default: accepted or remote branch head)')
    p.add_argument('--findings', help='workspace path of the review report to address (default: the newest)')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_brief)
    p = sub.add_parser('roles', parents=[common], help='model and effort of every subagent role (orch.yaml roles)')
    p.add_argument('--json', action='store_true')
    p.set_defaults(func=cmd_roles)
